//! Links in a terminal: those a program marks (OSC 8) and addresses in plain text.

use std::ops::Range;

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;

/// Rows looked at on each side of the pointer for an address that wraps.
const MAX_ROWS: usize = 20;

/// A link on the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub uri: String,
    /// The cells it covers, in rows of the screen.
    pub cells: Vec<(usize, Range<usize>)>,
}

/// Whether Mansio opens this address. A program chooses it, so anything that could start
/// another program or open a file is left out.
fn allowed(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    ["http", "https", "mailto"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
        && !rest.is_empty()
        && !uri.chars().any(char::is_control)
}

/// The web address in `text` that covers position `at`.
fn address_at(text: &[char], at: usize) -> Option<Range<usize>> {
    let starts_with = |start: usize, prefix: &str| {
        prefix
            .chars()
            .enumerate()
            .all(|(offset, ch)| text.get(start + offset) == Some(&ch))
    };
    (0..=at.min(text.len().checked_sub(1)?))
        .rev()
        .find_map(|start| {
            let scheme = ["https://", "http://"]
                .into_iter()
                .find(|scheme| starts_with(start, scheme))?;
            let mut end = start
                + text[start..]
                    .iter()
                    .take_while(|ch| ch.is_ascii_graphic() && !"<>\"`{}|\\^".contains(**ch))
                    .count();
            // Punctuation after an address belongs to the sentence, as does a bracket that
            // was opened before it.
            while let Some(last) = text[start..end].last() {
                let count =
                    |wanted: char| text[start..end].iter().filter(|ch| **ch == wanted).count();
                let drop = match last {
                    '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
                    ')' => count(')') > count('('),
                    ']' => count(']') > count('['),
                    _ => false,
                };
                if !drop {
                    break;
                }
                end -= 1;
            }
            (end > start + scheme.len()).then_some(start..end)
        })
        .filter(|range| range.contains(&at))
}

/// The link at a cell of the screen.
pub(crate) fn link_at<T>(term: &Term<T>, column: usize, row: usize) -> Option<Link> {
    let offset = term.grid().display_offset() as i32;
    let (columns, rows) = (term.columns(), term.screen_lines());
    if column >= columns || row >= rows {
        return None;
    }
    let line = Line(row as i32 - offset);
    let to_row = |line: Line| {
        usize::try_from(line.0 + offset)
            .ok()
            .filter(|row| *row < rows)
    };

    if let Some(target) = term.grid()[Point::new(line, Column(column))].hyperlink() {
        if !allowed(target.uri()) {
            return None;
        }
        let mut cells: Vec<(usize, Range<usize>)> = Vec::new();
        for row in 0..rows {
            let line = &term.grid()[Line(row as i32 - offset)];
            for column in 0..columns {
                if line[Column(column)].hyperlink().as_ref() == Some(&target) {
                    extend(&mut cells, row, column);
                }
            }
        }
        return Some(Link {
            uri: target.uri().to_owned(),
            cells,
        });
    }

    // The whole line, as it was before the terminal wrapped it.
    let wraps = |line: Line| {
        term.grid()[line][Column(columns - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    };
    let mut first = line;
    while first > term.topmost_line() && line.0 - first.0 < MAX_ROWS as i32 && wraps(first - 1) {
        first -= 1;
    }
    let mut last = line;
    while last < term.bottommost_line() && last.0 - line.0 < MAX_ROWS as i32 && wraps(last) {
        last += 1;
    }
    let mut text = Vec::new();
    for line in first.0..=last.0 {
        for column in 0..columns {
            text.push(term.grid()[Line(line)][Column(column)].c);
        }
    }
    let at = (line.0 - first.0) as usize * columns + column;
    let range = address_at(&text, at)?;
    let mut cells = Vec::new();
    for position in range.clone() {
        if let Some(row) = to_row(first + position / columns) {
            extend(&mut cells, row, position % columns);
        }
    }
    Some(Link {
        uri: text[range].iter().collect(),
        cells,
    })
}

fn extend(cells: &mut Vec<(usize, Range<usize>)>, row: usize, column: usize) {
    match cells.last_mut() {
        Some((last_row, range)) if *last_row == row && range.end == column => range.end += 1,
        _ => cells.push((row, column..column + 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::{address_at, allowed};

    fn found(text: &str, at: usize) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        address_at(&chars, at).map(|range| chars[range].iter().collect())
    }

    #[test]
    fn finds_the_address_under_the_pointer() {
        let text = "See https://a.example/x?y=1, or (http://b.example/z_(1)).";
        assert_eq!(found(text, 6).as_deref(), Some("https://a.example/x?y=1"));
        assert_eq!(found(text, 40).as_deref(), Some("http://b.example/z_(1)"));
        assert_eq!(found(text, 1), None);
        assert_eq!(found(text, 29), None);
        assert_eq!(found("https://", 3), None);
        assert_eq!(found("", 0), None);
        assert_eq!(
            found("见https://a.example/x。然后", 5).as_deref(),
            Some("https://a.example/x")
        );
    }

    #[test]
    fn opens_only_web_and_mail_addresses() {
        assert!(allowed("https://a.example"));
        assert!(allowed("mailto:someone@a.example"));
        assert!(!allowed("file:///Applications/Calculator.app"));
        assert!(!allowed("x-apple.systempreferences:"));
        assert!(!allowed("https:"));
    }
}
