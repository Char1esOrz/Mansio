//! What agents have made on their own and nothing needs any more.
//!
//! Only places are looked at in which agents make folders without being told where. A
//! folder that the user chose for a project is not in any of them, so it can never be
//! offered. [`remove`] deletes nothing but empty folders and files known to be of no use;
//! with any other file in a folder, the folder stays.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::delete::{entries, is_uuid};
use crate::dirs::{data_dir, pi_sessions};
use crate::{AgentKind, SessionSummary};

/// What was used within this many seconds is left out: something may still use it.
const RECENT: i64 = 24 * 60 * 60;
/// How much of a folder is looked at.
const MAX_ENTRIES: usize = 20_000;

/// What an agent made a folder for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Purpose {
    /// To work in, for a conversation without a project.
    Work,
    /// To keep its records of a project's conversations, or of one conversation.
    Records,
}

/// A folder that no conversation uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub agent: AgentKind,
    pub purpose: Purpose,
    pub path: PathBuf,
    /// Files that may matter to the user. A folder that has any is not deleted.
    pub files: usize,
    /// The size of all files.
    pub bytes: u64,
    /// When something in it was last changed.
    pub changed: i64,
}

impl Folder {
    pub fn is_removable(&self) -> bool {
        self.files == 0
    }

    /// The name to show: of a record folder, that of the project it is about.
    pub fn name(&self, home: &Path) -> String {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        // The path to the desktop app's own folders is long, and always the same.
        if name.contains("-scratch-workspaces-")
            && let Some((_, own)) = name.rsplit_once("-scratch-")
        {
            return format!("scratch-{own}");
        }
        let of_home = format!("{}-", encoded(home));
        name.strip_prefix(&of_home)
            .unwrap_or(&name)
            .trim_start_matches('-')
            .to_owned()
    }
}

/// How Claude Code names the folder with a project's records.
fn encoded(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let is_folder = |path: &PathBuf| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    entries(folder).into_iter().filter(is_folder).collect()
}

fn name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
}

/// The folders agents make to work in when the user has not chosen one.
fn work_folders(home: &Path) -> Vec<(AgentKind, PathBuf)> {
    let mut found = Vec::new();
    let claude = home.join("Library/Application Support/Claude/scratch-workspaces");
    for path in folders_in(&claude)
        .iter()
        .flat_map(|account| folders_in(account))
        .flat_map(|organization| folders_in(&organization))
    {
        if name(&path).starts_with("scratch-") {
            found.push((AgentKind::Claude, path));
        }
    }
    // One folder a day, and in it one for each conversation.
    for day in folders_in(&home.join("Documents/Codex")) {
        if is_day(name(&day)) {
            let paths = folders_in(&day).into_iter();
            found.extend(paths.map(|path| (AgentKind::Codex, path)));
        }
    }
    let agy = data_dir(AgentKind::Antigravity, home);
    for app in ["antigravity", "antigravity-cli"] {
        let paths = folders_in(&agy.join(app).join("scratch")).into_iter();
        found.extend(paths.map(|path| (AgentKind::Antigravity, path)));
    }
    found
}

/// Whether `name` is a date such as 2026-11-23.
fn is_day(name: &str) -> bool {
    name.len() == 10
        && name.char_indices().all(|(index, c)| match index {
            4 | 7 => c == '-',
            _ => c.is_ascii_digit(),
        })
}

/// The folders with records of conversations that are not there.
fn record_folders(home: &Path, sessions: &[SessionSummary]) -> Vec<(AgentKind, PathBuf)> {
    let mut found = Vec::new();
    for path in folders_in(&data_dir(AgentKind::Claude, home).join("projects")) {
        if !has_transcripts(&path) {
            found.push((AgentKind::Claude, path));
        }
    }
    let agy = data_dir(AgentKind::Antigravity, home);
    let apps = ["antigravity", "antigravity-cli"].map(|app| agy.join(app));
    let recorded: Vec<PathBuf> = apps
        .iter()
        .flat_map(|app| entries(&app.join("conversations")))
        .collect();
    for path in apps.iter().flat_map(|app| folders_in(&app.join("brain"))) {
        let id = name(&path);
        if is_uuid(id)
            && !recorded.iter().any(|record| name(record).starts_with(id))
            && !sessions.iter().any(|session| session.id == id)
        {
            found.push((AgentKind::Antigravity, path));
        }
    }
    let pi = folders_in(&pi_sessions(home)).into_iter();
    found.extend(pi.map(|path| (AgentKind::Pi, path)));
    found
}

fn has_transcripts(folder: &Path) -> bool {
    entries(folder)
        .iter()
        .any(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
}

/// Whether `path` is in a folder for temporary files.
fn is_temporary(path: &Path) -> bool {
    let temporary = [
        "/tmp",
        "/private/tmp",
        "/var/folders",
        "/private/var/folders",
    ];
    temporary.iter().any(|folder| path.starts_with(folder))
}

/// Conversations that ran in folders for temporary files, which mostly other programs and
/// agents start. Those without a project are not among them: the desktop apps give them
/// folders of their own, but they are the user's.
pub fn passing_conversations(uses: Uses, now: i64) -> Vec<SessionSummary> {
    let is_passing = |session: &&SessionSummary| {
        session.cwd.as_ref().is_some_and(|cwd| {
            is_temporary(cwd)
                && !uses.chosen.iter().any(|folder| cwd.starts_with(folder))
                && !uses.running.contains(cwd)
        }) && now - session.updated > RECENT
    };
    uses.sessions.iter().filter(is_passing).cloned().collect()
}

/// Whether a file, at `inside` its folder, is of no use without a conversation.
fn is_useless(agent: AgentKind, purpose: Purpose, inside: &Path) -> bool {
    let file = name(inside);
    if file == ".DS_Store" {
        return true;
    }
    match (agent, purpose) {
        // Says that the desktop app has let go of a conversation.
        (AgentKind::Claude, Purpose::Records) => {
            inside.components().count() == 1
                && file
                    .strip_suffix(".desktop-released.json")
                    .is_some_and(is_uuid)
        }
        // The record itself. What the agent wrote for the user is beside it.
        (AgentKind::Antigravity, Purpose::Records) => inside.starts_with(".system_generated"),
        _ => false,
    }
}

struct Contents {
    /// Those of no use.
    useless: Vec<PathBuf>,
    /// How many others there are.
    files: usize,
    /// Each before those in it.
    folders: Vec<PathBuf>,
    bytes: u64,
    changed: i64,
}

fn contents(agent: AgentKind, purpose: Purpose, folder: &Path) -> io::Result<Contents> {
    let mut found = Contents {
        useless: Vec::new(),
        files: 0,
        folders: vec![folder.to_owned()],
        bytes: 0,
        changed: 0,
    };
    let mut next = 0;
    let mut seen = 0;
    while let Some(parent) = found.folders.get(next).cloned() {
        next += 1;
        let mut changed = |meta: &fs::Metadata| {
            let time = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            found.changed = found.changed.max(time.as_secs() as i64);
            Some(())
        };
        changed(&fs::symlink_metadata(&parent)?);
        for entry in fs::read_dir(&parent)? {
            let path = entry?.path();
            seen += 1;
            if seen > MAX_ENTRIES {
                // Something as large was made by someone.
                found.files += 1;
                return Ok(found);
            }
            // Links are not followed. They count as files of the user's.
            let meta = fs::symlink_metadata(&path)?;
            changed(&meta);
            if meta.is_dir() {
                found.folders.push(path);
                continue;
            }
            found.bytes += meta.len();
            let inside = path.strip_prefix(folder).unwrap_or(&path);
            if meta.is_file() && is_useless(agent, purpose, inside) {
                found.useless.push(path);
            } else {
                found.files += 1;
            }
        }
    }
    Ok(found)
}

/// What folders are used for.
#[derive(Clone, Copy, Default)]
pub struct Uses<'a> {
    /// All conversations there are.
    pub sessions: &'a [SessionSummary],
    /// The folders the user has chosen to work in.
    pub chosen: &'a [PathBuf],
    /// Those in which an agent runs now.
    pub running: &'a [PathBuf],
}

/// The folders that agents made and that nothing uses. `now` is in seconds since the epoch.
pub fn folders(home: &Path, uses: Uses, now: i64) -> Vec<Folder> {
    let records = data_dir(AgentKind::Claude, home).join("projects");
    let is_used = |path: &Path| {
        let cwds = uses.sessions.iter().filter_map(|s| s.cwd.as_ref());
        let mut used = cwds.chain(uses.chosen).chain(uses.running);
        // Claude Code may have a conversation there that is not listed.
        used.any(|cwd| cwd.starts_with(path)) || has_transcripts(&records.join(encoded(path)))
    };
    let is_recording = |path: &Path| uses.running.iter().any(|cwd| encoded(cwd) == name(path));
    let work = work_folders(home)
        .into_iter()
        .filter(|(_, path)| !is_used(path))
        .map(|(agent, path)| (agent, Purpose::Work, path));
    let records = record_folders(home, uses.sessions)
        .into_iter()
        .filter(|(_, path)| !is_recording(path))
        .map(|(agent, path)| (agent, Purpose::Records, path));
    let mut found: Vec<Folder> = work
        .chain(records)
        .filter_map(|(agent, purpose, path)| {
            let contents = contents(agent, purpose, &path).ok()?;
            (now - contents.changed > RECENT).then_some(Folder {
                agent,
                purpose,
                path,
                files: contents.files,
                bytes: contents.bytes,
                changed: contents.changed,
            })
        })
        // Records with something of the user's, such as a project's memory, are no litter.
        .filter(|folder| folder.purpose == Purpose::Work || folder.is_removable())
        .collect();
    found.sort_by_key(|folder| (!folder.is_removable(), std::cmp::Reverse(folder.changed)));
    found
}

/// Conversations in which nothing was ever said. They are in no list of sessions.
pub fn empty_conversations(home: &Path, now: i64) -> Vec<SessionSummary> {
    let agy = data_dir(AgentKind::Antigravity, home);
    let changed = |id: &str| {
        let files = ["antigravity", "antigravity-cli"]
            .map(|app| agy.join(app).join("conversations").join(format!("{id}.db")));
        let times = files.iter().filter_map(|file| {
            let time = fs::metadata(file).ok()?.modified().ok()?;
            Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
        });
        times.max().unwrap_or(0)
    };
    crate::agy::without_messages(home)
        .unwrap_or_else(|error| {
            log::debug!("agy conversations without messages: {error}");
            Vec::new()
        })
        .into_iter()
        .map(|session| SessionSummary {
            updated: changed(&session.id),
            ..session
        })
        .filter(|session| now - session.updated > RECENT)
        .collect()
}

/// Deletes a folder, unless there is anything in it by now that may matter.
pub fn remove(folder: &Folder) -> io::Result<()> {
    let found = contents(folder.agent, folder.purpose, &folder.path)?;
    if found.files > 0 {
        return Err(io::ErrorKind::DirectoryNotEmpty.into());
    }
    for file in &found.useless {
        fs::remove_file(file)?;
    }
    // Fails for a folder that is not empty.
    for path in found.folders.iter().rev() {
        fs::remove_dir(path)?;
    }
    if folder.agent == AgentKind::Codex
        && let Some(day) = folder.path.parent().filter(|day| is_day(name(day)))
    {
        let _ = fs::remove_dir(day);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "2964a870-d03e-45db-b598-7c368f8678b5";
    const OTHER: &str = "2964a870-d03e-45db-b598-7c368f8678b6";
    const SCRATCH: &str = "Library/Application Support/Claude/scratch-workspaces/a/b";

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mansio-clean-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn folder(path: PathBuf) -> PathBuf {
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(path: PathBuf) -> PathBuf {
        folder(path.parent().unwrap().to_owned());
        fs::write(&path, "{}").unwrap();
        path
    }

    fn session(id: &str, cwd: &Path) -> SessionSummary {
        SessionSummary {
            agent: AgentKind::Claude,
            id: id.to_owned(),
            title: String::new(),
            cwd: Some(cwd.to_owned()),
            updated: 0,
            path: None,
            run_state: None,
            desktop_app: false,
        }
    }

    fn later() -> i64 {
        let now = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap();
        now.as_secs() as i64 + 2 * RECENT
    }

    fn paths(found: &[Folder]) -> Vec<&Path> {
        let mut paths: Vec<&Path> = found.iter().map(|folder| folder.path.as_path()).collect();
        paths.sort();
        paths
    }

    #[test]
    fn finds_work_folders_without_conversations() {
        let home = home("work");
        let empty = folder(home.join(SCRATCH).join("scratch-2026-12-01-aaaaaa"));
        file(empty.join(".DS_Store"));
        let used = folder(home.join(SCRATCH).join("scratch-2026-12-01-bbbbbb"));
        // Known only by its transcript.
        let unlisted = folder(home.join(SCRATCH).join("scratch-2026-12-01-cccccc"));
        file(home.join(format!(
            ".claude/projects/{}/{ID}.jsonl",
            encoded(&unlisted)
        )));
        let full = home.join(SCRATCH).join("scratch-2026-12-01-dddddd");
        file(full.join("report/a.md"));
        let codex = folder(home.join("Documents/Codex/2026-11-23/a-task"));
        // The user's own.
        folder(home.join("Documents/Codex/notes/mine"));
        folder(home.join("Documents/project"));
        let chosen = folder(home.join("Documents/Codex/2026-11-24/chosen"));

        let uses = Uses {
            sessions: &[session(ID, &used.join("inside"))],
            chosen: &[chosen],
            running: &[],
        };
        let found = folders(&home, uses, later());
        assert_eq!(paths(&found), [&codex, &empty, &full]);
        let of = |path: &Path| found.iter().find(|folder| folder.path == path).unwrap();
        assert!(of(&empty).is_removable() && of(&codex).is_removable());
        assert!(!of(&full).is_removable());
        // Too new to tell.
        assert_eq!(folders(&home, uses, later() - 2 * RECENT), []);

        remove(of(&empty)).unwrap();
        remove(of(&codex)).unwrap();
        assert!(remove(of(&full)).is_err());
        assert!(!empty.exists() && full.join("report/a.md").exists());
        assert!(!codex.parent().unwrap().exists());
        assert!(home.join("Documents/Codex/notes/mine").exists());
        // Something was put there since it was looked at.
        let empty = Folder {
            path: folder(empty.clone()),
            ..of(&empty).clone()
        };
        file(empty.path.join("new.txt"));
        assert!(remove(&empty).is_err());
        assert!(empty.path.join("new.txt").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn finds_records_without_conversations() {
        let home = home("records");
        let projects = home.join(".claude/projects");
        let gone = folder(projects.join("-w-gone/memory"));
        let gone = gone.parent().unwrap().to_owned();
        file(gone.join(format!("{ID}.desktop-released.json")));
        file(projects.join("-w-remembers/memory/MEMORY.md"));
        file(projects.join(format!("-w-used/{ID}.jsonl")));
        file(projects.join(format!("-w-agents/{ID}/subagents/a.jsonl")));

        let cli = home.join(".gemini/antigravity-cli");
        let left = cli.join("brain").join(ID);
        file(left.join(".system_generated/logs/transcript.jsonl"));
        let kept = cli.join("brain").join(OTHER);
        file(kept.join(".system_generated/logs/transcript.jsonl"));
        file(cli.join(format!("conversations/{OTHER}.db")));
        // The agent wrote something for the user.
        let plan = cli.join("brain/2964a870-d03e-45db-b598-7c368f8678b7/plan.md");
        file(plan.clone());

        let running = Uses {
            running: &[PathBuf::from("/w/gone")],
            ..Uses::default()
        };
        assert_eq!(paths(&folders(&home, running, later())), [left.as_path()]);
        let found = folders(&home, Uses::default(), later());
        assert_eq!(paths(&found), [gone.as_path(), left.as_path()]);
        for folder in &found {
            remove(folder).unwrap();
            assert!(!folder.path.exists());
        }
        assert!(plan.exists() && kept.exists());
        assert!(projects.join("-w-remembers/memory/MEMORY.md").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn links_are_not_followed() {
        let home = home("links");
        let mine = file(home.join("mine/a.txt"));
        let scratch = folder(home.join(SCRATCH).join("scratch-2026-12-01-aaaaaa"));
        std::os::unix::fs::symlink(mine.parent().unwrap(), scratch.join("link")).unwrap();
        std::os::unix::fs::symlink(&mine, scratch.join(".DS_Store")).unwrap();
        let found = folders(&home, Uses::default(), later());
        assert_eq!(found[0].files, 2);
        assert!(remove(&found[0]).is_err());
        assert!(mine.exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn conversations_without_a_project_are_not_passing() {
        let own = Path::new("/Users/me").join(SCRATCH).join("scratch-gone");
        let sessions = [
            session("a", Path::new("/private/tmp/a")),
            session("b", Path::new("/private/var/folders/w7/T")),
            session("chosen", Path::new("/private/tmp/mine/part")),
            session("open", Path::new("/private/tmp/open")),
            session("desktop", &own),
            session("project", Path::new("/Users/me/Documents/project")),
            session("like", Path::new("/tmpfiles")),
        ];
        let uses = Uses {
            sessions: &sessions,
            chosen: &["/private/tmp/mine".into()],
            running: &["/private/tmp/open".into()],
        };
        let found = |now| -> Vec<String> {
            let found = passing_conversations(uses, now).into_iter();
            found.map(|session| session.id).collect()
        };
        assert_eq!(found(later()), ["a", "b"]);
        assert!(found(RECENT).is_empty());
    }

    #[test]
    fn names_records_after_their_project() {
        let folder = |name: &str| Folder {
            agent: AgentKind::Claude,
            purpose: Purpose::Records,
            path: Path::new("/Users/me/.claude/projects").join(name),
            files: 0,
            bytes: 0,
            changed: 0,
        };
        let home = Path::new("/Users/me");
        assert_eq!(folder("-Users-me-Documents-a").name(home), "Documents-a");
        assert_eq!(folder("-private-tmp-b").name(home), "private-tmp-b");
        let scratch = "-Users-me-Library-Claude-scratch-workspaces-1f-2e-scratch-2026-12-01-ab";
        assert_eq!(folder(scratch).name(home), "scratch-2026-12-01-ab");
    }
}
