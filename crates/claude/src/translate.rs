//! Claude Code's messages as Agent Client Protocol session updates.
//!
//! The same conversion serves the live stream and the replay of a session file: both
//! carry the Anthropic message shape (`text`, `thinking`, `tool_use` and `tool_result`
//! blocks).

use std::collections::HashSet;

use serde_json::{Value, json};

/// Characters of tool output passed on; the chat shows only the start anyway.
const OUTPUT_CHARS: usize = 20_000;

/// What the conversion remembers between messages.
#[derive(Default)]
pub struct Translator {
    /// Messages whose text and thinking already arrived as stream deltas.
    pub streamed: HashSet<String>,
    /// The message being streamed.
    pub streaming: Option<String>,
    /// Tool calls shown in another form (the to-do list as the plan), whose results
    /// are not shown.
    pub hidden_tools: HashSet<String>,
    /// Tool calls whose content is a diff, kept when their result arrives.
    pub diff_tools: HashSet<String>,
}

impl Translator {
    /// The updates for an assistant message's content.
    pub fn assistant(&mut self, message: &Value) -> Vec<Value> {
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let streamed = self.streamed.contains(id);
        let mut updates = Vec::new();
        for block in blocks(message) {
            match block.get("type").and_then(Value::as_str) {
                Some("text") if !streamed => {
                    let text = str_field(block, "text");
                    if !text.is_empty() {
                        updates.push(chunk("agent_message_chunk", text, id));
                    }
                }
                Some("thinking") if !streamed => {
                    let text = str_field(block, "thinking");
                    if !text.is_empty() {
                        updates.push(chunk("agent_thought_chunk", text, id));
                    }
                }
                Some("tool_use") | Some("server_tool_use") => {
                    updates.extend(self.tool_use(block));
                }
                _ => {}
            }
        }
        updates
    }

    /// The updates for a user message: the user's own text, or tool results.
    pub fn user(&mut self, message: &Value, replay: bool) -> Vec<Value> {
        let mut updates = Vec::new();
        match message.get("content") {
            Some(Value::String(text)) if replay => {
                if let Some(text) = user_text(text) {
                    updates.push(json!({
                        "sessionUpdate": "user_message_chunk",
                        "content": {"type": "text", "text": text}
                    }));
                }
            }
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_result") => updates.extend(self.tool_result(block)),
                        Some("text") if replay => {
                            if let Some(text) = user_text(str_field(block, "text")) {
                                updates.push(json!({
                                    "sessionUpdate": "user_message_chunk",
                                    "content": {"type": "text", "text": text}
                                }));
                            }
                        }
                        Some("image") if replay => {
                            let source = block.get("source").unwrap_or(&Value::Null);
                            let content = match (
                                source.get("media_type").and_then(Value::as_str),
                                source.get("data").and_then(Value::as_str),
                            ) {
                                (Some(mime_type), Some(data)) => json!({
                                    "type": "image", "mimeType": mime_type, "data": data
                                }),
                                _ => json!({"type": "text", "text": "[image]"}),
                            };
                            updates.push(json!({
                                "sessionUpdate": "user_message_chunk",
                                "content": content
                            }));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        updates
    }

    /// The updates for a stream event (`--include-partial-messages`).
    pub fn stream_event(&mut self, event: &Value) -> Vec<Value> {
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let id = event
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(id) = &id {
                    self.streamed.insert(id.clone());
                }
                self.streaming = id;
                Vec::new()
            }
            Some("content_block_delta") => {
                let id = self.streaming.clone().unwrap_or_default();
                let delta = event.get("delta").unwrap_or(&Value::Null);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        vec![chunk("agent_message_chunk", str_field(delta, "text"), &id)]
                    }
                    Some("thinking_delta") => {
                        vec![chunk(
                            "agent_thought_chunk",
                            str_field(delta, "thinking"),
                            &id,
                        )]
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn tool_use(&mut self, block: &Value) -> Vec<Value> {
        let id = str_field(block, "id");
        let name = str_field(block, "name");
        let input = block.get("input").cloned().unwrap_or(Value::Null);
        if name == "TodoWrite" {
            self.hidden_tools.insert(id.to_owned());
            return plan(&input).into_iter().collect();
        }
        let (title, kind) = describe(name, &input);
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": title,
            "kind": kind,
            "status": "in_progress",
            "rawInput": input,
        });
        if let Some(path) = file_path(&input) {
            update["locations"] = json!([{"path": path}]);
        }
        let diffs = diffs(name, &input);
        if !diffs.is_empty() {
            self.diff_tools.insert(id.to_owned());
            update["content"] = Value::Array(diffs);
        }
        vec![update]
    }

    fn tool_result(&mut self, block: &Value) -> Vec<Value> {
        let id = str_field(block, "tool_use_id");
        if self.hidden_tools.contains(id) {
            return Vec::new();
        }
        let failed = block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut update = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if failed { "failed" } else { "completed" },
        });
        // An edit's diff says more than "The file has been updated"; keep it unless the
        // edit failed.
        if failed || !self.diff_tools.contains(id) {
            let text = result_text(block.get("content"));
            if !text.is_empty() {
                update["content"] = json!([{
                    "type": "content",
                    "content": {"type": "text", "text": text}
                }]);
            }
        }
        vec![update]
    }
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn chunk(kind: &str, text: &str, message_id: &str) -> Value {
    json!({
        "sessionUpdate": kind,
        "content": {"type": "text", "text": text},
        "messageId": message_id,
    })
}

/// How a file Mansio sends along with images begins; see `user_content`.
pub const FILE_PREFIX: &str = "<file path=\"";

/// What the user typed, from a recorded user message. Slash commands are recorded as
/// tags; their output and Claude Code's own notes are not the user's words.
pub fn user_text(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty()
        || text.starts_with("<local-command-stdout>")
        || text.starts_with("<local-command-stderr>")
        || text.starts_with("<local-command-caveat>")
        || text.starts_with("<system-reminder>")
        || text.starts_with("[Request interrupted")
        || text.starts_with(FILE_PREFIX)
    {
        return None;
    }
    if let Some(name) = between(text, "<command-name>", "</command-name>") {
        let args = between(text, "<command-args>", "</command-args>").unwrap_or_default();
        let name = if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/{name}")
        };
        return Some(if args.trim().is_empty() {
            name
        } else {
            format!("{name} {}", args.trim())
        });
    }
    let text = mansio_agents::without_paste_tags(text);
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let to = text[from..].find(end)? + from;
    Some(&text[from..to])
}

fn result_text(content: Option<&Value>) -> String {
    let text = match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => block.get("text").and_then(Value::as_str).map(str::to_owned),
                Some("image") => Some("[image]".to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    if text.len() > OUTPUT_CHARS {
        let mut end = OUTPUT_CHARS;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n…", &text[..end])
    } else {
        text
    }
}

fn file_path(input: &Value) -> Option<&str> {
    input
        .get("file_path")
        .or_else(|| input.get("notebook_path"))
        .and_then(Value::as_str)
}

/// A tool call's title and ACP kind.
pub fn describe(name: &str, input: &Value) -> (String, &'static str) {
    let field = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default();
    let first_line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    let file = || {
        file_path(input)
            .map(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .map_or(path.to_owned(), |name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    };
    match name {
        "Bash" => (first_line(field("command")), "execute"),
        "Read" => (format!("Read {}", file()), "read"),
        "Write" => (format!("Write {}", file()), "edit"),
        "Edit" | "MultiEdit" | "NotebookEdit" => (format!("Edit {}", file()), "edit"),
        "Glob" => (format!("Glob {}", field("pattern")), "search"),
        "Grep" => (format!("Grep {}", field("pattern")), "search"),
        "WebFetch" => (format!("Fetch {}", field("url")), "fetch"),
        "WebSearch" => (format!("Search {}", field("query")), "fetch"),
        "Task" | "Agent" => (
            {
                let description = field("description");
                if description.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}: {description}")
                }
            },
            "think",
        ),
        _ => (name.to_owned(), "other"),
    }
}

/// Diffs shown for file edits, from the tool's input.
fn diffs(name: &str, input: &Value) -> Vec<Value> {
    let Some(path) = file_path(input) else {
        return Vec::new();
    };
    let field =
        |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    match name {
        "Write" => vec![json!({
            "type": "diff", "path": path, "oldText": null,
            "newText": field(input, "content").unwrap_or_default(),
        })],
        "Edit" => vec![json!({
            "type": "diff", "path": path,
            "oldText": field(input, "old_string"),
            "newText": field(input, "new_string").unwrap_or_default(),
        })],
        "MultiEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|edit| {
                json!({
                    "type": "diff", "path": path,
                    "oldText": field(edit, "old_string"),
                    "newText": field(edit, "new_string").unwrap_or_default(),
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The to-do list as the session's plan.
fn plan(input: &Value) -> Option<Value> {
    let todos = input.get("todos")?.as_array()?;
    let entries: Vec<Value> = todos
        .iter()
        .filter_map(|todo| {
            let content = todo.get("content")?.as_str()?;
            let status = todo
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            Some(json!({"content": content, "status": status, "priority": "medium"}))
        })
        .collect();
    Some(json!({"sessionUpdate": "plan", "entries": entries}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_text_is_not_repeated() {
        let mut translator = Translator::default();
        translator.stream_event(&json!({"type": "message_start", "message": {"id": "m1"}}));
        let delta = translator.stream_event(&json!({
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "Hel"}
        }));
        assert_eq!(delta[0]["content"]["text"], "Hel");
        assert_eq!(delta[0]["messageId"], "m1");
        let whole = translator.assistant(&json!({
            "id": "m1",
            "content": [
                {"type": "text", "text": "Hello"},
                {"type": "tool_use", "id": "t1", "name": "Edit",
                 "input": {"file_path": "/x/a.rs", "old_string": "a", "new_string": "b"}}
            ]
        }));
        assert_eq!(whole.len(), 1, "only the tool call: {whole:?}");
        assert_eq!(whole[0]["title"], "Edit a.rs");
        assert_eq!(whole[0]["content"][0]["type"], "diff");
        let result = translator.user(
            &json!({"content": [{"type": "tool_result", "tool_use_id": "t1",
                                  "content": "The file has been updated"}]}),
            false,
        );
        assert_eq!(result[0]["status"], "completed");
        assert!(result[0].get("content").is_none(), "the diff stays");
    }

    #[test]
    fn todo_list_becomes_the_plan() {
        let mut translator = Translator::default();
        let updates = translator.assistant(&json!({"id": "m", "content": [{
            "type": "tool_use", "id": "t", "name": "TodoWrite",
            "input": {"todos": [{"content": "Read", "status": "completed"},
                                {"content": "Write", "status": "in_progress"}]}
        }]}));
        assert_eq!(updates[0]["sessionUpdate"], "plan");
        assert_eq!(updates[0]["entries"][1]["status"], "in_progress");
        let result = translator.user(
            &json!({"content": [{"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}),
            false,
        );
        assert!(result.is_empty());
    }

    #[test]
    fn recorded_commands_read_as_typed() {
        assert_eq!(
            user_text(
                "<command-name>/compact</command-name>\n<command-args>keep it short</command-args>"
            )
            .as_deref(),
            Some("/compact keep it short")
        );
        assert_eq!(
            user_text("<local-command-stdout>done</local-command-stdout>"),
            None
        );
        assert_eq!(user_text(" hello ").as_deref(), Some("hello"));
    }
}
