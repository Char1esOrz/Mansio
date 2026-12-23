//! Types into agy's interface the way a user would, and checks each step on the screen.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mansio_term::Handle;

use crate::screen;

/// How often the screen is read.
const LOOK_EVERY: Duration = Duration::from_millis(25);
/// How long the composer may take to show what was typed.
const SHOWS_IN: Duration = Duration::from_millis(1500);
/// How often a message is typed again if the composer shows something else. Right after its
/// start agy drops what is typed.
const ATTEMPTS: usize = 6;

/// The terminal agy runs in.
pub trait Cli: Send + Sync {
    /// The text on the screen, row by row.
    fn screen(&self) -> Vec<String>;
    fn press(&self, keys: &[u8]);
    /// Types text as one piece. `false` if agy does not take it so.
    fn paste(&self, text: &str) -> bool;
    fn has_exited(&self) -> bool;
}

impl Cli for Handle {
    fn screen(&self) -> Vec<String> {
        Handle::screen(self)
    }

    fn press(&self, keys: &[u8]) {
        self.write(keys.to_vec());
    }

    fn paste(&self, text: &str) -> bool {
        Handle::paste(self, text)
    }

    fn has_exited(&self) -> bool {
        Handle::has_exited(self)
    }
}

/// Why something could not be done in agy's interface. The chat view explains it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// agy asks something, which has to be answered first.
    Asks,
    /// The composer is not there, or does not show what was typed.
    NotTyped,
    /// agy did not take the message.
    NotTaken,
    /// The command opened a page that only the interface can show.
    Page,
    /// The mode or the model stayed as it was.
    NotChanged,
    /// The list of messages did not appear.
    NoList,
    /// The list does not have the message.
    NotFound,
    /// The message was chosen, but the conversation still has it.
    NotRemoved,
    /// agy works.
    Busy,
    /// agy asks if the user trusts the folder.
    NotTrusted,
    /// A background task has left no output.
    NoOutput,
    /// A usage limit is used up.
    Limit,
    /// agy does not say which conversation it has open.
    Unknown,
}

impl Problem {
    pub const ALL: [Self; 13] = [
        Self::Asks,
        Self::NotTyped,
        Self::NotTaken,
        Self::Page,
        Self::NotChanged,
        Self::NoList,
        Self::NotFound,
        Self::NotRemoved,
        Self::Busy,
        Self::NotTrusted,
        Self::NoOutput,
        Self::Limit,
        Self::Unknown,
    ];

    /// The error message that stands for it between the bridge and the chat view.
    pub fn code(self) -> &'static str {
        match self {
            Self::Asks => "agy-asks",
            Self::NotTyped => "agy-not-typed",
            Self::NotTaken => "agy-not-taken",
            Self::Page => "agy-page",
            Self::NotChanged => "agy-not-changed",
            Self::NoList => "agy-no-list",
            Self::NotFound => "agy-not-found",
            Self::NotRemoved => "agy-not-removed",
            Self::Busy => "agy-busy",
            Self::NotTrusted => "agy-not-trusted",
            Self::NoOutput => "agy-no-output",
            Self::Limit => "agy-limit",
            Self::Unknown => "agy-unknown",
        }
    }
}

/// Reads the screen until `look` finds what it is after.
pub fn wait<T>(cli: &dyn Cli, limit: Duration, look: impl Fn(&[String]) -> Option<T>) -> Option<T> {
    let until = Instant::now() + limit;
    loop {
        if let Some(found) = look(&cli.screen()) {
            return Some(found);
        }
        if Instant::now() >= until || cli.has_exited() {
            return None;
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

pub fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether the composer shows `text`: as it is, or as the note that stands for a long one.
/// Only letters and digits are compared, as the composer wraps lines.
fn shows(composer: &str, text: &str) -> bool {
    if let Some(note) = composer
        .strip_prefix("[Pasted text #")
        .and_then(|note| note.strip_suffix(']'))
        .and_then(|note| note.split_once(' '))
        .map(|(_, note)| note)
    {
        let lines = text.lines().count();
        return if let Some(count) = note
            .strip_prefix('+')
            .and_then(|note| note.strip_suffix(" lines"))
        {
            count
                .parse::<usize>()
                .is_ok_and(|count| count.abs_diff(lines) <= 1)
        } else if let Some(count) = note.strip_suffix(" chars") {
            count
                .parse::<usize>()
                .is_ok_and(|count| [text.chars().count(), text.len()].contains(&count))
        } else {
            false
        };
    }
    let (shown, wanted) = (letters(composer), letters(text));
    if wanted.is_empty() {
        composer.split_whitespace().eq(text.split_whitespace())
    } else {
        shown == wanted
    }
}

/// The composer's text, if keys go there.
fn open_composer(rows: &[String]) -> Option<String> {
    if screen::dialog(rows).is_some() || screen::asks_for_trust(rows) {
        return None;
    }
    screen::composer(rows)
}

/// Closes the list of what can be done about a used up limit, which takes all keys.
pub fn close_offers(cli: &dyn Cli) -> Result<(), Problem> {
    if screen::shows_limit_offers(&cli.screen()) {
        cli.press(b"\x1b");
        let gone = |rows: &[String]| (!screen::shows_limit_offers(rows)).then_some(());
        wait(cli, SHOWS_IN, gone).ok_or(Problem::Asks)?;
    }
    Ok(())
}

/// Empties the composer, such as of a message that going back has put there. Each press
/// removes a line. Returns what it shows with nothing in it, which can be a hint.
pub fn clear(cli: &dyn Cli) -> Result<String, Problem> {
    close_offers(cli)?;
    let mut unchanged = 0;
    for _ in 0..200 {
        match open_composer(&cli.screen()) {
            Some(text) if text.is_empty() || unchanged >= 3 => return Ok(text),
            Some(before) => {
                cli.press(b"\x15");
                let changed = wait(cli, Duration::from_millis(150), |rows| {
                    (open_composer(rows).as_ref() != Some(&before)).then_some(())
                });
                unchanged = match changed {
                    Some(()) => 0,
                    None => unchanged + 1,
                };
            }
            None => break,
        }
    }
    Err(Problem::NotTyped)
}

/// Takes out what the user has written in the composer.
pub fn take(cli: &dyn Cli) -> Option<String> {
    let rows = cli.screen();
    open_composer(&rows)?;
    let text = screen::draft(&rows).filter(|text| !text.is_empty())?;
    let left = clear(cli).ok()?;
    // What does not go is a hint.
    (left.is_empty() || left != text).then_some(text)
}

/// How many files are attached to the message being written.
fn attached(rows: &[String]) -> usize {
    rows.iter()
        .rev()
        .find_map(|row| {
            row.trim_start()
                .strip_prefix("▸ 📎 ")?
                .split_once(" media attached")
        })
        .and_then(|(count, _)| count.parse().ok())
        .unwrap_or(0)
}

/// Attaches a picture. agy does that when it is given a path by itself.
fn attach(cli: &dyn Cli, picture: &Path) -> Result<(), Problem> {
    for _ in 0..ATTEMPTS {
        let empty = clear(cli)?;
        let before = attached(&cli.screen());
        let typed = cli.paste(&picture.to_string_lossy());
        let done = |rows: &[String]| {
            let text = open_composer(rows)?;
            (attached(rows) > before && (text.is_empty() || text == empty)).then_some(())
        };
        if typed && wait(cli, SHOWS_IN, done).is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(Problem::NotTyped)
}

/// Types `text` and sends it with `pictures`. Return is pressed only while the composer
/// shows exactly this text: with a question on the screen, the same key would say yes to it.
pub fn send(cli: &dyn Cli, text: &str, pictures: &[PathBuf]) -> Result<(), Problem> {
    for picture in pictures {
        attach(cli, picture)?;
    }
    if text.trim().is_empty() {
        let empty = clear(cli)?;
        let ready = |rows: &[String]| {
            attached(rows) > 0
                && open_composer(rows).is_some_and(|text| text.is_empty() || text == empty)
        };
        if !ready(&cli.screen()) {
            return Err(Problem::NotTyped);
        }
        cli.press(b"\r");
        return wait(cli, SHOWS_IN * 2, |rows| (!ready(rows)).then_some(()))
            .ok_or(Problem::NotTaken);
    }
    let trimmed = text.trim();
    // A mention at the end would have Return pick a file from the list it opens.
    let typed = match trimmed.split_whitespace().next_back() {
        Some(last) if last.starts_with('@') => format!("{trimmed} "),
        _ => trimmed.to_owned(),
    };
    for _ in 0..ATTEMPTS {
        clear(cli)?;
        if !cli.paste(&typed) {
            // agy turns this on a moment after its start.
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        let shown = wait(cli, SHOWS_IN, |rows| {
            shows(&open_composer(rows)?, trimmed).then_some(())
        });
        if shown.is_none() {
            continue;
        }
        // agy may still be about to clear what it was given too early.
        std::thread::sleep(Duration::from_millis(80));
        if !open_composer(&cli.screen()).is_some_and(|composer| shows(&composer, trimmed)) {
            continue;
        }
        cli.press(b"\r");
        return wait(cli, SHOWS_IN * 2, |rows| {
            (!open_composer(rows).is_some_and(|composer| shows(&composer, trimmed))).then_some(())
        })
        .ok_or(Problem::NotTaken);
    }
    Err(Problem::NotTyped)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A stand-in for agy's interface: a composer that can lose what is typed early on, and
    /// a question that Return would say yes to.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub state: Mutex<FakeState>,
    }

    #[derive(Default)]
    pub(crate) struct FakeState {
        pub composer: String,
        pub sent: Vec<String>,
        pub keys: Vec<Vec<u8>>,
        /// How many of the next pastes lose their beginning.
        pub loses: usize,
        /// A question on the screen, as rows.
        pub asks: Option<String>,
        pub frames: std::collections::VecDeque<String>,
        pub pasted: Vec<String>,
        /// Opens as soon as something is typed.
        pub asks_next: Option<String>,
        pub busy: bool,
        /// Shown while the composer is empty.
        pub hint: &'static str,
        /// The last row of the conversation.
        pub said: &'static str,
    }

    impl Cli for Fake {
        fn screen(&self) -> Vec<String> {
            let state = self.state.lock().unwrap();
            let line = "─".repeat(40);
            let mut rows = vec!["  earlier".to_owned(), state.said.to_owned(), line.clone()];
            match &state.asks {
                Some(question) => rows.extend(question.lines().map(str::to_owned)),
                None => {
                    let shown = match state.composer.as_str() {
                        "" => state.hint,
                        text => text,
                    };
                    for (number, row) in shown.split('\n').enumerate() {
                        let mark = if number == 0 { ">" } else { " " };
                        rows.push(format!("{mark} {row}").trim_end().to_owned());
                    }
                    rows.push(line);
                }
            }
            rows.push(
                if state.busy {
                    "esc to cancel"
                } else if state.composer.is_empty() {
                    "? for shortcuts"
                } else {
                    ""
                }
                .to_owned(),
            );
            rows
        }

        fn press(&self, keys: &[u8]) {
            let mut state = self.state.lock().unwrap();
            state.keys.push(keys.to_vec());
            if state.asks.is_some() {
                state.asks = state.frames.pop_front();
                return;
            }
            match keys {
                b"\x15" => {
                    let kept = state.composer.rfind('\n').unwrap_or(0);
                    state.composer.truncate(kept);
                }
                b"\r" => {
                    let text = std::mem::take(&mut state.composer);
                    state.sent.push(text);
                }
                _ => {}
            }
        }

        fn paste(&self, text: &str) -> bool {
            let mut state = self.state.lock().unwrap();
            if let Some(question) = state.asks_next.take() {
                state.asks = Some(question);
            }
            if state.asks.is_some() {
                state.pasted.push(text.into());
                if state.loses == 0
                    && let Some(editor) = state.asks.as_mut()
                {
                    *editor = editor.replace("Your answer:", &format!("Your answer:\n  {text}"));
                }
                return true;
            }
            let text = if state.loses > 0 {
                state.loses -= 1;
                text.split_once(' ').map_or("", |(_, rest)| rest)
            } else {
                text
            };
            state.composer.push_str(text);
            true
        }

        fn has_exited(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_message_is_sent_whole() {
        let cli = Fake::default();
        {
            let mut state = cli.state.lock().unwrap();
            state.composer = "left by\ngoing back".into();
            state.loses = 1;
        }
        send(&cli, "do this\nand that\n", &[]).unwrap();
        assert_eq!(cli.state.lock().unwrap().sent, ["do this\nand that"]);
        send(&cli, "look at @a.rs", &[]).unwrap();
        assert_eq!(cli.state.lock().unwrap().sent[1], "look at @a.rs ");
    }

    #[test]
    fn takes_only_what_the_user_wrote() {
        let cli = Fake::default();
        assert_eq!(take(&cli), None);
        cli.state.lock().unwrap().composer = "half a\nmessage".into();
        assert_eq!(take(&cli).as_deref(), Some("half a\nmessage"));
        assert_eq!(cli.state.lock().unwrap().composer, "");
        cli.state.lock().unwrap().hint = "What shall we build?";
        assert_eq!(take(&cli), None);
    }

    const QUESTION: &str =
        "Run this command?\n> 1. Yes, run command\n  2. No, cancel\n  ↑/↓ Navigate · tab Amend";

    #[test]
    fn a_hint_in_the_composer_is_not_text() {
        let cli = Fake::default();
        cli.state.lock().unwrap().hint = "What shall we build?";
        send(&cli, "hello", &[]).unwrap();
        assert_eq!(cli.state.lock().unwrap().sent, ["hello"]);
    }

    #[test]
    fn nothing_is_sent_into_a_question() {
        let cli = Fake::default();
        cli.state.lock().unwrap().asks = Some(QUESTION.into());
        assert_eq!(send(&cli, "hello", &[]), Err(Problem::NotTyped));
        // One that opens while the message is typed.
        let cli = Fake::default();
        cli.state.lock().unwrap().asks_next = Some(QUESTION.into());
        assert_eq!(send(&cli, "hello", &[]), Err(Problem::NotTyped));
        let state = cli.state.lock().unwrap();
        assert!(state.keys.is_empty(), "no key may answer it");
        assert!(state.sent.is_empty());
    }

    #[test]
    fn knows_the_note_for_a_long_text() {
        let long = "row\n".repeat(41);
        assert!(shows("[Pasted text #1 +41 lines]", &long));
        assert!(!shows("[Pasted text #1 +12 lines]", &long));
        assert!(shows("[Pasted text #12 5 chars]", "abcde"));
        assert!(!shows("[Pasted text #12 4 chars]", "abcde"));
        assert!(shows("one two\nthree", "one two three"));
        assert!(!shows("two three", "one two three"));
        assert!(shows("??", "??") && !shows("", "??"));
    }
}
