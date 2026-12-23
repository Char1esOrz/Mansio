//! Reads agy's interface off its screen: whether it takes keys, what is in its composer,
//! and what it asks.
//!
//! Nothing here is guessed. A screen that does not look exactly as expected is not
//! understood, and then the user is shown the interface itself.

use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// A question with numbered answers.
#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    /// What it says above the answers.
    pub text: String,
    pub choices: Vec<Choice>,
    /// Several answers can be ticked, so one key does not answer it.
    pub multiple: bool,
    /// Some pages advance with Right and reserve Enter for final submission.
    pub next: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The key that picks it.
    pub key: char,
    pub label: String,
    /// None for ordinary answers and the free-form write-in row.
    pub checked: Option<bool>,
}

impl Dialog {
    /// Whether it asks something of the agent's own, rather than for permission.
    pub fn is_question(&self) -> bool {
        self.text.starts_with("Question ")
    }

    pub fn write_in(&self) -> Option<usize> {
        self.choices
            .iter()
            .position(|c| matches!(c.label.as_str(), "Write-in..." | "Write-in…"))
    }

    /// The question without the count before it.
    pub fn question(&self) -> &str {
        match self.text.split_once(": ") {
            Some((_, question)) if self.is_question() => question,
            _ => &self.text,
        }
    }
}

/// A subagent waits for permission. It is announced above the composer, which still works.
#[derive(Clone, Debug, PartialEq)]
pub struct Approval {
    /// Such as "self: Command Runner".
    pub agent: String,
    /// Such as "Bash(sleep 15)".
    pub call: String,
}

/// The width of a row that is only a line; 0 for any other.
fn rule(row: &str) -> usize {
    let width = row.chars().count();
    if width >= 10 && row.chars().all(|c| c == '─') {
        width
    } else {
        0
    }
}

/// The rows of the lines that go all the way across. Those between messages are shorter.
fn rules(rows: &[String]) -> Vec<usize> {
    let widest = rows.iter().map(|row| rule(row)).max().unwrap_or(0);
    (0..rows.len())
        .filter(|&row| widest > 0 && rule(&rows[row]) == widest)
        .collect()
}

/// The rows of the composer without the mark before the first, and how wide they can be.
fn composer_rows(rows: &[String]) -> Option<(Vec<&str>, usize)> {
    let (block, width) = rules(rows).windows(2).rev().find_map(|pair| {
        let block = &rows[pair[0] + 1..pair[1]];
        block
            .first()
            .is_some_and(|row| row == ">" || row.starts_with("> "))
            .then_some((block, rule(&rows[pair[0]])))
    })?;
    let block = block.iter().map(|row| row.get(2..).unwrap_or_default());
    Some((block.collect(), width.saturating_sub(2)))
}

/// Shown while there is nothing, as "Auto mode: … (shift+tab to cycle)".
fn is_hint(text: &str) -> bool {
    text.contains(" mode: ") && text.ends_with("(shift+tab to cycle)")
}

/// What is written in the composer; `None` when there is none, as while agy asks something.
pub fn composer(rows: &[String]) -> Option<String> {
    let (block, _) = composer_rows(rows)?;
    let lines: Vec<&str> = block.iter().map(|row| row.trim()).collect();
    let text = lines.join("\n");
    let text = text.trim();
    Some(if is_hint(text) { "" } else { text }.to_owned())
}

/// The same as the user wrote it, without the breaks agy adds to long lines.
pub fn draft(rows: &[String]) -> Option<String> {
    let (block, width) = composer_rows(rows)?;
    let mut text = String::new();
    for (number, row) in block.iter().enumerate() {
        if let Some(before) = number.checked_sub(1).map(|number| block[number]) {
            text.push_str(match goes_on(before, row, width) {
                Some(between) => between,
                None => "\n",
            });
        }
        text.push_str(row);
    }
    let text = text.trim();
    Some(if is_hint(text) { "" } else { text }.to_owned())
}

/// Whether `row` is the rest of the line `before`: its first word would not have fitted
/// there. Then what was between them.
fn goes_on(before: &str, row: &str, width: usize) -> Option<&'static str> {
    let is_wide = |c: char| c.width() == Some(2);
    let first = row.chars().next().filter(|c| !c.is_whitespace())?;
    let used = before.width();
    if is_wide(first) || before.chars().next_back().is_some_and(is_wide) {
        return (used + first.width().unwrap_or(1) > width).then_some("");
    }
    // A word longer than a row is broken where the row ends.
    if used >= width && !before.trim_start().contains(' ') {
        return Some("");
    }
    let word = row
        .find(|c: char| c.is_whitespace() || is_wide(c))
        .map_or(row, |end| &row[..end]);
    (used + 1 + word.width() > width).then_some(" ")
}

/// Whether agy shows what can be done about a used up limit. Its list begins with buying
/// more, so Return must not be pressed; Esc closes it.
pub fn shows_limit_offers(rows: &[String]) -> bool {
    let shown = |text: &str| rows.iter().any(|row| row.trim_start().starts_with(text));
    shown("Quota limit reached")
        && rows
            .iter()
            .any(|row| row.starts_with("Keyboard:") && row.contains("esc Close"))
}

/// Whether the last message ended because a usage limit is used up.
pub fn limit_reached(rows: &[String]) -> bool {
    let rules = rules(rows);
    let composer = rules
        .windows(2)
        .rfind(|pair| rows[pair[0] + 1].starts_with('>'));
    let above = composer.map_or(rows.len(), |pair| pair[0]);
    shows_limit_offers(rows)
        || rows[..above]
            .iter()
            .rev()
            .take_while(|row| !row.starts_with("> "))
            .any(|row| row.starts_with("⚠ ") && row.contains("quota") && row.contains("reached"))
}

/// The rows below the composer or a question, where agy says which keys work.
fn hints(rows: &[String]) -> &[String] {
    let from = rules(rows).last().map_or(0, |row| row + 1);
    &rows[from..]
}

/// The interactive /usage and /quota page, not the slash menu, transcript
/// or a quota warning. agy keeps the title visible when the body scrolls.
pub fn shows_usage(rows: &[String]) -> bool {
    // The footer wraps on narrow terminals. It must belong to the area below
    // the composer, not to a quota panel quoted in a conversation.
    let Some(close) = rows
        .iter()
        .rposition(|r| r.trim_end().ends_with("esc Close"))
    else {
        return false;
    };
    if rows[close + 1..]
        .iter()
        .filter(|r| !r.trim().is_empty())
        .count()
        > 2
    {
        return false;
    }
    let Some(heading) = rows[..close]
        .iter()
        .rposition(|r| r.trim() == "└ Models & Quota")
    else {
        return false;
    };
    rows[heading + 1..=close]
        .iter()
        .any(|r| r.trim_start().starts_with("↑/↓ Scroll"))
        && rules(rows).last().is_some_and(|&line| line < heading)
        && composer_rows(&rows[..heading]).is_some()
}

/// Whether agy takes a message: the composer is there and empty, and nothing runs.
pub fn is_ready(rows: &[String]) -> bool {
    hints(rows)
        .iter()
        .any(|row| row.contains("? for shortcuts"))
}

/// Whether Esc would stop a turn.
pub fn is_busy(rows: &[String]) -> bool {
    hints(rows).iter().any(|row| row.contains("esc to cancel"))
}

/// Splits "> 2. Yes" into the number and the answer.
fn choice(row: &str) -> Option<(u32, &str)> {
    let row = row.trim_start();
    let row = row.strip_prefix("> ").unwrap_or(row);
    let (number, label) = row.split_once(". ")?;
    if number.is_empty() || number.len() > 2 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((number.parse().ok()?, label.trim()))
}

/// The number of the answer that is selected.
pub fn selected(rows: &[String]) -> Option<char> {
    let row = rows
        .iter()
        .rfind(|row| row.trim_start().starts_with("> ") && choice(row).is_some())?;
    char::from_digit(choice(row)?.0, 10)
}

pub fn dialog(rows: &[String]) -> Option<Dialog> {
    if composer(rows).is_some() {
        return None;
    }
    let footer = rows.iter().rposition(|row| {
        let row = row.trim_start();
        row.starts_with("↑/↓ Navigate") || row.starts_with("↑/↓ navigate")
    })?;
    // Only the status lines come after it.
    if rows[footer + 1..]
        .iter()
        .filter(|row| !row.is_empty())
        .count()
        > 3
    {
        return None;
    }
    dialog_body(
        &rows[..footer],
        rows[footer].to_lowercase().contains("→ next"),
    )
}

fn dialog_body(rows: &[String], next: bool) -> Option<Dialog> {
    let first = rows
        .iter()
        .rposition(|row| choice(row).is_some_and(|(number, _)| number == 1))?;
    let mut choices: Vec<Choice> = Vec::new();
    let mut multiple = false;
    for row in &rows[first..] {
        match choice(row) {
            Some((number, label)) if number as usize == choices.len() + 1 => {
                let (label, checked) = match label
                    .strip_prefix('[')
                    .and_then(|rest| rest.split_once("] "))
                {
                    Some((mark, label)) if mark.chars().count() == 1 => {
                        multiple = true;
                        let checked = match mark {
                            " " => false,
                            "x" | "X" | "✓" | "✔" | "*" | "●" => true,
                            _ => return None,
                        };
                        (label, Some(checked))
                    }
                    _ => (label, None),
                };
                choices.push(Choice {
                    key: char::from_digit(number, 10)?,
                    label: label.to_owned(),
                    checked,
                });
            }
            _ if row.trim().is_empty() => {}
            // The answer goes on in the next row.
            _ => {
                let last = choices.last_mut()?;
                last.label.push(' ');
                last.label.push_str(row.trim());
            }
        }
    }
    let start = rules(rows)
        .into_iter()
        .rfind(|&row| row < first)
        .map_or(0, |row| row + 1);
    let text = rows[start..first]
        .iter()
        .map(|row| row.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim().to_owned();
    let last = text
        .strip_prefix("Question ")
        .and_then(|t| t.split_once(':'))
        .and_then(|(count, _)| count.split_once('/'))
        .is_some_and(|(current, total)| current == total);
    Some(Dialog {
        text,
        choices,
        multiple,
        next: !last && next,
    })
}

pub fn write_in_rows(rows: &[String]) -> Option<(usize, usize)> {
    let end = rows.iter().rposition(|r| {
        let hint = r.trim();
        hint.starts_with("enter Submit") && hint.ends_with("esc Back")
    })?;
    if rows[end + 1..]
        .iter()
        .filter(|r| !r.trim().is_empty())
        .count()
        > 3
    {
        return None;
    }
    let start = (0..end).rev().find(|&i| {
        rows[i].trim() == "Your answer:"
            && rows[..i]
                .iter()
                .rev()
                .find(|r| !r.trim().is_empty())
                .and_then(|r| choice(r))
                .is_some_and(|(_, label)| matches!(label, "Write-in..." | "Write-in…"))
    })?;
    Some((start, end))
}

/// The write-in editor replaces the navigation hints. Reuse the same parser
/// to verify the question and all check marks above the input before typing.
pub fn shows_write_in(rows: &[String], expected: &Dialog, text: &str) -> bool {
    let Some(index) = expected.write_in() else {
        return false;
    };
    let Some((start, end)) = write_in_rows(rows) else {
        return false;
    };
    let page = &rows[..start];
    if selected(page) != Some(expected.choices[index].key)
        || dialog_body(page, expected.next).as_ref() != Some(expected)
    {
        return false;
    }
    // The terminal trims trailing spaces and can wrap at word boundaries.
    let mut remaining = text;
    for line in &rows[start + 1..end] {
        let Some(rest) = remaining.trim_start().strip_prefix(line.trim()) else {
            return false;
        };
        remaining = rest;
    }
    remaining.is_empty()
}

pub fn approval(rows: &[String]) -> Option<Approval> {
    let boxed: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.trim_start().strip_prefix('┃'))
        .map(str::trim)
        .collect();
    if !boxed.iter().any(|row| row.contains("ctrl+k approve")) {
        return None;
    }
    let agent = boxed
        .iter()
        .find_map(|row| row.split_once(" needs approval for "))?
        .0;
    let at = boxed.iter().position(|row| row.starts_with("● "))?;
    let call = boxed[at..]
        .iter()
        .take_while(|row| !row.is_empty() && !row.contains("ctrl+k approve"))
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    Some(Approval {
        agent: agent.to_owned(),
        call: call.trim_start_matches("● ").to_owned(),
    })
}

/// In the page about one subagent: whether it offers to refuse what the subagent asks.
pub fn offers_refusal(rows: &[String]) -> bool {
    let has = |what: &str| rows.iter().any(|row| row.trim_start().starts_with(what));
    has("⚠ Approval Required") && rows.iter().any(|row| choice(row) == Some((2, "No, deny")))
}

/// Whether the page about one subagent is open.
pub fn shows_subagent(rows: &[String]) -> bool {
    rows.iter()
        .any(|row| row.contains("shift+k kill") && row.contains("esc back"))
}

/// Whether agy asks if the user trusts the folder, with "yes" selected. Its interface does
/// so once for each folder.
pub fn asks_for_trust(rows: &[String]) -> bool {
    let has = |start: &str| rows.iter().any(|row| row.trim_start().starts_with(start));
    has("Do you trust the contents of this project?") && has("> Yes, I trust this folder")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn rows(text: &str) -> Vec<String> {
        let wide = "─".repeat(40);
        let short = "─".repeat(20);
        text.lines()
            .map(|row| match row {
                "====" => wide.clone(),
                "----" => short.clone(),
                row => row.to_owned(),
            })
            .collect()
    }

    const IDLE: &str = "> earlier\n  an answer\n----\n====\n>\n====\n? for shortcuts      auto · Gemini Neon · low\nmansio";
    const QUESTION: &str = "----\n> Ask me\n? Which color?\nQuestion\n====\nQuestion 1/2: Which color?\n> 1. red\n  2. a green that is\n     rather long\n  3. Write-in...\n  ↑/↓ Navigate · → Next · enter Select · esc Skip\nesc to cancel        Gemini Neon · ⚑ 1 needs you";
    const SEVERAL: &str = "====\nQuestion 2/2: Which sizes?\n> 1. [ ] small\n  2. [x] large\n  3. Write-in...\n  ↑/↓ Navigate · space Toggle · enter Submit All\nesc to cancel";

    #[test]
    fn detects_usage_only_in_an_open_panel_even_when_hints_wrap() {
        let page = "====\n>\n====\n└ Models & Quota\nGEMINI MODELS\n  ↑/↓ Scroll · pgup/pgdown Page · ctrl+end Bottom · ctrl+home Top · esc Close\nGemini";
        assert!(shows_usage(&rows(page)));
        assert!(shows_usage(&rows(
            &page.replace(" · ctrl+home", "\n  ctrl+home")
        )));
        assert!(!shows_usage(&rows(&format!("{page}\n====\n>\n===="))));
        assert!(!shows_usage(&rows(
            &page.replace("Models & Quota", "Commands")
        )));
        assert!(!shows_usage(&rows(
            "====\n> /usage\n====\n> /usage  View model quota usage\n  ↑/↓ Navigate · enter Select"
        )));
    }

    #[test]
    fn knows_a_used_up_limit() {
        let offers = "> earlier\n  an answer\n\n----\n> hello\n\n⚠ You've reached your Google AI Pro quota limit. Resets 9:33 PM.\nUpgrade to AI Ultra:\n\n====\n>\n====\nAntigravity CLI  quota limit reached\nQuota limit reached  (Google AI Pro)\n\n> Upgrade to AI Ultra\n  Higher rate limits and faster quota refreshes\n  Not now\n  Wait until quota resets 9:33 PM\n\nKeyboard: ↑/↓ Navigate  enter Select  esc Close\n          auto · Gemini Neon · high";
        assert!(shows_limit_offers(&rows(offers)) && limit_reached(&rows(offers)));
        assert_eq!(composer(&rows(offers)).as_deref(), Some(""));
        let closed = "> hello\n\n⚠ You've reached your Google AI Pro quota limit. Resets 9:33 PM.\n\n====\n>\n====\n? for shortcuts";
        assert!(limit_reached(&rows(closed)) && !shows_limit_offers(&rows(closed)));
        let reopened = "> hello\n\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in\n2h31m8s.\n====\n>\n====\n? for shortcuts";
        assert!(limit_reached(&rows(reopened)));
        let answered = "> hello\n\n⚠ You've reached your Google AI Pro quota limit. Resets 9:33 PM.\n\n> again\n\n  Hi.\n====\n>\n====\n? for shortcuts";
        assert!(!limit_reached(&rows(answered)) && !limit_reached(&rows(IDLE)));
    }

    #[test]
    fn reads_the_composer() {
        let line = "─".repeat(40);
        let hint = "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)";
        let hinted = [&line, hint, &line].map(str::to_owned);
        assert_eq!(composer(&hinted).as_deref(), Some(""));

        assert_eq!(composer(&rows(IDLE)).as_deref(), Some(""));
        assert!(is_ready(&rows(IDLE)) && !is_busy(&rows(IDLE)));
        let written = rows("====\n> line one\n  line two\n====\n          Gemini Neon · low");
        assert_eq!(composer(&written).as_deref(), Some("line one\nline two"));
        assert!(!is_ready(&written));
        // A subagent is listed below it.
        let below = rows("====\n> hi\n====\n  ● Agent(self)  Blocked\n====\n? for shortcuts");
        assert_eq!(composer(&below).as_deref(), Some("hi"));
        // While agy asks something there is none, although a message stands between lines.
        assert_eq!(composer(&rows(QUESTION)), None);
        assert!(is_busy(&rows(QUESTION)));
    }

    #[test]
    fn reads_a_question() {
        let found = dialog(&rows(QUESTION)).unwrap();
        assert!(found.is_question() && !found.multiple);
        assert_eq!(found.question(), "Which color?");
        let labels: Vec<_> = found.choices.iter().map(|c| (c.key, &*c.label)).collect();
        assert_eq!(
            labels,
            [
                ('1', "red"),
                ('2', "a green that is rather long"),
                ('3', "Write-in...")
            ]
        );
        let several = dialog(&rows(SEVERAL)).unwrap();
        assert!(several.multiple && !several.next);
        assert_eq!(
            several
                .choices
                .iter()
                .map(|c| c.checked)
                .collect::<Vec<_>>(),
            [Some(false), Some(true), None]
        );
        assert_eq!(several.choices[1].label, "large");
    }

    #[test]
    fn an_answer_that_looks_like_a_question_is_none() {
        let quoted = rows(
            "  1. one\n  2. two\n  ↑/↓ Navigate · enter Select\n====\n>\n====\n? for shortcuts",
        );
        assert_eq!(dialog(&quoted), None);
        let above =
            rows("  1. one\n  ↑/↓ Navigate\n  and\n  much\n  more\n  text\n====\nesc to cancel");
        assert_eq!(dialog(&above), None);
    }

    #[test]
    fn a_draft_has_the_breaks_of_the_user_only() {
        // As agy 1.6.1 shows it, in a narrower terminal.
        let line = "─".repeat(24);
        let shown = |text: &str| {
            let text = text.replace("====", &line);
            draft(&rows(&text)).unwrap()
        };
        assert_eq!(
            shown("====\n> The quick brown fox\n  jumps over it\n  second line\n\n  third\n===="),
            "The quick brown fox jumps over it\nsecond line\n\nthird"
        );
        assert_eq!(
            shown("====\n> 这是一段很长的中文文字\n  用来看折行\n  第二行\n===="),
            "这是一段很长的中文文字用来看折行\n第二行"
        );
        assert_eq!(
            shown("====\n> https://example.com/ab\n  cdef/g\n===="),
            "https://example.com/abcdef/g"
        );
        assert_eq!(shown("====\n>\n===="), "");
    }

    #[test]
    fn notices_a_waiting_subagent() {
        let asked = rows(
            "  OK.\n ┃ self: Command Runner needs approval for Bash\n ┃ ─────\n ┃\n ┃ ● Bash(sleep 15;\n ┃ echo done)\n ┃\n ┃ ctrl+k approve · alt+j manage\n====\n>\n====\n? for shortcuts",
        );
        assert_eq!(
            approval(&asked),
            Some(Approval {
                agent: "self: Command Runner".into(),
                call: "Bash(sleep 15; echo done)".into()
            })
        );
        assert_eq!(approval(&rows(IDLE)), None);
        let page =
            rows("  ⚠ Approval Required\n    > Bash\n      > 1. Yes, approve\n        2. No, deny");
        assert!(offers_refusal(&page));
        assert!(!offers_refusal(&asked));
    }

    #[test]
    fn notices_the_question_of_trust() {
        let asked = rows(
            "Accessing workspace:\n\n/work\n\nDo you trust the contents of this project?\n\n> Yes, I trust this folder\n  No, exit\n\n  ↑/↓ Navigate · enter Confirm\n auto · Gemini Neon · high",
        );
        assert!(asks_for_trust(&asked) && !is_ready(&asked));
        // Return would say no here.
        let no = rows(
            "Do you trust the contents of this project?\n  Yes, I trust this folder\n> No, exit",
        );
        assert!(!asks_for_trust(&no));
    }
}
