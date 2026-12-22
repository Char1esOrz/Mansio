//! The parts of the Agent Client Protocol (v1) that Mansio reads.
//!
//! Everything is lenient: unknown fields are ignored and unknown variants map to
//! `Other`/`Unknown`, so a newer agent does not break the client.

use serde::Deserialize;
use serde_json::Value;

/// A `session/update` notification's payload.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    UserMessageChunk {
        content: ContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
        /// Mansio's own servers put the time the message was sent here, as
        /// `mansio.time`, in seconds since the epoch.
        #[serde(default, rename = "_meta")]
        meta: Option<Value>,
    },
    AgentMessageChunk {
        content: ContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    AgentThoughtChunk {
        content: ContentBlock,
        #[serde(rename = "messageId", default)]
        message_id: Option<String>,
    },
    ToolCall(ToolCallUpdate),
    ToolCallUpdate(ToolCallUpdate),
    Plan {
        #[serde(default)]
        entries: Vec<PlanEntry>,
    },
    AvailableCommandsUpdate {
        #[serde(rename = "availableCommands", default)]
        available_commands: Vec<AvailableCommand>,
    },
    CurrentModeUpdate {
        #[serde(rename = "currentModeId")]
        current_mode_id: String,
    },
    ConfigOptionUpdate {
        #[serde(rename = "configOptions", default)]
        config_options: Vec<ConfigOption>,
    },
    SessionInfoUpdate {
        #[serde(default)]
        title: Option<String>,
    },
    UsageUpdate {
        #[serde(default)]
        used: u64,
        #[serde(default)]
        size: u64,
        /// Agent-specific extras, such as agy's per-turn token counts.
        #[serde(default, rename = "_meta")]
        meta: Option<serde_json::Value>,
    },
    /// A position in the history where the agent can act, such as fork or rewind
    /// (the session cursors draft of ACP).
    CursorUpdate {
        #[serde(rename = "cursorId")]
        cursor_id: String,
        #[serde(default)]
        capabilities: Option<Value>,
        #[serde(default)]
        anchor: Option<Anchor>,
    },
    /// The session ended although the agent goes on (Mansio's Claude Code server, whose
    /// sessions are processes of their own).
    SessionClosed {
        #[serde(default)]
        message: String,
    },
    /// The agent began or ended a turn of its own, such as when a background task finished
    /// (an extension of Mansio's servers).
    OwnTurn {
        running: bool,
        /// It ended because this was used up.
        #[serde(rename = "usageLimit", default)]
        usage_limit: Option<UsageLimit>,
    },
    /// What the agent has is not what it sent: the user went back or opened another
    /// conversation in the agent's own interface. The session has to be opened again (an
    /// extension of Mansio's servers).
    HistoryChanged,
    /// The agent has given a new conversation its ID, by which it can be opened later (an
    /// extension of Mansio's servers).
    ConversationBegan {
        id: String,
    },
    /// What the user was writing in the agent's own interface, for the chat's message box (an
    /// extension of Mansio's servers).
    Draft {
        text: String,
    },
    /// What the agent runs in the background, all of it each time (an extension of
    /// Mansio's servers).
    BackgroundTasks {
        #[serde(default)]
        tasks: Vec<BackgroundTask>,
    },
    #[serde(other)]
    Unknown,
}

/// A limit of the user's account that is used up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLimit {
    /// When it is there again, in seconds since the epoch, if the agent says so.
    #[serde(default)]
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTask {
    pub id: String,
    /// "shell" or "agent"; other kinds are the agent's own.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    /// The tool call that started it.
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub status: TaskStatus,
    /// Unix milliseconds.
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    #[default]
    Running,
    Completed,
    Failed,
    Stopped,
}

/// Where a cursor lies: before or after a message.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub position: String,
}

/// A piece of message content.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        #[serde(default, rename = "mimeType")]
        mime_type: String,
        /// Base64.
        #[serde(default)]
        data: String,
    },
    Audio {},
    ResourceLink {
        uri: String,
        #[serde(default)]
        name: Option<String>,
    },
    Resource {
        resource: Value,
    },
    #[serde(other)]
    Other,
}

impl ContentBlock {
    /// The block as plain text, for display.
    pub fn text(&self) -> String {
        match self {
            Self::Text { text } => text.clone(),
            Self::ResourceLink { uri, name } => name.clone().unwrap_or_else(|| uri.clone()),
            Self::Resource { resource } => resource
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| resource.get("uri").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned(),
            Self::Image { .. } => "[image]".to_owned(),
            Self::Audio {} => "[audio]".to_owned(),
            Self::Other => String::new(),
        }
    }
}

/// A tool call report. The first report (`tool_call`) and later updates
/// (`tool_call_update`) share this shape; in an update every field but the ID may be
/// missing, meaning "unchanged".
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate {
    pub tool_call_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<ToolStatus>,
    #[serde(default)]
    pub content: Option<Vec<ToolCallContent>>,
    #[serde(default)]
    pub locations: Option<Vec<Location>>,
    #[serde(default)]
    pub raw_input: Option<Value>,
    #[serde(default)]
    pub raw_output: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent {
    Content {
        content: ContentBlock,
    },
    Diff {
        path: String,
        #[serde(rename = "oldText", default)]
        old_text: Option<String>,
        #[serde(rename = "newText", default)]
        new_text: String,
    },
    Terminal {
        #[serde(rename = "terminalId")]
        terminal_id: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Location {
    pub path: String,
    #[serde(default)]
    pub line: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AvailableCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// A session setting the agent offers, such as the model or the mode.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOption {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub current_value: Option<Value>,
    #[serde(default)]
    pub options: Vec<ConfigChoice>,
}

impl ConfigOption {
    pub fn current(&self) -> Option<&str> {
        self.current_value.as_ref().and_then(Value::as_str)
    }

    /// The display name of the current choice.
    pub fn current_name(&self) -> Option<&str> {
        let current = self.current()?;
        Some(
            self.options
                .iter()
                .find(|choice| choice.value == current)
                .map_or(current, |choice| choice.name.as_str()),
        )
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct ConfigChoice {
    pub value: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "_meta")]
    pub meta: Option<Value>,
}

impl ConfigChoice {
    /// Whether the agent puts this choice under "More models", as Mansio's Claude Code
    /// server does with older ones.
    pub fn is_extra(&self) -> bool {
        self.meta
            .as_ref()
            .is_some_and(|meta| meta["more"].as_bool() == Some(true))
    }
}

/// What `session/new` and `session/load` return.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSetup {
    /// In `session/new` responses, and in `session/load` ones when the session goes on
    /// under another ID.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub config_options: Vec<ConfigOption>,
    /// Extensions. Mansio's own servers put a fork's history here.
    #[serde(default, rename = "_meta")]
    pub meta: Option<Value>,
}

/// One of the answers a permission request offers.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
}

impl PermissionOption {
    pub fn allows(&self) -> bool {
        self.kind.starts_with("allow")
    }
}

/// The agent asks the user to allow a tool call.
#[derive(Clone, Debug)]
pub struct PermissionRequest {
    /// The JSON-RPC request ID, echoed in the answer.
    pub request_id: Value,
    pub session_id: String,
    pub tool_call: ToolCallUpdate,
    pub options: Vec<PermissionOption>,
}

impl PermissionRequest {
    pub(crate) fn parse(request_id: Value, params: &Value) -> Option<Self> {
        let session_id = params.get("sessionId")?.as_str()?.to_owned();
        // v1 sends `toolCall`; later drafts nest it under `subject`.
        let tool_call = params
            .get("toolCall")
            .or_else(|| {
                params
                    .get("subject")
                    .and_then(|subject| subject.get("toolCall"))
            })
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        let options = params
            .get("options")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        Some(Self {
            request_id,
            session_id,
            tool_call,
            options,
        })
    }
}

/// Why a prompt turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    Refusal,
    Other(String),
}

impl StopReason {
    pub(crate) fn parse(result: &Value) -> Self {
        match result.get("stopReason").and_then(Value::as_str) {
            Some("end_turn") | None => Self::EndTurn,
            Some("cancelled") => Self::Cancelled,
            Some("max_tokens") | Some("max_turn_requests") => Self::MaxTokens,
            Some("refusal") => Self::Refusal,
            Some(other) => Self::Other(other.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_updates_seen_from_agy() {
        let update: SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_1",
            "name": "write_file",
            "status": "completed",
            "kind": "edit",
            "title": "File note.txt",
            "rawOutput": {},
            "content": [{"type": "diff", "path": "/w/note.txt", "newText": "hi"}]
        }))
        .unwrap();
        let SessionUpdate::ToolCallUpdate(call) = update else {
            panic!("wrong variant")
        };
        assert_eq!(call.status, Some(ToolStatus::Completed));
        assert!(matches!(
            call.content.as_deref(),
            Some([ToolCallContent::Diff { old_text: None, .. }])
        ));

        let update: SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "hello"},
            "messageId": "step-4"
        }))
        .unwrap();
        assert!(matches!(
            update,
            SessionUpdate::AgentMessageChunk { message_id: Some(ref id), .. } if id == "step-4"
        ));

        let update: SessionUpdate =
            serde_json::from_value(json!({"sessionUpdate": "something_new", "x": 1})).unwrap();
        assert!(matches!(update, SessionUpdate::Unknown));
    }

    #[test]
    fn parses_permission_requests() {
        let request = PermissionRequest::parse(
            json!(7),
            &json!({
                "sessionId": "s1",
                "toolCall": {"toolCallId": "t1", "title": "rm -rf build", "kind": "execute"},
                "options": [
                    {"optionId": "a", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "r", "name": "Reject", "kind": "reject_once"}
                ]
            }),
        )
        .unwrap();
        assert_eq!(request.tool_call.title.as_deref(), Some("rm -rf build"));
        assert!(request.options[0].allows() && !request.options[1].allows());
    }

    #[test]
    fn reads_config_options() {
        let setup: SessionSetup = serde_json::from_value(json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "model", "name": "Model", "type": "select",
                "currentValue": "gemini-4-neon",
                "options": [{"value": "gemini-4-neon", "name": "Gemini Neon"}]
            }]
        }))
        .unwrap();
        assert_eq!(setup.config_options[0].current_name(), Some("Gemini Neon"));
    }
}
