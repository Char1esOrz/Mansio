//! Checkpoints of a working directory, kept in a shadow Git repository.
//!
//! The shadow repository lives outside the project (in Mansio's data directory) and is
//! addressed through `GIT_DIR` and `GIT_WORK_TREE`, so the user's own repository, index
//! and branches are never touched. Snapshots honour the project's `.gitignore` files plus a
//! short list of dependency and build directories. Directories that are not Git
//! repositories work the same way.
//!
//! The `git` command-line tool does the work; it ships with the Xcode Command Line Tools.

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsStr;
use std::hash::{Hash, Hasher};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

mod worktree;
pub use worktree::Repo;

/// Paths never worth snapshotting, on top of the project's own ignore rules.
const DEFAULT_EXCLUDES: &str = "\
.DS_Store
node_modules/
target/
.venv/
venv/
__pycache__/
.next/
.turbo/
.cache/
.gradle/
";

/// How long one Git command may run before it is abandoned.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(180);

/// What `git add` says about a nested repository without commits.
const NO_COMMIT: &str = "does not have a commit checked out";

const BRANCH: &str = "refs/heads/mansio";

/// One recorded state of the working directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub id: String,
    /// Seconds since the Unix epoch.
    pub time: i64,
    pub message: String,
}

/// How a file differs between two states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// One changed file between two states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Relative to the working directory, with `/` separators.
    pub path: String,
    pub kind: ChangeKind,
    /// Lines added and removed; `None` for binary files.
    pub lines: Option<(usize, usize)>,
}

/// The shadow repository of one working directory.
#[derive(Clone, Debug)]
pub struct Store {
    git_dir: PathBuf,
    work_tree: PathBuf,
}

impl Store {
    /// Whether snapshots make sense for this directory. The filesystem root and the home
    /// directory itself are refused: snapshotting them would copy far too much.
    pub fn supports(work_tree: &Path) -> bool {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        work_tree.is_dir() && work_tree != Path::new("/") && home.as_deref() != Some(work_tree)
    }

    /// Opens the shadow repository for `work_tree`, creating it under `data_dir` if needed.
    pub fn open(data_dir: &Path, work_tree: &Path) -> io::Result<Self> {
        if !Self::supports(work_tree) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "directory not suitable for snapshots",
            ));
        }
        let work_tree = work_tree.canonicalize()?;
        let git_dir = data_dir.join(repository_name(&work_tree));
        let store = Self { git_dir, work_tree };
        if !store.git_dir.join("HEAD").exists() {
            std::fs::create_dir_all(&store.git_dir)?;
            let mut init = Command::new("git");
            init.arg("init")
                .arg("--quiet")
                .arg("--bare")
                .arg(&store.git_dir)
                .stdin(Stdio::null());
            for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
                init.env_remove(variable);
            }
            run(init)?;
            store.git(["config", "core.bare", "false"])?;
            store.git(["config", "core.autocrlf", "false"])?;
            store.git(["config", "core.quotepath", "false"])?;
            store.git(["config", "gc.auto", "256"])?;
            std::fs::create_dir_all(store.git_dir.join("info"))?;
            std::fs::write(store.git_dir.join("info/exclude"), DEFAULT_EXCLUDES)?;
            std::fs::write(
                store.git_dir.join("mansio-work-tree"),
                store.work_tree.to_string_lossy().as_bytes(),
            )?;
        }
        Ok(store)
    }

    /// The shadow repository of `work_tree`, if it has one.
    pub fn existing(data_dir: &Path, work_tree: &Path) -> Option<Self> {
        let work_tree = work_tree.canonicalize().ok()?;
        let git_dir = data_dir.join(repository_name(&work_tree));
        git_dir
            .join("HEAD")
            .exists()
            .then_some(Self { git_dir, work_tree })
    }

    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// Records the current state. Returns `None` when nothing changed since the last
    /// checkpoint.
    pub fn snapshot(&self, message: &str) -> io::Result<Option<Checkpoint>> {
        let lock = self.lock();
        let _guard = hold(&lock);
        self.add_all()?;
        self.commit(message, false)
    }

    /// One operation at a time on a repository: they share its index.
    fn lock(&self) -> Arc<Mutex<()>> {
        type Locks = Mutex<std::collections::HashMap<PathBuf, Arc<Mutex<()>>>>;
        static LOCKS: OnceLock<Locks> = OnceLock::new();
        let lock = hold(LOCKS.get_or_init(Locks::default))
            .entry(self.git_dir.clone())
            .or_default()
            .clone();
        // Left by a `git` that was killed, it would make every later command fail.
        let file = self.git_dir.join("index.lock");
        let abandoned = std::fs::metadata(&file)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age > COMMAND_TIMEOUT * 2);
        if abandoned {
            let _ = std::fs::remove_file(&file);
        }
        lock
    }

    /// Brings the index up to date with the working directory.
    fn add_all(&self) -> io::Result<()> {
        match self.git(["add", "--all"]) {
            Ok(_) => Ok(()),
            // A repository inside the project without a commit yet cannot be recorded; the
            // rest can.
            Err(error) if error.to_string().contains(NO_COMMIT) => {
                match self.git(["add", "--all", "--ignore-errors"]) {
                    Err(error) if !error.to_string().contains(NO_COMMIT) => Err(error),
                    _ => Ok(()),
                }
            }
            Err(error) => {
                if error.kind() == io::ErrorKind::TimedOut {
                    let _ = std::fs::remove_file(self.git_dir.join("index.lock"));
                }
                Err(error)
            }
        }
    }

    /// Commits the index.
    fn commit(&self, message: &str, always: bool) -> io::Result<Option<Checkpoint>> {
        let tree = self.git_text(["write-tree"])?;
        let parent = self.head();
        if let Some(parent) = &parent {
            let parent_tree = self.git_text(["rev-parse", &format!("{parent}^{{tree}}")])?;
            if parent_tree == tree {
                return if always {
                    self.checkpoint(parent).map(Some)
                } else {
                    Ok(None)
                };
            }
        }
        let mut args = vec![
            "commit-tree".to_owned(),
            tree,
            "-m".to_owned(),
            message.to_owned(),
        ];
        if let Some(parent) = parent {
            args.push("-p".to_owned());
            args.push(parent);
        }
        let id = self.git_text(&args)?;
        self.git(["update-ref", BRANCH, &id])?;
        self.checkpoint(&id).map(Some)
    }

    fn head(&self) -> Option<String> {
        self.git_text(["rev-parse", "--verify", "--quiet", BRANCH])
            .ok()
            .filter(|id| !id.is_empty())
    }

    fn checkpoint(&self, id: &str) -> io::Result<Checkpoint> {
        let line = self.git_text(["log", "-1", "--format=%H%x1f%ct%x1f%s", id])?;
        parse_log_line(&line).ok_or_else(|| io::Error::other("unexpected git log output"))
    }

    /// All checkpoints, newest first.
    pub fn list(&self) -> io::Result<Vec<Checkpoint>> {
        if self.head().is_none() {
            return Ok(Vec::new());
        }
        let text = self.git_text(["log", "--format=%H%x1f%ct%x1f%s", BRANCH])?;
        Ok(text.lines().filter_map(parse_log_line).collect())
    }

    /// Replaces every checkpoint by one with the same files and time but no message, and
    /// drops the old ones for good.
    pub fn forget_messages(&self) -> io::Result<()> {
        let lock = self.lock();
        let _guard = hold(&lock);
        if self.list()?.iter().all(|each| each.message.is_empty()) {
            return Ok(());
        }
        let log = self.git_text(["log", "--reverse", "--format=%T %ct", BRANCH])?;
        let mut stream = format!("reset {BRANCH}\n\n");
        for line in log.lines() {
            let (tree, time) = line
                .split_once(' ')
                .ok_or_else(|| io::Error::other("unexpected git log output"))?;
            stream.push_str(&format!(
                "commit {BRANCH}\ncommitter Mansio <mansio@localhost> {time} +0000\ndata 0\nM 040000 {tree} \"\"\n\n"
            ));
        }
        stream.push_str("done\n");
        let input = self.git_dir.join("mansio-import");
        std::fs::write(&input, stream)?;
        let imported = std::fs::File::open(&input).and_then(|file| {
            let mut command = self.command();
            command
                .args(["fast-import", "--quiet", "--force", "--done"])
                .stdin(file);
            run(command)
        });
        let _ = std::fs::remove_file(&input);
        imported?;
        self.git(["reflog", "expire", "--expire=now", "--all"])?;
        self.git(["gc", "--quiet", "--prune=now"])?;
        Ok(())
    }

    /// The newest checkpoint taken at or before `time`.
    pub fn at_or_before(&self, time: i64) -> io::Result<Option<Checkpoint>> {
        Ok(self
            .list()?
            .into_iter()
            .find(|checkpoint| checkpoint.time <= time))
    }

    /// Number of files that differ between a checkpoint and the working directory now.
    pub fn changed_since(&self, id: &str) -> io::Result<usize> {
        Ok(self.changes(id, None)?.len())
    }

    /// The tree of the working directory as it is now, without recording a checkpoint.
    fn current_tree(&self) -> io::Result<String> {
        self.add_all()?;
        self.git_text(["write-tree"])
    }

    fn resolve(&self, to: Option<&str>) -> io::Result<String> {
        match to {
            Some(id) => Ok(id.to_owned()),
            None => self.current_tree(),
        }
    }

    /// Files that differ between checkpoint `from` and checkpoint `to`, or the working
    /// directory now when `to` is `None`. Sorted by path.
    pub fn changes(&self, from: &str, to: Option<&str>) -> io::Result<Vec<FileChange>> {
        let lock = self.lock();
        let _guard = hold(&lock);
        let to = self.resolve(to)?;
        let status = self.git_bytes(["diff", "--no-renames", "--name-status", "-z", from, &to])?;
        let numstat = self.git_bytes(["diff", "--no-renames", "--numstat", "-z", from, &to])?;
        Ok(parse_changes(&status, &numstat))
    }

    /// The unified diff of one file between `from` and `to` (or now).
    pub fn file_diff(&self, from: &str, to: Option<&str>, path: &str) -> io::Result<String> {
        let lock = self.lock();
        let _guard = hold(&lock);
        let to = self.resolve(to)?;
        let bytes = self.git_bytes([
            "diff",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "-U3",
            from,
            &to,
            "--",
            path,
        ])?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Puts the working directory back to `id`. Files created after that checkpoint are
    /// deleted; ignored files are left alone unless the checkpoint has them. The state
    /// before restoring is recorded first and returned, so the restore itself can be undone.
    pub fn restore(&self, id: &str, safety_message: &str) -> io::Result<Checkpoint> {
        let lock = self.lock();
        let _guard = hold(&lock);
        self.add_all()?;
        self.add_replaced(id)?;
        let safety = self
            .commit(safety_message, true)?
            .ok_or_else(|| io::Error::other("could not record the current state"))?;
        let added = self.git_bytes([
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--diff-filter=A",
            id,
            &safety.id,
        ])?;

        // Before the checkout: it may put a symbolic link where a directory is now, and
        // these paths would then lead out of the project.
        for name in names(&added) {
            if self.obstacle(name).is_none() {
                let _ = std::fs::remove_file(self.work_tree.join(name));
            }
        }

        let index = self.git_dir.join("restore-index");
        let _ = std::fs::remove_file(&index);
        self.git_with_index(&index, ["read-tree", id])?;
        self.git_with_index(&index, ["checkout-index", "--all", "--force", "--quiet"])?;
        let _ = std::fs::remove_file(&index);
        Ok(safety)
    }

    /// Adds to the index what restoring `id` would overwrite but `add --all` left out,
    /// because it has come to be ignored since.
    fn add_replaced(&self, id: &str) -> io::Result<()> {
        let target = self.git_bytes(["ls-tree", "-r", "-z", "--name-only", id])?;
        let recorded = self.git_bytes(["ls-files", "-z"])?;
        let recorded: std::collections::HashSet<&Path> = names(&recorded).collect();
        let mut replaced: Vec<&Path> = names(&target)
            .filter(|name| !recorded.contains(name))
            // What is in the way of the file, or the file itself.
            .map(|name| self.obstacle(name).unwrap_or(name))
            .filter(|name| !recorded.contains(name))
            .filter(|name| self.work_tree.join(name).symlink_metadata().is_ok())
            .collect();
        replaced.sort();
        replaced.dedup();
        if replaced.is_empty() {
            return Ok(());
        }
        if let Some(name) = replaced
            .iter()
            .find(|name| self.work_tree.join(name).join(".git").exists())
        {
            return Err(io::Error::other(format!(
                "a Git repository is in the way: {}",
                name.display()
            )));
        }
        let list = self.git_dir.join("replaced-paths");
        let mut file = std::fs::File::create(&list)?;
        for name in replaced {
            file.write_all(name.as_os_str().as_bytes())?;
            file.write_all(&[0])?;
        }
        drop(file);
        let mut command = self.command();
        command
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["add", "--force", "--pathspec-file-nul"])
            .arg(format!("--pathspec-from-file={}", list.display()));
        let result = run(command);
        let _ = std::fs::remove_file(&list);
        result.map(|_| ())
    }

    /// The first parent of `name` that is there but is not a directory, such as a symbolic
    /// link to one.
    fn obstacle<'a>(&self, name: &'a Path) -> Option<&'a Path> {
        let mut parents: Vec<&Path> = name
            .ancestors()
            .skip(1)
            .filter(|parent| !parent.as_os_str().is_empty())
            .collect();
        parents.reverse();
        parents.into_iter().find(|parent| {
            self.work_tree
                .join(parent)
                .symlink_metadata()
                .is_ok_and(|metadata| !metadata.is_dir())
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command
            .env("GIT_DIR", &self.git_dir)
            .env("GIT_WORK_TREE", &self.work_tree)
            .env("GIT_AUTHOR_NAME", "Mansio")
            .env("GIT_AUTHOR_EMAIL", "mansio@localhost")
            .env("GIT_COMMITTER_NAME", "Mansio")
            .env("GIT_COMMITTER_EMAIL", "mansio@localhost")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_INDEX_FILE")
            .current_dir(&self.work_tree)
            .stdin(Stdio::null());
        command
    }

    fn git<I, S>(&self, args: I) -> io::Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command();
        command.args(args);
        run(command)
    }

    fn git_with_index<I, S>(&self, index: &Path, args: I) -> io::Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = self.command();
        command.env("GIT_INDEX_FILE", index).args(args);
        run(command)
    }

    fn git_bytes<I, S>(&self, args: I) -> io::Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Ok(self.git(args)?.stdout)
    }

    fn git_text<I, S>(&self, args: I) -> io::Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Ok(String::from_utf8_lossy(&self.git_bytes(args)?)
            .trim()
            .to_owned())
    }
}

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The paths in the output of a Git command run with `-z`.
fn names(output: &[u8]) -> impl Iterator<Item = &Path> {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| Path::new(OsStr::from_bytes(name)))
}

/// Runs a command with a timeout, failing on a non-zero exit status.
pub(crate) fn run(mut command: Command) -> io::Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Drain the pipes on helper threads so a large output cannot block the child.
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > COMMAND_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "git took too long"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    let stderr = stderr
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    if !status.success() {
        return Err(io::Error::other(format!(
            "git failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Reads `git diff --name-status -z` and `--numstat -z` output into a sorted file list.
pub(crate) fn parse_changes(status: &[u8], numstat: &[u8]) -> Vec<FileChange> {
    let mut lines = std::collections::HashMap::new();
    for record in numstat.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let counts = added.parse().ok().zip(removed.parse().ok());
        lines.insert(path.to_owned(), counts);
    }

    let mut changes = Vec::new();
    let mut fields = status.split(|byte| *byte == 0).filter(|f| !f.is_empty());
    while let (Some(code), Some(path)) = (fields.next(), fields.next()) {
        let kind = match code.first() {
            Some(b'A') => ChangeKind::Added,
            Some(b'D') => ChangeKind::Deleted,
            _ => ChangeKind::Modified,
        };
        let path = String::from_utf8_lossy(path).into_owned();
        let lines = lines.get(&path).copied().flatten();
        changes.push(FileChange { path, kind, lines });
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

fn drain(mut pipe: impl io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        buffer
    })
}

fn parse_log_line(line: &str) -> Option<Checkpoint> {
    let mut parts = line.splitn(3, '\u{1f}');
    let id = parts.next()?.to_owned();
    let time = parts.next()?.parse().ok()?;
    let message = parts.next().unwrap_or_default().to_owned();
    Some(Checkpoint { id, time, message })
}

/// A readable, collision-resistant directory name for a work tree.
fn repository_name(work_tree: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    work_tree.hash(&mut hasher);
    let base: String = work_tree
        .file_name()
        .map(|name| {
            name.to_string_lossy()
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect()
        })
        .unwrap_or_default();
    format!("{base}-{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mansio-snapshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn restore_stays_inside_the_project() {
        let (data, work, outside) = (temp_dir("d2"), temp_dir("w2"), temp_dir("o2"));
        std::fs::write(outside.join("keep.txt"), "original").unwrap();
        std::os::unix::fs::symlink(&outside, work.join("cfg")).unwrap();
        let store = Store::open(&data, &work).unwrap();
        let linked = store.snapshot("linked").unwrap().unwrap();
        std::fs::remove_file(work.join("cfg")).unwrap();
        std::fs::create_dir(work.join("cfg")).unwrap();
        std::fs::write(work.join("cfg/keep.txt"), "copy").unwrap();

        let safety = store.restore(&linked.id, "before").unwrap();
        assert!(work.join("cfg").is_symlink());
        let read = |path: PathBuf| std::fs::read_to_string(path).unwrap();
        assert_eq!(read(outside.join("keep.txt")), "original");
        store.restore(&safety.id, "undo").unwrap();
        assert!(!work.join("cfg").is_symlink());
        assert_eq!(read(work.join("cfg/keep.txt")), "copy");
        assert_eq!(read(outside.join("keep.txt")), "original");
    }

    #[test]
    fn restore_can_bring_back_files_ignored_since() {
        let (data, work) = (temp_dir("d3"), temp_dir("w3"));
        let read = || std::fs::read_to_string(work.join(".env")).unwrap();
        std::fs::write(work.join(".env"), "old").unwrap();
        let store = Store::open(&data, &work).unwrap();
        let first = store.snapshot("first").unwrap().unwrap();
        std::fs::remove_file(work.join(".env")).unwrap();
        std::fs::write(work.join(".gitignore"), ".env\n").unwrap();
        store.snapshot("ignored").unwrap().unwrap();
        std::fs::write(work.join(".env"), "new").unwrap();

        let safety = store.restore(&first.id, "before").unwrap();
        assert_eq!(read(), "old");
        store.restore(&safety.id, "undo").unwrap();
        assert_eq!(read(), "new");
    }

    #[test]
    fn records_the_rest_beside_an_empty_repository() {
        let (data, work) = (temp_dir("d4"), temp_dir("w4"));
        std::fs::write(work.join("a.txt"), "one").unwrap();
        let mut init = Command::new("git");
        init.args(["init", "--quiet"]).arg(work.join("nested"));
        run(init).unwrap();
        std::fs::write(work.join("nested/b.txt"), "two").unwrap();
        let store = Store::open(&data, &work).unwrap();
        let first = store.snapshot("first").unwrap().unwrap();
        std::fs::write(work.join("a.txt"), "changed").unwrap();
        assert_eq!(store.changed_since(&first.id).unwrap(), 1);
    }

    #[test]
    fn checkpoints_can_lose_their_messages() {
        let data = temp_dir("forget-data");
        let work = temp_dir("forget-work");
        assert!(Store::existing(&data, &work).is_none());
        let store = Store::open(&data, &work).unwrap();
        for text in ["one", "two", "three"] {
            std::fs::write(work.join("a.txt"), text).unwrap();
            store.snapshot("a secret prompt").unwrap().unwrap();
        }
        let before = store.list().unwrap();
        let store = Store::existing(&data, &work).unwrap();
        store.forget_messages().unwrap();
        let after = store.list().unwrap();
        assert_eq!(after.len(), 3);
        for (old, new) in before.iter().zip(&after) {
            assert_eq!((old.time, ""), (new.time, new.message.as_str()));
            assert!(store.git(["cat-file", "-e", &old.id]).is_err(), "gone");
        }
        store.restore(&after[2].id, "").unwrap();
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "one");
        std::fs::write(work.join("a.txt"), "four").unwrap();
        assert!(store.snapshot("").unwrap().is_some());
        store.forget_messages().unwrap();
        assert_eq!(store.list().unwrap().len(), 4);

        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn snapshot_and_restore() {
        let data = temp_dir("data");
        let work = temp_dir("work");
        std::fs::write(work.join("a.txt"), "one").unwrap();
        std::fs::write(work.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(work.join("ignored.txt"), "keep me").unwrap();

        let store = Store::open(&data, &work).unwrap();
        let first = store.snapshot("first").unwrap().expect("first snapshot");
        assert!(store.snapshot("unchanged").unwrap().is_none());

        std::fs::write(work.join("a.txt"), "two").unwrap();
        std::fs::write(work.join("b.txt"), "new").unwrap();
        let second = store.snapshot("second").unwrap().expect("second snapshot");
        assert_eq!(store.list().unwrap().len(), 2);
        assert_eq!(store.changed_since(&first.id).unwrap(), 2);
        assert_eq!(
            store.list().unwrap().len(),
            2,
            "comparing records no checkpoint"
        );
        let changes = store.changes(&first.id, Some(&second.id)).unwrap();
        assert_eq!(
            changes,
            vec![
                FileChange {
                    path: "a.txt".into(),
                    kind: ChangeKind::Modified,
                    lines: Some((1, 1)),
                },
                FileChange {
                    path: "b.txt".into(),
                    kind: ChangeKind::Added,
                    lines: Some((1, 0)),
                },
            ]
        );
        let diff = store.file_diff(&first.id, None, "a.txt").unwrap();
        assert!(diff.contains("-one") && diff.contains("+two"), "{diff}");

        let safety = store.restore(&first.id, "before restore").unwrap();
        assert_eq!(safety.id, second.id);
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "one");
        assert!(!work.join("b.txt").exists());
        assert_eq!(
            std::fs::read_to_string(work.join("ignored.txt")).unwrap(),
            "keep me"
        );

        store.restore(&safety.id, "undo").unwrap();
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "two");
        assert!(work.join("b.txt").exists());

        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn refuses_root() {
        assert!(!Store::supports(Path::new("/")));
    }
}
