//! Syntax colors for code Mansio draws itself, such as the diffs in tool cards. Code
//! blocks in messages are colored by gpui-kit's text view; this uses the same syntax
//! collection and takes its colors from the same theme, so both look alike.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, HighlightStyle};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

/// Read on first use: deserializing the collection takes tens of milliseconds.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Highlight names for each line, in the theme's vocabulary.
pub type LineNames = Vec<Vec<(Range<usize>, &'static str)>>;

/// The syntax for a file, from its name.
fn syntax_for(path: &str) -> Option<&'static SyntaxReference> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map_or(name, |(_, extension)| extension);
    let syntaxes = &*SYNTAXES;
    syntaxes
        .find_syntax_by_extension(extension)
        .or_else(|| syntaxes.find_syntax_by_extension(name))
        .filter(|syntax| syntax.name != "Plain Text")
}

/// The theme name for a TextMate scope, or `None` for scopes drawn in the text color.
fn theme_name(scope: Scope) -> Option<&'static str> {
    let scope = scope.build_string();
    let starts = |prefix: &str| {
        scope
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    Some(match () {
        _ if starts("meta") || starts("source") || starts("text") || starts("invalid") => {
            return None;
        }
        _ if starts("punctuation.definition.string") => "string",
        _ if starts("punctuation.definition.comment") => "comment",
        _ if starts("punctuation") => return None,
        _ if starts("comment") => "comment",
        _ if starts("constant.character.escape") => "string.escape",
        _ if starts("string") => "string",
        _ if starts("constant.numeric") => "number",
        _ if starts("constant.language.boolean") => "boolean",
        _ if starts("constant") || starts("support.constant") => "constant",
        _ if starts("keyword.operator") => "operator",
        _ if starts("keyword") || starts("storage") => "keyword",
        _ if starts("entity.name.function") || starts("support.function") => "function",
        _ if starts("entity.name.type")
            || starts("entity.name.class")
            || starts("support.type")
            || starts("support.class") =>
        {
            "type"
        }
        _ if starts("entity.name.tag") => "tag",
        _ if starts("entity.other.attribute-name") => "attribute",
        _ if starts("variable.other.member") || starts("variable.other.property") => "property",
        _ if starts("variable.parameter") || starts("variable.language") => "variable.special",
        _ => return None,
    })
}

/// Highlight names for the lines of `text`, a file named `path`; `None` when the
/// file's language is unknown.
pub fn names(path: &str, text: &str) -> Option<LineNames> {
    let syntax = syntax_for(path)?;
    let syntaxes = &*SYNTAXES;
    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut known = HashMap::<Scope, Option<&'static str>>::new();
    let mut lines = LineNames::new();
    for line in syntect::util::LinesWithEndings::from(text) {
        let mut spans: Vec<(Range<usize>, &'static str)> = Vec::new();
        let content = line.trim_end_matches(['\n', '\r']).len();
        let mut mark = |range: Range<usize>, stack: &ScopeStack| {
            let range = range.start.min(content)..range.end.min(content);
            if range.is_empty() {
                return;
            }
            let name = stack
                .scopes
                .iter()
                .rev()
                .find_map(|scope| *known.entry(*scope).or_insert_with(|| theme_name(*scope)));
            if let Some(name) = name {
                match spans.last_mut() {
                    Some((last, last_name)) if last.end == range.start && *last_name == name => {
                        last.end = range.end
                    }
                    _ => spans.push((range, name)),
                }
            }
        };
        if let Ok(operations) = parser.parse_line(line, syntaxes) {
            let mut at = 0;
            for (index, operation) in operations {
                mark(at..index, &stack);
                let _ = stack.apply(&operation);
                at = index;
            }
            mark(at..line.len(), &stack);
        }
        lines.push(spans);
    }
    Some(lines)
}

/// Theme styles for one line's names.
pub fn styles(
    line: &[(Range<usize>, &'static str)],
    cx: &App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let theme = &cx.theme().highlight_theme;
    line.iter()
        .filter_map(|(range, name)| {
            let style = theme
                .style(name)
                .or_else(|| name.split_once('.').and_then(|(base, _)| theme.style(base)))?;
            Some((range.clone(), style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn names_rust_by_line() {
        let lines = names(
            "src/main.rs",
            "fn main() {\n    let x = \"hi\"; // note\n}\n",
        )
        .unwrap();
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0]
                .iter()
                .any(|(range, name)| *name == "keyword" && *range == (0..2))
        );
        assert!(lines[1].iter().any(|(_, name)| *name == "string"));
        assert!(lines[1].iter().any(|(_, name)| *name == "comment"));
        assert!(names("notes.unknownext", "x").is_none());
    }
}
