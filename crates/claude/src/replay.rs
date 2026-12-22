//! A session's history from Claude Code's own session file.
//!
//! `claude --resume` continues a session without sending its history, so the history
//! is read from `~/.claude/projects/<directory>/<session>.jsonl`. Only message records
//! are read. A rewound session holds several branches; the one shown is the branch that
//! ends at the last message, followed back through `parentUuid`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::translate::Translator;

/// The session file of `session_id`, in whichever project folder holds it.
pub fn find(home: &Path, session_id: &str) -> Option<PathBuf> {
    let name = format!("{session_id}.jsonl");
    let root = mansio_agents::dirs::data_dir(mansio_agents::AgentKind::Claude, home);
    std::fs::read_dir(root.join("projects"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&name))
        .find(|path| path.is_file())
}

/// The messages of the current branch, oldest first.
pub fn branch(text: &str) -> Vec<Value> {
    let mut records: Vec<Value> = Vec::new();
    let mut by_uuid: HashMap<String, usize> = HashMap::new();
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(uuid) = record.get("uuid").and_then(Value::as_str) else {
            continue;
        };
        by_uuid.insert(uuid.to_owned(), records.len());
        records.push(record);
    }
    let is_message = |record: &Value| {
        matches!(
            record.get("type").and_then(Value::as_str),
            Some("user" | "assistant")
        )
    };
    let Some(mut index) = records.iter().rposition(is_message) else {
        return Vec::new();
    };
    let mut on_branch = vec![false; records.len()];
    let mut steps = 0;
    loop {
        on_branch[index] = true;
        // A compaction starts a new chain whose logical parent is the old one.
        let record = &records[index];
        let parent = record
            .get("parentUuid")
            .and_then(Value::as_str)
            .or_else(|| record.get("logicalParentUuid").and_then(Value::as_str));
        match parent.and_then(|parent| by_uuid.get(parent)) {
            Some(&next) if steps < records.len() => {
                index = next;
                steps += 1;
            }
            _ => break,
        }
    }
    // Results of tools called together are recorded side by side, so only one of them
    // is on the chain; the others belong to it as well.
    let tool_uses: HashSet<&str> = records
        .iter()
        .zip(&on_branch)
        .filter(|(_, on)| **on)
        .flat_map(|(record, _)| content_blocks(record))
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|block| block.get("id").and_then(Value::as_str))
        .collect();
    let answers_branch = |record: &Value| {
        record.get("type").and_then(Value::as_str) == Some("user")
            && content_blocks(record).any(|block| {
                block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| tool_uses.contains(id))
            })
    };
    records
        .iter()
        .zip(&on_branch)
        .filter(|(record, on)| is_message(record) && (**on || answers_branch(record)))
        .map(|(record, _)| record.clone())
        .collect()
}

fn content_blocks(record: &Value) -> impl Iterator<Item = &Value> {
    record
        .pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// A conversation read back from its session file.
#[derive(Default)]
pub struct Replay {
    /// The session updates that redraw it. User messages carry their record's ID as
    /// `messageId`, followed by a cursor where the conversation can be rewound or forked.
    pub updates: Vec<Value>,
    /// Each cursor's ID, and the assistant record to resume at for it.
    pub cursors: Vec<(String, String)>,
    /// The last assistant record.
    pub last_assistant: Option<String>,
    /// The model that wrote it.
    pub model: Option<String>,
}

/// The cursor before a user message: the history up to the assistant message before it.
pub fn cursor_update(message_id: &str) -> Value {
    serde_json::json!({
        "sessionUpdate": "cursor_update",
        "cursorId": message_id,
        "capabilities": {"fork": {}, "rewind": {}},
        "anchor": {"type": "user_message", "messageId": message_id, "position": "before"},
    })
}

pub fn updates(messages: &[Value]) -> Replay {
    let mut translator = Translator::default();
    let mut replay = Replay::default();
    for record in messages {
        let skip = [
            "isSidechain",
            "isMeta",
            "isCompactSummary",
            "isVisibleInTranscriptOnly",
        ]
        .iter()
        .any(|flag| record.get(*flag).and_then(Value::as_bool) == Some(true));
        if skip {
            continue;
        }
        let Some(message) = record.get("message") else {
            continue;
        };
        let uuid = record.get("uuid").and_then(Value::as_str);
        match record.get("type").and_then(Value::as_str) {
            Some("user") => {
                let mut updates = translator.user(message, true);
                let mut typed = false;
                let sent = record
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(mansio_agents::parse_timestamp);
                for update in &mut updates {
                    if update["sessionUpdate"] == "user_message_chunk"
                        && let Some(uuid) = uuid
                    {
                        update["messageId"] = serde_json::json!(uuid);
                        if let Some(sent) = sent {
                            update["_meta"] = serde_json::json!({"mansio": {"time": sent}});
                        }
                        typed = true;
                    }
                }
                replay.updates.extend(updates);
                // Before the first answer there is nothing to keep.
                if typed && let (Some(uuid), Some(at)) = (uuid, &replay.last_assistant) {
                    replay.updates.push(cursor_update(uuid));
                    replay.cursors.push((uuid.to_owned(), at.clone()));
                }
            }
            Some("assistant") => {
                replay.updates.extend(translator.assistant(message));
                if let Some(model) = message
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|model| *model != "<synthetic>")
                {
                    replay.model = Some(model.to_owned());
                }
                if let Some(uuid) = uuid {
                    replay.last_assistant = Some(uuid.to_owned());
                }
            }
            _ => {}
        }
    }
    replay
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_last_branch() {
        // b and c both answer a; c was written last, so the branch is a → c → d.
        let text = [
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"role":"user","content":"first"}}"#,
            r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"id":"m1","content":[{"type":"text","text":"old answer"}]}}"#,
            r#"{"type":"assistant","uuid":"c","parentUuid":"a","message":{"id":"m2","content":[{"type":"text","text":"new answer"}]}}"#,
            r#"{"type":"file-history-snapshot","messageId":"x"}"#,
            r#"{"type":"user","uuid":"d","parentUuid":"c","isMeta":true,"message":{"role":"user","content":"note"}}"#,
        ]
        .join("\n");
        let messages = branch(&text);
        let uuids: Vec<_> = messages
            .iter()
            .map(|m| m["uuid"].as_str().unwrap())
            .collect();
        assert_eq!(uuids, ["a", "c", "d"]);
        let replay = updates(&messages);
        let texts: Vec<_> = replay
            .updates
            .iter()
            .map(|u| u["content"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["first", "new answer"]);
        assert_eq!(replay.updates[0]["messageId"], "a");
        assert_eq!(replay.last_assistant.as_deref(), Some("c"));
    }

    #[test]
    fn finds_the_model_that_answered_last() {
        let record = |uuid: &str, model: &str| {
            serde_json::json!({
                "type": "assistant", "uuid": uuid,
                "message": {"id": uuid, "model": model, "content": []}
            })
        };
        let replay = updates(&[
            record("a", "claude-opus-5-6"),
            record("b", "claude-haiku-5-5"),
            record("c", "<synthetic>"),
        ]);
        assert_eq!(replay.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn offers_a_cursor_before_each_later_message() {
        let text = [
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"role":"user","content":"one"}}"#,
            r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"id":"m1","content":[{"type":"text","text":"1"}]}}"#,
            r#"{"type":"user","uuid":"c","parentUuid":"b","timestamp":"2026-12-21T17:02:03.500Z","message":{"role":"user","content":"two"}}"#,
            r#"{"type":"assistant","uuid":"d","parentUuid":"c","message":{"id":"m2","content":[{"type":"text","text":"2"}]}}"#,
        ]
        .join("\n");
        let replay = updates(&branch(&text));
        // The time it was sent goes along, where it was recorded.
        assert!(replay.updates[0].get("_meta").is_none());
        assert_eq!(replay.updates[2]["_meta"]["mansio"]["time"], 1_797_872_523);
        // None before the first message; one before "two", resuming at "1".
        assert_eq!(replay.cursors, [("c".to_owned(), "b".to_owned())]);
        let kinds: Vec<_> = replay
            .updates
            .iter()
            .map(|u| u["sessionUpdate"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user_message_chunk",
                "agent_message_chunk",
                "user_message_chunk",
                "cursor_update",
                "agent_message_chunk"
            ]
        );
    }

    #[test]
    fn keeps_results_of_tools_called_together() {
        // Two tools called at once: both results answer t2's message, side by side.
        let text = [
            r#"{"type":"user","uuid":"a","parentUuid":null,"message":{"role":"user","content":"go"}}"#,
            r#"{"type":"assistant","uuid":"t1","parentUuid":"a","message":{"id":"m","content":[{"type":"tool_use","id":"x","name":"Read","input":{}}]}}"#,
            r#"{"type":"assistant","uuid":"t2","parentUuid":"t1","message":{"id":"m","content":[{"type":"tool_use","id":"y","name":"Read","input":{}}]}}"#,
            r#"{"type":"user","uuid":"rx","parentUuid":"t2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"x","content":"1"}]}}"#,
            r#"{"type":"user","uuid":"ry","parentUuid":"t2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"y","content":"2"}]}}"#,
            r#"{"type":"assistant","uuid":"z","parentUuid":"ry","message":{"id":"n","content":[{"type":"text","text":"done"}]}}"#,
        ]
        .join("\n");
        let uuids: Vec<_> = branch(&text)
            .iter()
            .map(|m| m["uuid"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(uuids, ["a", "t1", "t2", "rx", "ry", "z"]);
    }
}
