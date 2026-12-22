//! Read-only view of the user's own Git repository: what differs in the working tree from
//! the last commit, including untracked files. Nothing here writes to the repository; Git
//! is run with optional locks off so it does not even refresh the index.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{ChangeKind, FileChange, parse_changes, run};

/// Git's empty tree, the base for a repository without commits.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Untracked files larger than this are listed without a line count or diff.
const MAX_UNTRACKED_BYTES: u64 = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    root: PathBuf,
}

impl Repo {
    /// The repository that contains `dir`, if any.
    pub fn find(dir: &Path) -> Option<Self> {
        let output = run(git(dir, ["rev-parse", "--show-toplevel"])).ok()?;
        let root = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (!root.is_empty()).then(|| Self {
            root: PathBuf::from(root),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn base(&self) -> String {
        match run(git(&self.root, ["rev-parse", "--verify", "-q", "HEAD"])) {
            Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            Err(_) => EMPTY_TREE.to_owned(),
        }
    }

    /// Where the working tree is: the branch and the last commit's subject. The branch is
    /// `None` when HEAD is detached; the subject is `None` before the first commit.
    pub fn head(&self) -> (Option<String>, Option<String>) {
        let text = |output: io::Result<std::process::Output>| {
            output
                .ok()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let branch = text(run(git(
            &self.root,
            ["symbolic-ref", "--short", "-q", "HEAD"],
        )));
        let subject = text(run(git(&self.root, ["log", "-1", "--format=%s"])));
        (branch, subject)
    }

    /// Whether the repository has a remote to push to.
    pub fn has_remote(&self) -> bool {
        run(git(&self.root, ["remote"])).is_ok_and(|output| !output.stdout.is_empty())
    }

    /// Files that differ from the last commit, staged or not, and untracked files that are
    /// not ignored. Paths are relative to the repository root. Sorted by path.
    pub fn changes(&self) -> io::Result<Vec<FileChange>> {
        let base = self.base();
        let status = run(git(
            &self.root,
            ["diff", "--no-renames", "--name-status", "-z", &base],
        ))?
        .stdout;
        let numstat = run(git(
            &self.root,
            ["diff", "--no-renames", "--numstat", "-z", &base],
        ))?
        .stdout;
        let mut changes = parse_changes(&status, &numstat);
        let untracked = run(git(
            &self.root,
            ["ls-files", "--others", "--exclude-standard", "-z"],
        ))?
        .stdout;
        for path in untracked.split(|byte| *byte == 0).filter(|p| !p.is_empty()) {
            let path = String::from_utf8_lossy(path).into_owned();
            let lines = read_text(&self.root.join(&path)).map(|text| (text.lines().count(), 0));
            changes.push(FileChange {
                path,
                kind: ChangeKind::Added,
                lines,
            });
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(changes)
    }

    /// The unified diff of one file against the last commit. Untracked files show as
    /// wholly added.
    pub fn file_diff(&self, path: &str) -> io::Result<String> {
        let tracked = run(git(&self.root, ["ls-files", "--error-unmatch", "--", path])).is_ok();
        if tracked {
            let base = self.base();
            let output = run(git(
                &self.root,
                [
                    "diff",
                    "--no-renames",
                    "--no-color",
                    "--no-ext-diff",
                    "-U3",
                    &base,
                    "--",
                    path,
                ],
            ))?;
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let Some(text) = read_text(&self.root.join(path)) else {
            return Ok(format!(
                "diff --git a/{path} b/{path}\nnew file\nBinary files /dev/null and b/{path} differ\n"
            ));
        };
        let count = text.lines().count();
        let mut diff = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{count} @@\n"
        );
        for line in text.lines() {
            diff.push('+');
            diff.push_str(line);
            diff.push('\n');
        }
        Ok(diff)
    }
}

fn git<const N: usize>(dir: &Path, args: [&str; N]) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0");
    command
}

/// The file's text, or `None` if it is large, unreadable or not UTF-8.
fn read_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_working_tree_changes() {
        let dir = std::env::temp_dir().join(format!("mansio-worktree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sh = |script: &str| {
            assert!(
                Command::new("sh")
                    .arg("-c")
                    .arg(script)
                    .current_dir(&dir)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        sh(
            "git init -q && git config user.email t@t && git config user.name t \
            && printf 'a\\nb\\n' > kept.txt && git add . && git commit -qm init \
            && printf 'a\\nc\\n' > kept.txt && printf 'new\\n' > fresh.txt \
            && printf 'x\\n' > ignored.log && printf '*.log\\n' > .gitignore",
        );
        let repo = Repo::find(&dir.join(".")).unwrap();
        let changes = repo.changes().unwrap();
        let summary: Vec<_> = changes
            .iter()
            .map(|change| (change.path.as_str(), change.kind, change.lines))
            .collect();
        assert_eq!(
            summary,
            [
                (".gitignore", ChangeKind::Added, Some((1, 0))),
                ("fresh.txt", ChangeKind::Added, Some((1, 0))),
                ("kept.txt", ChangeKind::Modified, Some((1, 1))),
            ]
        );
        assert!(repo.file_diff("kept.txt").unwrap().contains("+c"));
        let (branch, subject) = repo.head();
        assert!(branch.is_some());
        assert_eq!(subject.as_deref(), Some("init"));
        assert!(
            repo.file_diff("fresh.txt")
                .unwrap()
                .contains("@@ -0,0 +1,1 @@\n+new")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
