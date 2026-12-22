//! What agy says about itself.
//!
//! agy can have a command name its window: it runs the command whenever something changes
//! and hands it a description of the session as JSON. Mansio passes itself as that command,
//! for the one session it starts (`--settings` is not saved), and keeps the parts below in a
//! file that the chat reads. The description also has the account's address, plan and
//! quota; they are left out before anything is written.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The argument that runs Mansio as agy's title command, followed by the file to write.
pub const STATE_ARG: &str = "--agy-state";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Empty until agy has begun the conversation.
    pub conversation_id: String,
    pub conversation_title: String,
    /// "idle", "working", "tool_use", "authenticating" and others.
    pub agent_state: String,
    /// A question whether a tool may run is open, here or in a subagent.
    pub tool_confirmation_pending: bool,
    /// Commands that run in the background.
    pub task_count: u64,
    pub subagents: Vec<Subagent>,
    /// "auto", "plan" or "accept-edits"; empty for the default.
    pub cycle_mode: String,
    pub model: Model,
    pub context_window: ContextWindow,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Subagent {
    pub name: String,
    pub role: String,
    /// "running", "waiting", "completed" and others.
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    /// Such as "Gemini Neon (Low)".
    pub display_name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextWindow {
    pub total_input_tokens: u64,
    pub context_window_size: u64,
}

impl State {
    /// Reads what agy describes. Fields that are missing or null keep their defaults.
    fn parse(json: &str) -> Option<Self> {
        let mut value: serde_json::Value = serde_json::from_str(json).ok()?;
        value.as_object_mut()?.retain(|_, field| !field.is_null());
        serde_json::from_value(value).ok()
    }

    pub fn load(file: &Path) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(file).ok()?)
    }

    pub fn mode(&self) -> &str {
        match self.cycle_mode.as_str() {
            "" => "default",
            mode => mode,
        }
    }
}

/// Runs as agy's title command: keeps the state in `file` and prints the title.
pub fn record(file: &Path) {
    let mut json = String::new();
    if std::io::stdin().read_to_string(&mut json).is_err() {
        return;
    }
    let Some(state) = State::parse(&json) else {
        return;
    };
    println!("{}", state.conversation_title);
    if let Err(error) = write(file, &state) {
        log::warn!("agy state: {error}");
    }
}

fn write(file: &Path, state: &State) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    // agy may run the next command before this one has ended.
    let partial = file.with_extension(format!("{}.partial", std::process::id()));
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    out.write_all(serde_json::to_string(state)?.as_bytes())?;
    drop(out);
    std::fs::rename(partial, file)
}

/// The arguments that make agy report to `file` through `program`, which is Mansio.
pub fn reporting_args(program: &Path, file: &Path) -> Vec<String> {
    let command = format!("{} {STATE_ARG} {}", quoted(program), quoted(file));
    let settings = serde_json::json!({"title": {"type": "command", "command": command}});
    vec!["--settings".to_owned(), settings.to_string()]
}

/// A path as one word for the shell.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// A new place for the state of one agy, in `dir`.
pub fn new_file(dir: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    Ok(dir.join(format!("{}.json", uuid::Uuid::new_v4())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEN: &str = r#"{"cwd": "/w", "email": "someone@example.com", "plan_tier": "x",
        "quota": {"a": 1}, "conversation_id": "e3a4", "conversation_title": "Rivers",
        "agent_state": "tool_use", "tool_confirmation_pending": true, "task_count": null,
        "model": {"id": "Gemini Neon (Low)", "display_name": "Gemini Neon (Low)", "effort": "low"},
        "subagents": [{"name": "self", "role": "Run it", "model": "x", "status": "waiting"}],
        "context_window": {"total_input_tokens": 21113, "context_window_size": 1048576,
            "current_usage": null}}"#;

    #[test]
    fn keeps_only_what_the_chat_needs() {
        let state = State::parse(SEEN).unwrap();
        assert_eq!(state.conversation_id, "e3a4");
        assert_eq!(state.mode(), "default");
        assert!(state.tool_confirmation_pending);
        assert_eq!(state.subagents[0].status, "waiting");
        assert_eq!(state.context_window.total_input_tokens, 21113);

        let file = std::env::temp_dir().join(format!("mansio-agy-{}.json", std::process::id()));
        write(&file, &state).unwrap();
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(!written.contains("example.com") && !written.contains("quota"));
        assert_eq!(State::load(&file), Some(state));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn quotes_the_command_for_the_shell() {
        let args = reporting_args(
            Path::new("/Applications/It's Mansio.app/mansio"),
            Path::new("/tmp/a b.json"),
        );
        assert_eq!(args[0], "--settings");
        let settings: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(
            settings["title"]["command"],
            r"'/Applications/It'\''s Mansio.app/mansio' --agy-state '/tmp/a b.json'"
        );
    }
}
