//! Takes a conversation back to an earlier message.
//!
//! Esc pressed twice lists the user's messages, and Return on one of them removes it and
//! all that follows. Mansio presses the keys a user would. It reads the screen before each
//! step: it goes on only with the list that says it leaves files alone, and presses Return
//! only on the message that was asked for.

use std::time::Duration;

use crate::cli::{Cli, Problem, wait};
use crate::record::without_mode;

/// How long the list may take to appear, before Esc is pressed again.
const LISTS_IN: Duration = Duration::from_millis(1500);
/// How long the selection may take to move.
const MOVES_IN: Duration = Duration::from_millis(1200);
/// How long the list may take to close.
const CLOSES_IN: Duration = Duration::from_secs(6);

/// The message to go back to, and those after it.
#[derive(Clone, Debug)]
pub struct Target {
    pub text: String,
    /// Oldest first.
    pub later: Vec<String>,
}

/// The list of messages, as it stands on the screen.
#[derive(Clone, Debug, PartialEq)]
struct List {
    /// The message that is selected; `None` for the end of the conversation.
    selected: Option<String>,
    rows: Vec<String>,
}

/// Reads the list off the screen. Another form of it, which would also change files, does
/// not count.
fn list(screen: &[String]) -> Option<List> {
    let start = screen.iter().rposition(|row| {
        row.trim_start().starts_with("Rewind Conversation") && row.contains("chat only")
    })?;
    let rows: Vec<String> = screen[start + 1..]
        .iter()
        .take_while(|row| !row.starts_with("Keyboard:"))
        .cloned()
        .collect();
    let selected = rows.iter().find_map(|row| row.strip_prefix("> "))?.trim();
    Some(List {
        selected: (selected != "(current)").then(|| selected.to_owned()),
        rows,
    })
}

fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the list's `entry`, which may be cut short, stands for the message `text`.
fn stands_for(entry: &str, text: &str) -> bool {
    let entry = plain(without_mode(entry));
    let start = entry
        .strip_suffix('…')
        .or_else(|| entry.strip_suffix("..."))
        .unwrap_or(&entry)
        .trim_end();
    let text = plain(without_mode(text));
    !start.is_empty() && (text.starts_with(start) || text == entry)
}

/// Whether the selection has reached the target, `steps` up from the end. Of messages that
/// look the same in the list, it is the one with as many after it as there should be.
fn is_target(target: &Target, passed: &[String], entry: &str, steps: usize) -> bool {
    if plain(&target.text).is_empty() {
        // Only images: there is no text to compare.
        return steps == target.later.len() + 1;
    }
    stands_for(entry, &target.text)
        && passed.iter().filter(|other| *other == entry).count()
            == target
                .later
                .iter()
                .filter(|text| stands_for(entry, text))
                .count()
}

/// Selects the message and presses Return; returns how many messages that removes.
pub fn choose(cli: &dyn Cli, target: &Target) -> Result<usize, Problem> {
    let mut now = None;
    for _ in 0..4 {
        cli.press(b"\x1b");
        // Two at once would be read as another key.
        std::thread::sleep(Duration::from_millis(120));
        cli.press(b"\x1b");
        now = wait(cli, LISTS_IN, list);
        if now.is_some() {
            break;
        }
    }
    let mut now = now.ok_or(Problem::NoList)?;
    let mut passed = Vec::new();
    // A few more than there should be, for messages the chat does not show.
    for steps in 1..=target.later.len() + 20 {
        cli.press(b"\x1b[A");
        let Some(next) = wait(cli, MOVES_IN, |screen| {
            list(screen).filter(|list| *list != now)
        }) else {
            break;
        };
        now = next;
        let Some(entry) = now.selected.clone() else {
            break;
        };
        if is_target(target, &passed, &entry, steps) {
            cli.press(b"\r");
            return wait(cli, CLOSES_IN, |screen| {
                list(screen).is_none().then_some(steps)
            })
            .ok_or(Problem::NotRemoved);
        }
        passed.push(entry);
    }
    cli.press(b"\x1b");
    Err(Problem::NotFound)
}

#[cfg(test)]
mod tests {
    use super::{Target, is_target, list, stands_for};

    fn screen(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn reads_the_list() {
        let shown = screen(
            "> 甲\n\n  甲\n────\n>\n────\nRewind Conversation (chat only)\nWorkspace and artifact files are left untouched.\n\n  甲\n    (1m ago)\n\n> 乙 二\n    (1m ago)\n\n  (current)\n\nKeyboard: ↑/↓ Navigate",
        );
        assert_eq!(list(&shown).unwrap().selected.as_deref(), Some("乙 二"));
        let end = screen("Rewind Conversation (chat only)\n  甲\n> (current)\nKeyboard: x");
        assert_eq!(list(&end).unwrap().selected, None);
        // This one would put files back as well.
        assert!(list(&screen("Rewind Conversation\n> 甲\nKeyboard: x")).is_none());
        assert!(list(&screen("> 甲\n────\n>")).is_none());
    }

    #[test]
    fn compares_shortened_entries() {
        assert!(stands_for("fix the first…", "fix the\nfirst line"));
        assert!(stands_for("wait...", "wait..."));
        assert!(!stands_for("fix the last…", "fix the first line"));
        assert!(!stands_for("…", "anything"));
        // Sent in plan mode, and by the user with the command.
        assert!(stands_for("/plan fix the…", "fix the first line"));
        assert!(stands_for("/plan fix the…", "/plan fix the first line"));
        assert!(stands_for("/plan", "/plan"));
    }

    #[test]
    fn tells_equal_messages_apart() {
        let target = Target {
            text: "go on".into(),
            later: vec!["test it".into(), "go on".into(), "thanks".into()],
        };
        let passed = |entries: &[&str]| entries.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>();
        assert!(!is_target(&target, &passed(&["thanks"]), "go on", 2));
        assert!(is_target(
            &target,
            &passed(&["thanks", "go on", "test it"]),
            "go on",
            4
        ));
        let image = Target {
            text: String::new(),
            later: vec!["thanks".into()],
        };
        assert!(!is_target(&image, &[], "thanks", 1));
        assert!(is_target(
            &image,
            &passed(&["thanks"]),
            "(empty message)",
            2
        ));
    }
}
