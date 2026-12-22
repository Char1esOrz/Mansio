//! pi: `~/.pi/agent/sessions/<encoded cwd>/<timestamp>_<id>.jsonl`, a tree of entries.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::util::{
    for_each_matching_line, head_lines, last_time, mtime, parse_timestamp, tail_lines, title_from,
};
use crate::{AgentKind, Prompt, SessionSummary};

const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: u64 = 128 * 1024;

pub fn scan(home: &Path) -> io::Result<Vec<SessionSummary>> {
    let root = crate::dirs::pi_sessions(home);
    let mut sessions = Vec::new();
    let Ok(projects) = std::fs::read_dir(&root) else {
        return Ok(sessions);
    };
    for project in projects.flatten() {
        let Ok(files) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|ext| ext == "jsonl")
                && let Some(session) = summarize(&path)
            {
                sessions.push(session);
            }
        }
    }
    Ok(sessions)
}

fn summarize(path: &Path) -> Option<SessionSummary> {
    let mut id = None;
    let mut cwd = None;
    let mut name = None;
    let mut first_prompt = None;
    for line in head_lines(path, HEAD_BYTES).ok()? {
        let is_session = line.contains("\"type\":\"session\"");
        let is_message = line.contains("\"type\":\"message\"");
        let is_name = line.contains("\"name\"") && !is_message;
        if !(is_session || is_message || is_name) {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if is_session && id.is_none() {
            id = record.get("id").and_then(Value::as_str).map(str::to_owned);
            cwd = record.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        } else if is_message && first_prompt.is_none() {
            first_prompt = prompt_text(&record);
        } else if is_name {
            name = record
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(name);
        }
    }
    let id = id?;
    let title = name.or(first_prompt)?;
    let tail = tail_lines(path, TAIL_BYTES).unwrap_or_default();
    let last = last_time(&tail, |line| line.contains("\"type\":\"message\""));
    Some(SessionSummary {
        agent: AgentKind::Pi,
        id,
        title: title_from(&title),
        cwd,
        updated: last.unwrap_or_else(|| mtime(path)),
        path: Some(path.to_owned()),
        run_state: None,
        desktop_app: false,
    })
}

pub fn prompts(path: &Path) -> io::Result<Vec<Prompt>> {
    let mut prompts = Vec::new();
    for_each_matching_line(path, "\"type\":\"message\"", |line| {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(text) = prompt_text(&record) {
            let timestamp = record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_timestamp)
                .or_else(|| {
                    record
                        .pointer("/message/timestamp")
                        .and_then(Value::as_i64)
                        .map(|millis| millis / 1000)
                });
            prompts.push(Prompt { text, timestamp });
        }
    })?;
    Ok(prompts)
}

/// A message's text and who wrote it.
pub(crate) fn message_text(record: &Value) -> Option<(crate::search::Role, String)> {
    if let Some(text) = prompt_text(record) {
        return Some((crate::search::Role::User, text));
    }
    let message = record.get("message")?;
    if message.get("role")?.as_str()? != "assistant" {
        return None;
    }
    let text = message
        .get("content")?
        .as_array()?
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some((crate::search::Role::Agent, text))
}

fn prompt_text(record: &Value) -> Option<String> {
    let message = record.get("message")?;
    if message.get("role")?.as_str()? != "user" {
        return None;
    }
    let text = match message.get("content")? {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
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
    fn user_messages_only() {
        let user = json!({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": "你好"}]}});
        assert_eq!(prompt_text(&user).as_deref(), Some("你好"));
        let assistant =
            json!({"type": "message", "message": {"role": "assistant", "content": "hi"}});
        assert_eq!(prompt_text(&assistant), None);
    }
}
