//! Claude Code: `~/.claude/projects/<encoded cwd>/<session id>.jsonl`.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::dirs::data_dir;
use crate::util::{
    for_each_matching_line, head_lines, last_time, mtime, parse_timestamp, tail_lines, title_from,
};
use crate::{AgentKind, Prompt, SessionSummary};

const USER_RECORD: &str = "\"type\":\"user\"";
const HEAD_BYTES: u64 = 512 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;

pub fn scan(home: &Path) -> io::Result<Vec<SessionSummary>> {
    let root = data_dir(AgentKind::Claude, home).join("projects");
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
    let id = path.file_stem()?.to_str()?.to_owned();
    let mut cwd: Option<PathBuf> = None;
    let mut first_prompt = None;
    let mut entrypoint: Option<String> = None;
    for line in head_lines(path, HEAD_BYTES).ok()? {
        if cwd.is_some() && first_prompt.is_some() {
            break;
        }
        // Only message records carry these fields; nothing else is parsed.
        if !line.contains(USER_RECORD) && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = record.get("cwd").and_then(Value::as_str).map(PathBuf::from);
        }
        if entrypoint.is_none() {
            entrypoint = record
                .get("entrypoint")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if first_prompt.is_none() {
            first_prompt = prompt_text(&record);
        }
    }

    let mut custom_title = None;
    let tail = tail_lines(path, TAIL_BYTES).unwrap_or_default();
    for line in &tail {
        if line.contains("\"type\":\"custom-title\"")
            && let Ok(record) = serde_json::from_str::<Value>(line)
            && let Some(title) = record.get("customTitle").and_then(Value::as_str)
        {
            custom_title = Some(title.to_owned());
        }
    }

    // Sessions without a single prompt (for example, opened and closed at once) are not
    // listed by Claude Code either.
    let first_prompt = first_prompt?;
    let title = title_from(custom_title.as_deref().unwrap_or(&first_prompt));
    Some(SessionSummary {
        agent: AgentKind::Claude,
        id,
        title,
        cwd,
        updated: last_time(&tail, is_message_line).unwrap_or_else(|| mtime(path)),
        path: Some(path.to_owned()),
        run_state: None,
        desktop_app: entrypoint.as_deref() == Some("claude-desktop"),
    })
}

/// Whether a record is part of the conversation. Resuming a session also writes records, but
/// not such ones.
fn is_message_line(line: &str) -> bool {
    line.contains("\"type\":\"assistant\"")
        || (line.contains(USER_RECORD) && !line.contains("\"isMeta\":true"))
}

pub fn prompts(path: &Path) -> io::Result<Vec<Prompt>> {
    let mut prompts = Vec::new();
    for_each_matching_line(path, USER_RECORD, |line| {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(text) = prompt_text(&record) {
            let timestamp = record
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_timestamp);
            prompts.push(Prompt { text, timestamp });
        }
    })?;
    Ok(prompts)
}

/// A message's text and who wrote it: a prompt, or the text of an answer.
pub(crate) fn message_text(record: &Value) -> Option<(crate::search::Role, String)> {
    if let Some(text) = prompt_text(record) {
        return Some((crate::search::Role::User, text));
    }
    if record.get("type")?.as_str()? != "assistant"
        || record.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let text = record
        .pointer("/message/content")?
        .as_array()?
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some((crate::search::Role::Agent, text))
}

/// The text the user typed, if this record is a prompt (not a tool result, a meta message
/// or a sidechain message).
fn prompt_text(record: &Value) -> Option<String> {
    if record.get("type")?.as_str()? != "user"
        || record.get("isMeta").and_then(Value::as_bool) == Some(true)
        || record.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let content = record.get("message")?.get("content")?;
    let raw = match content {
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    // Mansio sends the files a message with images mentions as
                    // blocks of their own, which are not what the user typed.
                    Some("text") => parts.extend(
                        item.get("text")
                            .and_then(Value::as_str)
                            .filter(|text| !text.starts_with("<file path=\""))
                            .map(str::to_owned),
                    ),
                    Some("tool_result") => return None,
                    _ => {}
                }
            }
            parts.join("\n")
        }
        _ => return None,
    };
    clean_prompt(&raw)
}

/// Removes markup Claude Code adds around prompts and turns slash commands back into
/// what the user typed.
fn clean_prompt(raw: &str) -> Option<String> {
    let text = raw.trim();
    if let Some(name) = between(text, "<command-name>", "</command-name>") {
        let args = between(text, "<command-args>", "</command-args>").unwrap_or("");
        let command = if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/{name}")
        };
        return Some(format!("{command} {args}").trim().to_owned());
    }
    if text.starts_with("<local-command")
        || text.starts_with("Caveat:")
        || text.starts_with("[Request interrupted")
    {
        return None;
    }
    let mut cleaned = without_paste_tags(text);
    while let Some(start) = cleaned.find("<system-reminder>") {
        let end = cleaned[start..]
            .find("</system-reminder>")
            .map_or(cleaned.len(), |end| start + end + 18);
        cleaned.replace_range(start..end, "");
    }
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

/// Removes the tags Claude Code puts around text the user pasted, keeping the text.
pub fn without_paste_tags(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        kept.push_str(before);
        let name = tag[1..].strip_prefix('/').unwrap_or(&tag[1..]);
        let end = name
            .strip_prefix("pasted_content")
            .filter(|after| after.starts_with(['>', ' ']))
            .and_then(|_| tag.find('>'));
        if let Some(end) = end {
            rest = &tag[end + 1..];
        } else {
            kept.push('<');
            rest = &tag[1..];
        }
    }
    kept.push_str(rest);
    kept
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(text[start..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn opening_a_session_does_not_make_it_newer() {
        let path = std::env::temp_dir().join(format!("mansio-opened-{}.jsonl", std::process::id()));
        let lines = [
            r#"{"type":"user","cwd":"/p","timestamp":"2026-01-02T03:04:05.000Z","message":{"content":"hi"}}"#,
            r#"{"type":"assistant","timestamp":"2026-01-02T03:04:09.000Z","message":{"content":[]}}"#,
            r#"{"type":"user","isMeta":true,"timestamp":"2026-02-02T00:00:00.000Z","message":{"content":"x"}}"#,
            r#"{"type":"mode","timestamp":"2026-02-02T00:00:00.000Z"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let session = summarize(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            Some(session.updated),
            parse_timestamp("2026-01-02T03:04:09Z")
        );
    }

    #[test]
    fn plain_prompt() {
        let record = json!({"type": "user", "message": {"content": "fix the bug"}});
        assert_eq!(prompt_text(&record).as_deref(), Some("fix the bug"));
    }

    #[test]
    fn keeps_pasted_text_without_its_tags() {
        let text =
            "<pasted_content id=\"6eec\">\n错误 a < b\n</pasted_content id=\"6eec\">\n\n看看";
        assert_eq!(clean_prompt(text).as_deref(), Some("错误 a < b\n\n\n看看"));
        assert_eq!(
            without_paste_tags("<pasted_contents> <b"),
            "<pasted_contents> <b"
        );
    }

    #[test]
    fn skips_tool_results_and_meta() {
        let tool = json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "x"}]}});
        assert_eq!(prompt_text(&tool), None);
        let meta = json!({"type": "user", "isMeta": true, "message": {"content": "x"}});
        assert_eq!(prompt_text(&meta), None);
    }

    #[test]
    fn strips_reminders_and_commands() {
        let record = json!({"type": "user", "message": {"content": [
            {"type": "text", "text": "<system-reminder>\nnoise\n</system-reminder>"},
            {"type": "text", "text": "real question"},
            {"type": "text", "text": "<file path=\"/p/a.txt\">\nbody\n</file>"}
        ]}});
        assert_eq!(prompt_text(&record).as_deref(), Some("real question"));
        let command = json!({"type": "user", "message": {"content":
            "<command-message>compact</command-message>\n<command-name>/compact</command-name>\n<command-args>keep it short</command-args>"}});
        assert_eq!(
            prompt_text(&command).as_deref(),
            Some("/compact keep it short")
        );
    }
}
