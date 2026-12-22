//! Codex: `~/.codex/session_index.jsonl` for titles and
//! `~/.codex/sessions/YYYY/MM/DD/rollout-<time>-<session>.jsonl` for sessions.
//!
//! When a session goes back to an earlier message, Codex leaves its file as it is and goes
//! on in a new one, `rollout-<time>-<session>_<file>.jsonl`, whose first record says where
//! in which older file the history before it ends. A fork begins the same way. Codex
//! compresses files it has not used for some weeks to `.jsonl.zst`.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead as _, Read as _};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::dirs::data_dir;
use crate::util::{
    for_each_matching_line, head_lines, last_time, mtime, open, parse_timestamp, tail_lines,
    title_from,
};
use crate::{AgentKind, Prompt, SessionSummary};

const HEAD_BYTES: u64 = 512 * 1024;
const TAIL_BYTES: u64 = 128 * 1024;

pub fn scan(home: &Path) -> io::Result<Vec<SessionSummary>> {
    let root = data_dir(AgentKind::Codex, home);
    let names = thread_names(&root.join("session_index.jsonl"));
    let rollouts = Rollouts::read(&root.join("sessions"));
    let mut sessions: BTreeMap<&str, Vec<&Path>> = BTreeMap::new();
    for rollout in &rollouts.0 {
        let files = sessions.entry(&rollout.session).or_default();
        files.push(&rollout.path);
    }
    Ok(sessions
        .values()
        .filter_map(|files| summarize(files, &names))
        .collect())
}

struct Rollout {
    path: PathBuf,
    session: String,
    /// What later files call this one. The first file of a session has the session's ID.
    id: String,
}

impl Rollout {
    fn new(path: PathBuf) -> Option<Self> {
        let name = stem(&path)?.strip_prefix("rollout-")?;
        // `2026-12-21T17-31-26-`, then the IDs.
        let ids = name.get(20..).filter(|ids| !ids.is_empty()).unwrap_or(name);
        let (session, id) = ids.split_once('_').unwrap_or((ids, ids));
        Some(Self {
            session: session.to_owned(),
            id: id.to_owned(),
            path,
        })
    }
}

/// The name of a session file without its endings.
fn stem(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    name.strip_suffix(".zst")
        .unwrap_or(name)
        .strip_suffix(".jsonl")
}

/// All session files, oldest first.
pub(crate) struct Rollouts(Vec<Rollout>);

impl Rollouts {
    fn read(folder: &Path) -> Self {
        let mut files = Vec::new();
        collect_rollouts(folder, 0, &mut files);
        // By name, which begins with the time. While a file is being compressed it is there
        // twice; the plain one, which comes first, will do.
        files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        files.dedup_by(|b, a| stem(a) == stem(b));
        Self(files.into_iter().filter_map(Rollout::new).collect())
    }

    /// Those in the `sessions` folder that `path` is in.
    pub(crate) fn around(path: &Path) -> Self {
        let folder = path
            .ancestors()
            .find(|folder| folder.file_name().is_some_and(|name| name == "sessions"))
            .or(path.parent());
        folder.map_or(Self(Vec::new()), Self::read)
    }

    /// All files of a session, with those that are no longer part of its history.
    pub(crate) fn of(&self, session: &str) -> Vec<PathBuf> {
        self.0
            .iter()
            .filter(|rollout| rollout.session == session)
            .map(|rollout| rollout.path.clone())
            .collect()
    }

    fn named(&self, id: &str) -> Option<&Path> {
        self.0
            .iter()
            .find(|rollout| rollout.id == id)
            .map(|rollout| rollout.path.as_path())
    }
}

/// The files with the history of the session whose latest file is `path`, oldest first, and
/// how many bytes of each belong to it.
pub(crate) fn history(path: &Path) -> Vec<(PathBuf, u64)> {
    let mut parts = vec![(path.to_owned(), u64::MAX)];
    let mut rollouts = None;
    while let Some((id, end)) = parts.last().and_then(|(path, _)| history_base(path)) {
        let rollouts = rollouts.get_or_insert_with(|| Rollouts::around(path));
        let Some(base) = rollouts.named(&id) else {
            break;
        };
        if parts.iter().any(|(part, _)| part == base) {
            break;
        }
        parts.push((base.to_owned(), end));
    }
    parts.reverse();
    parts
}

/// The older file in which the history before this one is, and where it ends there.
fn history_base(path: &Path) -> Option<(String, u64)> {
    let mut first = String::new();
    open(path).ok()?.read_line(&mut first).ok()?;
    if !first.contains("\"history_base\"") {
        return None;
    }
    let record: Value = serde_json::from_str(&first).ok()?;
    let base = record.get("payload")?.get("history_base")?;
    Some((
        base.get("thread_id")?.as_str()?.to_owned(),
        base.get("end_byte_offset")?.as_u64()?,
    ))
}

/// The latest thread name for each session ID. Later lines override earlier ones.
fn thread_names(path: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let _ = for_each_matching_line(path, "\"thread_name\"", |line| {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let (Some(id), Some(name)) = (
            record.get("id").and_then(Value::as_str),
            record.get("thread_name").and_then(Value::as_str),
        ) {
            names.insert(id.to_owned(), name.to_owned());
        }
    });
    names
}

fn collect_rollouts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && depth < 3 {
            collect_rollouts(&path, depth + 1, out);
        } else if stem(&path).is_some_and(|name| name.starts_with("rollout-")) {
            out.push(path);
        }
    }
}

/// `files` are those of one session, oldest first.
fn summarize(files: &[&Path], names: &HashMap<String, String>) -> Option<SessionSummary> {
    let path = *files.last()?;
    let (id, cwd, mut first_prompt) = head(path)?;
    if !names.contains_key(&id) {
        // The session is known by how it began, also after it went back.
        let earlier = files[..files.len() - 1].iter();
        if let Some(first) = earlier.filter_map(|path| head(path)?.2).next() {
            first_prompt = Some(first);
        }
    }
    let title = names.get(&id).cloned().or(first_prompt)?;
    Some(SessionSummary {
        agent: AgentKind::Codex,
        title: title_from(&title),
        id,
        cwd,
        updated: updated(path),
        path: Some(path.to_owned()),
        run_state: None,
        desktop_app: false,
    })
}

/// When the conversation last went on. Compressed files, which nobody has touched for long,
/// keep the time of the original.
fn updated(path: &Path) -> i64 {
    let last = || {
        path.extension()
            .is_some_and(|ext| ext == "jsonl")
            .then_some(())?;
        let tail = tail_lines(path, TAIL_BYTES).ok()?;
        last_time(&tail, |line| line.contains("\"response_item\""))
    };
    last().unwrap_or_else(|| mtime(path))
}

/// The session's ID, its directory and the first prompt in this file.
fn head(path: &Path) -> Option<(String, Option<PathBuf>, Option<String>)> {
    let mut id = None;
    let mut cwd = None;
    let mut first_prompt = None;
    for line in head_lines(path, HEAD_BYTES).ok()? {
        if line.contains("\"session_meta\"") && id.is_none() {
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let payload = record.get("payload")?;
            id = payload.get("id").and_then(Value::as_str).map(str::to_owned);
            cwd = payload
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from);
        } else if first_prompt.is_none() && is_prompt_line(&line) {
            first_prompt = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|record| prompt_text(&record));
        }
        if id.is_some() && first_prompt.is_some() {
            break;
        }
    }
    Some((id?, cwd, first_prompt))
}

pub fn prompts(path: &Path) -> io::Result<Vec<Prompt>> {
    let mut prompts = Vec::new();
    for (path, end) in history(path) {
        prompts_in(&path, end, &mut prompts)?;
    }
    Ok(prompts)
}

fn prompts_in(path: &Path, end: u64, prompts: &mut Vec<Prompt>) -> io::Result<()> {
    for line in open(path)?.take(end).lines() {
        let line = line?;
        if !is_prompt_line(&line) {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(text) = prompt_text(&record) {
            let timestamp = record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_timestamp);
            prompts.push(Prompt { text, timestamp });
        }
    }
    Ok(())
}

fn is_prompt_line(line: &str) -> bool {
    line.contains("\"UserMessage\"") || line.contains("\"user_message\"")
}

/// A message's text and who wrote it: a prompt, or one of the agent's messages.
pub(crate) fn message_text(record: &Value) -> Option<(crate::search::Role, String)> {
    if let Some(text) = prompt_text(record) {
        return Some((crate::search::Role::User, text));
    }
    let payload = record.get("payload")?;
    let text = match payload.get("type")?.as_str()? {
        "item_completed" => {
            let item = payload.get("item")?;
            if item.get("type")?.as_str()? != "AgentMessage" {
                return None;
            }
            item.get("content")?
                .as_array()?
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "agent_message" => payload.get("message")?.as_str()?.to_owned(),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((crate::search::Role::Agent, text))
}

/// The prompt in a `UserMessage` item or a legacy `user_message` event.
fn prompt_text(record: &Value) -> Option<String> {
    let payload = record.get("payload")?;
    let text = match payload.get("type")?.as_str()? {
        "item_completed" => {
            let item = payload.get("item")?;
            if item.get("type")?.as_str()? != "UserMessage" {
                return None;
            }
            let parts: Vec<&str> = item
                .get("content")?
                .as_array()?
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect();
            parts.join("\n")
        }
        "user_message" => payload.get("message")?.as_str()?.to_owned(),
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_session_that_went_back_is_one() {
        let home = std::env::temp_dir().join(format!("mansio-codex-{}", std::process::id()));
        let day = home.join(".codex/sessions/2026/12/21");
        std::fs::create_dir_all(&day).unwrap();
        let session = "01a29b60-8efc-7263-aeb9-f3c87f1c0d8f";
        let meta = |base: Value| {
            let payload = json!({"id": session, "cwd": "/work", "history_base": base});
            json!({"type": "session_meta", "payload": payload}).to_string() + "\n"
        };
        let said = |text: &str| {
            json!({"payload": {"type": "user_message", "message": text}}).to_string() + "\n"
        };

        // The first file was compressed; the second takes it up after its first prompt.
        let kept = meta(Value::Null) + &said("one");
        let first = kept.clone() + &said("two");
        std::fs::write(
            day.join(format!("rollout-2026-12-21T17-30-38-{session}.jsonl.zst")),
            zstd::encode_all(first.as_bytes(), 0).unwrap(),
        )
        .unwrap();
        let base = json!({"thread_id": session, "end_byte_offset": kept.len()});
        let second = "01a29b60-95d8-7022-be19-0605f70c83b2";
        std::fs::write(
            day.join(format!(
                "rollout-2026-12-21T17-31-26-{session}_{second}.jsonl"
            )),
            meta(base) + &said("another two") + &said("three"),
        )
        .unwrap();

        let sessions = scan(&home).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, session);
        assert_eq!(sessions[0].title, "one");
        let path = sessions[0].path.as_deref().unwrap();
        let prompts: Vec<_> = prompts(path)
            .unwrap()
            .into_iter()
            .map(|prompt| prompt.text)
            .collect();
        assert_eq!(prompts, ["one", "another two", "three"]);
        assert_eq!(Rollouts::around(path).of(session).len(), 2);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn user_message_items() {
        let record = json!({"timestamp": "2026-12-04T08:00:00Z", "payload": {"type": "item_completed",
            "item": {"type": "UserMessage", "content": [{"type": "text", "text": "hello"}]}}});
        assert_eq!(prompt_text(&record).as_deref(), Some("hello"));
        let legacy = json!({"payload": {"type": "user_message", "message": "hi"}});
        assert_eq!(prompt_text(&legacy).as_deref(), Some("hi"));
        let agent =
            json!({"payload": {"type": "item_completed", "item": {"type": "AgentMessage"}}});
        assert_eq!(prompt_text(&agent), None);
    }
}
