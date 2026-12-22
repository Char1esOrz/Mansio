//! Mansio's shortcuts, and the user's changes to them in `shortcuts.json` in the data
//! folder:
//!
//! ```json
//! { "open-file": "cmd-o", "toggle-composer": null }
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::*;

use crate::settings;
use crate::workspace::*;

const FILE_NAME: &str = "shortcuts.json";

const TEMPLATE: &str = r#"{
}
"#;

type MakeAction = fn() -> Box<dyn Action>;

/// The actions a shortcut can be chosen for, with their usual keys. An action's name is
/// that of its menu item's message, without `menu-`.
const ACTIONS: &[(&str, &[&str], MakeAction)] = &[
    ("new-session", &["cmd-t"], || Box::new(NewSession)),
    ("close-tab", &["cmd-w"], || Box::new(CloseTab)),
    ("reopen-tab", &["cmd-shift-t"], || Box::new(ReopenTab)),
    ("find", &["cmd-f"], || Box::new(Find)),
    ("find-next", &["cmd-g"], || Box::new(FindNext)),
    ("find-previous", &["cmd-shift-g"], || Box::new(FindPrevious)),
    ("next-tab", &["cmd-shift-]", "ctrl-tab"], || {
        Box::new(NextTab)
    }),
    ("previous-tab", &["cmd-shift-[", "ctrl-shift-tab"], || {
        Box::new(PreviousTab)
    }),
    ("toggle-sidebar", &["cmd-b"], || Box::new(ToggleSidebar)),
    ("toggle-timeline", &["cmd-j"], || Box::new(ToggleTimeline)),
    ("side-chat", &["cmd-;"], || Box::new(OpenSideChat)),
    ("browser", &["cmd-shift-b"], || Box::new(OpenBrowser)),
    ("toggle-composer", &["cmd-e"], || Box::new(ToggleComposer)),
    ("focus-composer", &["cmd-l"], || Box::new(FocusComposer)),
    ("quick-switch", &["cmd-k"], || Box::new(QuickSwitch)),
    ("open-file", &["cmd-p"], || Box::new(OpenFile)),
    ("rename", &[], || Box::new(RenameSession)),
    ("delete", &[], || Box::new(DeleteSession)),
    ("toggle-pin", &[], || Box::new(TogglePin)),
    ("fork", &["cmd-shift-d"], || Box::new(ForkSession)),
    ("rewind", &["cmd-shift-r"], || Box::new(RewindConversation)),
    ("refresh", &["cmd-r"], || Box::new(RefreshSessions)),
    ("settings", &["cmd-,"], || Box::new(OpenSettings)),
    ("tasks", &["cmd-shift-s"], || Box::new(OpenTasks)),
    ("usage", &["cmd-shift-u"], || Box::new(OpenUsage)),
    ("larger-text", &["cmd-=", "cmd-+"], || Box::new(LargerText)),
    ("smaller-text", &["cmd--"], || Box::new(SmallerText)),
    ("usual-text", &["cmd-0"], || Box::new(UsualText)),
    ("split", &["cmd-\\"], || Box::new(ToggleSplit)),
    ("toggle-cli", &["cmd-shift-m"], || Box::new(ToggleCli)),
    ("shortcuts", &["cmd-/"], || Box::new(ShowShortcuts)),
    ("next-waiting", &["cmd-i"], || Box::new(NextWaiting)),
];

/// The user's changes, as they were at launch: keys by action, or none.
#[derive(Default)]
pub(crate) struct Changes {
    pub keys: BTreeMap<String, Option<String>>,
    /// What is wrong with the file.
    pub error: Option<String>,
}

impl Global for Changes {}

pub(crate) fn file_path() -> PathBuf {
    settings::data_dir().join(FILE_NAME)
}

pub(crate) fn ensure_file() -> std::io::Result<PathBuf> {
    let path = file_path();
    if !path.exists() {
        std::fs::create_dir_all(settings::data_dir())?;
        std::fs::write(&path, TEMPLATE)?;
    }
    Ok(path)
}

/// Keeps what can be used and says what cannot.
fn parse(text: &str) -> Changes {
    let keys: BTreeMap<String, Option<String>> = match serde_json::from_str(text) {
        Ok(keys) => keys,
        Err(error) => {
            return Changes {
                keys: BTreeMap::new(),
                error: Some(error.to_string()),
            };
        }
    };
    let mut changes = Changes::default();
    for (action, keys) in keys {
        let problem = if !ACTIONS.iter().any(|(name, ..)| *name == action) {
            Some(format!("\"{action}\""))
        } else {
            keys.as_deref()
                .filter(|keys| !usable(keys))
                .map(|keys| format!("\"{action}\": \"{keys}\""))
        };
        match problem {
            Some(problem) => changes.error = Some(problem),
            None => {
                changes.keys.insert(action, keys);
            }
        }
    }
    changes
}

/// Whether GPUI reads these keys, and they leave plain typing alone.
fn usable(keys: &str) -> bool {
    !keys.trim().is_empty()
        && keys.split_whitespace().all(|keys| {
            Keystroke::parse_with_os(keys, OperatingSystem::Mac).is_ok_and(|stroke| {
                let modifiers = stroke.modifiers;
                let function = stroke
                    .key
                    .strip_prefix('f')
                    .is_some_and(|number| number.parse::<u8>().is_ok());
                // Keep the system quit shortcut available even in a custom key map.
                let quit = modifiers.platform
                    && !modifiers.control
                    && !modifiers.alt
                    && !modifiers.shift
                    && stroke.key.eq_ignore_ascii_case("q");
                !quit && (modifiers.platform || modifiers.control || function)
            })
        })
}

pub(crate) fn init(cx: &mut App) {
    let changes = match std::fs::read_to_string(file_path()) {
        Ok(text) => parse(&text),
        Err(_) => Changes::default(),
    };
    if let Some(error) = &changes.error {
        log::warn!("{FILE_NAME}: {error}");
    }
    let Ok(context) = KeyBindingContextPredicate::parse(KEY_CONTEXT) else {
        return;
    };
    let context = Rc::new(context);
    let mut bindings = Vec::new();
    for (name, usual, action) in ACTIONS {
        let keys: Vec<&str> = match changes.keys.get(*name) {
            Some(chosen) => chosen.as_deref().into_iter().collect(),
            None => usual.to_vec(),
        };
        for keys in keys {
            match KeyBinding::load(keys, action(), Some(context.clone()), false, None, cx) {
                Ok(binding) => bindings.push(binding),
                Err(error) => log::warn!("{FILE_NAME}: {name}: {error}"),
            }
        }
    }
    cx.bind_keys(bindings);
    cx.set_global(changes);
}

/// The key caps of keys in GPUI's notation, such as `cmd-shift-o`.
pub(crate) fn caps(keys: &str) -> Vec<String> {
    let mut caps = Vec::new();
    for stroke in keys.split_whitespace() {
        let mut rest = stroke;
        while let Some((modifier, after)) = rest.split_once('-').filter(|(_, key)| !key.is_empty())
        {
            caps.push(
                match modifier {
                    "cmd" => "⌘",
                    "shift" => "⇧",
                    "alt" => "⌥",
                    "ctrl" => "⌃",
                    other => other,
                }
                .to_owned(),
            );
            rest = after;
        }
        caps.push(rest.to_uppercase());
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::{caps, parse};

    #[test]
    fn reads_changes_and_refuses_what_would_block_typing() {
        let changes = parse(r#"{"open-file": "cmd-o", "split": null}"#);
        assert_eq!(changes.error, None);
        assert_eq!(changes.keys["open-file"].as_deref(), Some("cmd-o"));
        assert_eq!(changes.keys["split"], None);
        for wrong in [
            r#"{"open-file": "cmd-q"}"#,
            r#"{"open-file": "o"}"#,
            r#"{"open-file": "shift-o"}"#,
            r#"{"open-file": ""}"#,
            r#"{"no-such": "cmd-o"}"#,
            "{",
        ] {
            let changes = parse(wrong);
            assert!(changes.error.is_some(), "{wrong}");
            assert!(changes.keys.is_empty());
        }
    }

    #[test]
    fn shows_keys_as_caps() {
        assert_eq!(caps("cmd-shift-o"), ["⌘", "⇧", "O"]);
        assert_eq!(caps("ctrl--"), ["⌃", "-"]);
        assert_eq!(caps("f5"), ["F5"]);
    }
}
