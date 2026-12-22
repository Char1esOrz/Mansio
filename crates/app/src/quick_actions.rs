//! Buttons above the prompt box that send common commands and keys to the agent.
//!
//! Each agent has a few built-in actions. More can be added in `quick-actions.json` in
//! Mansio's data folder:
//!
//! ```json
//! {
//!   "claude": [{ "label": "Continue", "text": "continue" }],
//!   "*": [{ "label": "Interrupt twice", "keys": ["esc", "esc"] }]
//! }
//! ```
//!
//! `text` is sent as a prompt (typed when it starts with `/`, pasted otherwise) followed by
//! Return; `keys` are sent as separate key presses. The key `"*"` applies to every agent.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use gpui_kit::App;
use mansio_agents::AgentKind;
use serde::Deserialize;

use crate::l10n::t;
use crate::settings;

const FILE_NAME: &str = "quick-actions.json";

const TEMPLATE: &str = r#"{
  "_help": "Buttons shown above the prompt box. Keys: an agent id (claude, codex, agy, pi, shell) or * for all. Each button has a label and either text (sent as a prompt, then Return) or keys (esc, enter, tab, shift-tab, up, down, left, right, space, backspace, ctrl-a … ctrl-z).",
  "*": [],
  "claude": [
    { "label": "继续", "text": "继续" }
  ]
}
"#;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Input {
    /// Sent as a prompt, then Return.
    Text(String),
    /// Separate key presses.
    Keys(Vec<Cow<'static, [u8]>>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QuickAction {
    pub label: String,
    pub input: Input,
}

#[derive(Debug, Deserialize)]
struct CustomEntry {
    label: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    keys: Option<Vec<String>>,
}

/// Actions from `quick-actions.json`, reloaded when the file changes.
#[derive(Default)]
pub(crate) struct CustomActions {
    modified: Option<SystemTime>,
    by_agent: HashMap<String, Vec<QuickAction>>,
    pub error: Option<String>,
}

pub(crate) fn file_path() -> PathBuf {
    settings::data_dir().join(FILE_NAME)
}

/// Creates the file with an example if it does not exist yet, and returns its path.
pub(crate) fn ensure_file() -> std::io::Result<PathBuf> {
    let path = file_path();
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, TEMPLATE)?;
    }
    Ok(path)
}

impl CustomActions {
    /// Rereads the file if it changed. Returns whether anything changed.
    pub fn reload_if_changed(&mut self) -> bool {
        let modified = std::fs::metadata(file_path())
            .and_then(|metadata| metadata.modified())
            .ok();
        if modified == self.modified {
            return false;
        }
        self.modified = modified;
        self.by_agent.clear();
        self.error = None;
        let Some(_) = modified else { return true };
        let parsed = std::fs::read_to_string(file_path())
            .map_err(|error| error.to_string())
            .and_then(|text| {
                serde_json::from_str::<HashMap<String, serde_json::Value>>(&text)
                    .map_err(|error| error.to_string())
            });
        match parsed {
            Ok(map) => {
                for (agent, value) in map {
                    if agent.starts_with('_') {
                        continue;
                    }
                    match serde_json::from_value::<Vec<CustomEntry>>(value) {
                        Ok(entries) => {
                            let actions = entries.into_iter().filter_map(to_action).collect();
                            self.by_agent.insert(agent, actions);
                        }
                        Err(error) => self.error = Some(format!("{agent}: {error}")),
                    }
                }
            }
            Err(error) => self.error = Some(error),
        }
        true
    }

    fn for_agent(&self, agent: AgentKind) -> impl Iterator<Item = &QuickAction> {
        self.by_agent
            .get("*")
            .into_iter()
            .chain(self.by_agent.get(agent.id()))
            .flatten()
    }
}

fn to_action(entry: CustomEntry) -> Option<QuickAction> {
    let input = match (entry.text, entry.keys) {
        (Some(text), _) => Input::Text(text),
        (None, Some(keys)) => Input::Keys(
            keys.iter()
                .map(|name| key_bytes(name).map(Cow::Owned))
                .collect::<Option<Vec<_>>>()?,
        ),
        (None, None) => return None,
    };
    Some(QuickAction {
        label: entry.label,
        input,
    })
}

/// The bytes a terminal sends for a named key.
fn key_bytes(name: &str) -> Option<Vec<u8>> {
    let name = name.trim().to_ascii_lowercase();
    let bytes: &[u8] = match name.as_str() {
        "esc" | "escape" => b"\x1b",
        "enter" | "return" => b"\r",
        "tab" => b"\t",
        "shift-tab" => b"\x1b[Z",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "left" => b"\x1b[D",
        "space" => b" ",
        "backspace" => b"\x7f",
        _ => {
            let letter = name.strip_prefix("ctrl-")?;
            let [byte] = letter.as_bytes() else {
                return None;
            };
            if !byte.is_ascii_lowercase() {
                return None;
            }
            return Some(vec![byte - b'a' + 1]);
        }
    };
    Some(bytes.to_vec())
}

fn keys(parts: &[&'static [u8]]) -> Input {
    Input::Keys(parts.iter().map(|part| Cow::Borrowed(*part)).collect())
}

fn command(text: &str) -> Input {
    Input::Text(text.to_owned())
}

/// Built-in actions, then the user's own.
pub(crate) fn for_agent(agent: AgentKind, custom: &CustomActions, cx: &App) -> Vec<QuickAction> {
    let action = |key: &str, input: Input| QuickAction {
        label: t!(cx, key),
        input,
    };
    // Commands that start a new session (such as /clear or /new) are left out: the tab
    // would lose track of its session.
    let mut actions = match agent {
        AgentKind::Claude => vec![
            action("quick-interrupt", keys(&[b"\x1b"])),
            action("quick-compact", command("/compact")),
            action("quick-model", command("/model")),
        ],
        AgentKind::Codex => vec![
            action("quick-interrupt", keys(&[b"\x1b"])),
            action("quick-compact", command("/compact")),
            action("quick-model", command("/model")),
            action("quick-diff", command("/diff")),
            action("quick-status", command("/status")),
        ],
        AgentKind::Pi => vec![
            action("quick-interrupt", keys(&[b"\x1b"])),
            action("quick-compact", command("/compact")),
            action("quick-model", command("/model")),
            action("quick-session", command("/session")),
        ],
        AgentKind::Antigravity => vec![
            action("quick-interrupt", keys(&[b"\x1b"])),
            action("quick-compact", command("/compact")),
        ],
        AgentKind::Shell => vec![
            action("quick-ctrl-c", keys(&[b"\x03"])),
            action("quick-clear-screen", keys(&[b"\x0c"])),
        ],
    };
    actions.extend(custom.for_agent(agent).cloned());
    actions
}

#[cfg(test)]
mod tests {
    use super::key_bytes;

    #[test]
    fn names_keys() {
        assert_eq!(key_bytes("Esc").as_deref(), Some(&b"\x1b"[..]));
        assert_eq!(key_bytes("ctrl-c").as_deref(), Some(&b"\x03"[..]));
        assert_eq!(key_bytes("shift-tab").as_deref(), Some(&b"\x1b[Z"[..]));
        assert_eq!(key_bytes("ctrl-1"), None);
        assert_eq!(key_bytes("hyper"), None);
    }
}
