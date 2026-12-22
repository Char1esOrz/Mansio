//! Codex's thread items as Agent Client Protocol session updates, for the live stream and
//! for the history `thread/resume` returns.

use std::collections::HashSet;

use serde_json::{Value, json};

/// Characters of tool output passed on; the chat shows only the start anyway.
const OUTPUT_CHARS: usize = 20_000;

/// What the conversion remembers between messages.
#[derive(Default)]
pub struct Translator {
    /// Items whose text already arrived in pieces.
    streamed: HashSet<String>,
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn chunk(kind: &str, text: &str, id: &str) -> Value {
    json!({
        "sessionUpdate": kind,
        "content": {"type": "text", "text": text},
        "messageId": id,
    })
}

impl Translator {
    /// A piece of an answer or a thought.
    pub fn delta(&mut self, method: &str, params: &Value) -> Option<Value> {
        let id = text(params, "itemId");
        let kind = match method {
            "item/agentMessage/delta" | "item/plan/delta" => "agent_message_chunk",
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => "agent_thought_chunk",
            // Parts of a summary are paragraphs.
            "item/reasoning/summaryPartAdded" => {
                return self
                    .streamed
                    .contains(id)
                    .then(|| chunk("agent_thought_chunk", "\n\n", id));
            }
            _ => return None,
        };
        self.streamed.insert(id.to_owned());
        Some(chunk(kind, text(params, "delta"), id))
    }

    /// An item that began.
    pub fn started(&self, item: &Value) -> Option<Value> {
        tool_call(item)
    }

    /// An item that ended.
    pub fn completed(&mut self, item: &Value) -> Option<Value> {
        let id = text(item, "id");
        let whole =
            |kind: &str, text: String| (!text.trim().is_empty()).then(|| chunk(kind, &text, id));
        match text(item, "type") {
            "agentMessage" | "plan" | "reasoning" if self.streamed.remove(id) => None,
            "agentMessage" | "plan" => whole("agent_message_chunk", text(item, "text").to_owned()),
            "reasoning" => {
                let parts = |key| {
                    list(item, key)
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n\n")
                };
                let summary = parts("summary");
                let thought = if summary.is_empty() {
                    parts("content")
                } else {
                    summary
                };
                whole("agent_thought_chunk", thought)
            }
            _ => {
                let mut update = tool_call(item)?;
                update["sessionUpdate"] = json!("tool_call_update");
                Some(update)
            }
        }
    }

    /// An item of the history.
    pub fn replayed(&mut self, item: &Value) -> Vec<Value> {
        if text(item, "type") == "userMessage" {
            return user_message(item);
        }
        match tool_call(item) {
            Some(call) => vec![call],
            None => self.completed(item).into_iter().collect(),
        }
    }
}

/// The ID that names a user message: the one Mansio gave it, else Codex's.
pub fn message_id(item: &Value) -> &str {
    item.get("clientId")
        .and_then(Value::as_str)
        .unwrap_or_else(|| text(item, "id"))
}

fn user_message(item: &Value) -> Vec<Value> {
    let id = message_id(item);
    list(item, "content")
        .filter_map(|input| {
            let content = match text(input, "type") {
                "text" => json!({"type": "text", "text": text(input, "text")}),
                "image" => match data_url(text(input, "url")) {
                    Some((mime, data)) => json!({"type": "image", "mimeType": mime, "data": data}),
                    None => json!({"type": "text", "text": "[image]"}),
                },
                "localImage" => json!({"type": "text", "text": "[image]"}),
                "skill" | "mention" => {
                    json!({"type": "text", "text": format!("@{}", text(input, "name"))})
                }
                _ => return None,
            };
            Some(json!({
                "sessionUpdate": "user_message_chunk", "content": content, "messageId": id
            }))
        })
        .collect()
}

fn data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

/// A tool call as it stands: its title, state, and output or diff.
fn tool_call(item: &Value) -> Option<Value> {
    let (title, kind, content) = match text(item, "type") {
        "commandExecution" => {
            let (title, kind) = command_title(item);
            (title, kind, output(text(item, "aggregatedOutput")))
        }
        "fileChange" => {
            let mut names = list(item, "changes").map(|change| file_name(text(change, "path")));
            let first = names.next().unwrap_or_default();
            let title = match names.count() {
                0 => format!("Edit {first}"),
                more => format!("Edit {first} +{more}"),
            };
            (
                title,
                "edit",
                list(item, "changes").flat_map(diffs).collect(),
            )
        }
        "mcpToolCall" => {
            let result = item.get("result").unwrap_or(&Value::Null);
            let mut said: Vec<&str> = list(result, "content")
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect();
            said.extend(item.pointer("/error/message").and_then(Value::as_str));
            (
                format!("{}: {}", text(item, "server"), text(item, "tool")),
                "other",
                output(&said.join("\n")),
            )
        }
        "dynamicToolCall" => (text(item, "tool").to_owned(), "other", Vec::new()),
        "webSearch" => (
            format!("Search {}", text(item, "query")),
            "fetch",
            Vec::new(),
        ),
        "imageView" => (
            format!("View {}", file_name(text(item, "path"))),
            "read",
            Vec::new(),
        ),
        "collabAgentToolCall" => (
            format!("Agent: {}", first_line(text(item, "prompt"))),
            "think",
            Vec::new(),
        ),
        _ => return None,
    };
    // Items without a state of their own are only told of when they are done.
    let status = match text(item, "status") {
        "inProgress" => "in_progress",
        "failed" | "declined" => "failed",
        _ => "completed",
    };
    let mut call = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": text(item, "id"),
        "title": title,
        "kind": kind,
        "status": status,
    });
    if !content.is_empty() {
        call["content"] = Value::Array(content);
    }
    match text(item, "type") {
        "commandExecution" => {
            call["rawInput"] = json!({"command": unwrapped(item)});
        }
        "fileChange" => {
            call["locations"] = list(item, "changes")
                .map(|change| json!({"path": text(change, "path")}))
                .collect();
        }
        _ => {
            if let Some(arguments) = item.get("arguments") {
                call["rawInput"] = arguments.clone();
            }
        }
    }
    Some(call)
}

/// The command without the shell Codex runs it in.
pub fn unwrapped(item: &Value) -> String {
    let actions: Vec<&str> = list(item, "commandActions")
        .map(|action| text(action, "command"))
        .collect();
    match actions[..] {
        [only] if !only.is_empty() => only.to_owned(),
        _ => {
            let command = text(item, "command");
            command
                .split_once(" -lc '")
                .and_then(|(_, rest)| rest.strip_suffix('\''))
                .map(|inner| inner.replace("'\\''", "'"))
                .unwrap_or_else(|| command.to_owned())
        }
    }
}

/// What a command does, when Codex recognized it, else the command.
pub fn command_title(item: &Value) -> (String, &'static str) {
    let actions: Vec<&Value> = list(item, "commandActions").collect();
    if let [action] = actions[..] {
        match text(action, "type") {
            "read" => return (format!("Read {}", text(action, "name")), "read"),
            "search" if !text(action, "query").is_empty() => {
                return (format!("Grep {}", text(action, "query")), "search");
            }
            _ => {}
        }
    }
    (first_line(&unwrapped(item)), "execute")
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or(path.to_owned(), |name| name.to_string_lossy().into_owned())
}

fn output(text: &str) -> Vec<Value> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let text = match text.char_indices().nth(OUTPUT_CHARS) {
        Some((end, _)) => format!("{}\n…", &text[..end]),
        None => text.to_owned(),
    };
    vec![json!({"type": "content", "content": {"type": "text", "text": text}})]
}

/// The diffs of one changed file: a new or deleted file whole, else one per hunk.
fn diffs(change: &Value) -> Vec<Value> {
    let path = text(change, "path");
    let body = text(change, "diff");
    let diff = |old: Value, new: String| json!({"type": "diff", "path": path, "oldText": old, "newText": new});
    match change.pointer("/kind/type").and_then(Value::as_str) {
        Some("add") => return vec![diff(Value::Null, body.to_owned())],
        Some("delete") => return vec![diff(json!(body), String::new())],
        _ => {}
    }
    let mut hunks: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        if line.starts_with("@@") {
            hunks.push(Default::default());
            continue;
        }
        // Before the first hunk there are only file names.
        let Some((old, new)) = hunks.last_mut() else {
            continue;
        };
        let (mark, rest) = line.split_at_checked(1).unwrap_or((" ", ""));
        if mark == "\\" {
            continue;
        }
        for (side, skip) in [(old, "+"), (new, "-")] {
            if mark != skip {
                side.push_str(rest);
                side.push('\n');
            }
        }
    }
    hunks
        .into_iter()
        .map(|(old, new)| diff(json!(old), new))
        .collect()
}

/// Codex's plan as the session's plan.
pub fn plan(params: &Value) -> Value {
    let entries: Vec<Value> = list(params, "plan")
        .map(|step| {
            let status = match text(step, "status") {
                "inProgress" => "in_progress",
                "completed" => "completed",
                _ => "pending",
            };
            json!({"content": text(step, "step"), "status": status, "priority": "medium"})
        })
        .collect();
    json!({"sessionUpdate": "plan", "entries": entries})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_text_is_not_repeated() {
        let mut translator = Translator::default();
        let delta = json!({"itemId": "m1", "delta": "Hel"});
        let update = translator.delta("item/agentMessage/delta", &delta).unwrap();
        assert_eq!(update["content"]["text"], "Hel");
        let item = json!({"type": "agentMessage", "id": "m1", "text": "Hello"});
        assert_eq!(translator.completed(&item), None);
        assert_eq!(
            translator.replayed(&item)[0]["content"]["text"],
            "Hello",
            "history has no pieces"
        );
    }

    #[test]
    fn commands_read_without_their_shell() {
        let item = json!({
            "type": "commandExecution", "id": "c", "status": "completed",
            "command": "/bin/zsh -lc 'touch a && echo '\\''hi'\\'''",
            "commandActions": [], "aggregatedOutput": "hi\n",
        });
        let update = Translator::default().completed(&item).unwrap();
        assert_eq!(update["sessionUpdate"], "tool_call_update");
        assert_eq!(update["title"], "touch a && echo 'hi'");
        assert_eq!(update["content"][0]["content"]["text"], "hi\n");
        let read = json!({"type": "commandExecution", "id": "c", "status": "inProgress",
            "command": "cat a.txt",
            "commandActions": [{"type": "read", "name": "a.txt", "command": "cat a.txt"}]});
        let update = Translator::default().started(&read).unwrap();
        assert_eq!(
            (&update["title"], &update["kind"]),
            (&json!("Read a.txt"), &json!("read"))
        );
        assert_eq!(update["status"], "in_progress");
    }

    #[test]
    fn file_changes_become_diffs() {
        let item = json!({"type": "fileChange", "id": "c", "status": "completed", "changes": [
            {"path": "/w/a.txt", "kind": {"type": "update"},
             "diff": "@@ -1,2 +1,2 @@\n same\n-old\n+new\n@@ -9 +9 @@\n-x\n+y\n"},
            {"path": "/w/b.txt", "kind": {"type": "add"}, "diff": "new\n"},
        ]});
        let update = Translator::default().completed(&item).unwrap();
        assert_eq!(update["title"], "Edit a.txt +1");
        let content = update["content"].as_array().unwrap();
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["oldText"], "same\nold\n");
        assert_eq!(content[0]["newText"], "same\nnew\n");
        assert_eq!(content[2]["oldText"], Value::Null);
    }

    #[test]
    fn user_messages_keep_the_id_mansio_gave() {
        let item = json!({"type": "userMessage", "id": "x", "clientId": "mine", "content": [
            {"type": "text", "text": "look"},
            {"type": "image", "url": "data:image/png;base64,AAAA"},
        ]});
        let updates = Translator::default().replayed(&item);
        assert_eq!(updates[0]["messageId"], "mine");
        assert_eq!(updates[1]["content"]["mimeType"], "image/png");
    }
}
