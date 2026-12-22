//! Repository checks, run as `cargo xtask <command>`.
//!
//! `i18n-check` reads every locale under `locales/` and every translated document, and
//! reports:
//! - errors: files that do not parse, messages a translation has that English does not,
//!   and variables a translation uses that the English message does not provide;
//! - errors: message IDs code asks for with `t!` or `tr!` that English does not have;
//! - warnings: English messages no code names, messages not translated yet (with each
//!   locale's coverage), and documents whose English source changed after the commit
//!   they were translated from.
//!
//! `licenses [file]` checks that everything built into the app is under a permissive
//! license, and writes their texts to the file.
//!
//! `i18n-check` exits with a failure only on errors. Under GitHub Actions, findings are printed as
//! annotations.

mod licenses;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use fluent_syntax::ast::{self, Entry, Expression, InlineExpression, Pattern, PatternElement};

const SOURCE_LOCALE: &str = "en-US";

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    match command.as_deref() {
        Some("i18n-check") => i18n_check(),
        Some("licenses") => licenses::run(std::env::args().nth(2).as_deref()),
        _ => {
            eprintln!("usage: cargo xtask i18n-check | licenses [file]");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the repository")
        .to_owned()
}

#[derive(Default)]
struct Report {
    errors: usize,
    warnings: usize,
    github: bool,
}

impl Report {
    fn error(&mut self, file: &Path, message: String) {
        self.errors += 1;
        self.print("error", file, &message);
    }

    fn warning(&mut self, file: &Path, message: String) {
        self.warnings += 1;
        self.print("warning", file, &message);
    }

    fn print(&self, level: &str, file: &Path, message: &str) {
        let file = file.strip_prefix(root()).unwrap_or(file).display();
        if self.github {
            println!("::{level} file={file}::{message}");
        } else {
            println!("{level}: {file}: {message}");
        }
    }
}

/// A locale's messages: ID, then the variables each uses, and the file it is in.
type Messages = BTreeMap<String, (BTreeSet<String>, PathBuf)>;

fn i18n_check() -> ExitCode {
    let mut report = Report {
        github: std::env::var_os("GITHUB_ACTIONS").is_some(),
        ..Report::default()
    };
    let locales = root().join("locales");
    let mut all: BTreeMap<String, Messages> = BTreeMap::new();
    let mut tags: Vec<_> = std::fs::read_dir(&locales)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    tags.sort();
    for tag in &tags {
        all.insert(tag.clone(), read_locale(&locales.join(tag), &mut report));
    }
    let Some(source) = all.get(SOURCE_LOCALE) else {
        report.error(&locales, format!("no {SOURCE_LOCALE} locale"));
        return ExitCode::FAILURE;
    };
    check_code(source, &mut report);
    for (tag, messages) in &all {
        if tag == SOURCE_LOCALE {
            continue;
        }
        let translated = source
            .keys()
            .filter(|id| messages.contains_key(*id))
            .count();
        println!(
            "{tag}: {translated}/{} messages translated ({:.0}%)",
            source.len(),
            100. * translated as f64 / source.len().max(1) as f64
        );
        let missing: Vec<_> = source
            .keys()
            .filter(|id| !messages.contains_key(*id))
            .collect();
        if !missing.is_empty() {
            let folder = locales.join(tag);
            report.warning(
                &folder,
                format!(
                    "{} message(s) not translated: {}",
                    missing.len(),
                    missing
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
        for (id, (variables, file)) in messages {
            let Some((source_variables, _)) = source.get(id) else {
                report.error(file, format!("`{id}` is not an {SOURCE_LOCALE} message"));
                continue;
            };
            for variable in variables.difference(source_variables) {
                report.error(
                    file,
                    format!("`{id}` uses ${variable}, which {SOURCE_LOCALE} does not provide"),
                );
            }
        }
    }
    check_documents(&mut report);
    println!(
        "i18n-check: {} locale(s), {} error(s), {} warning(s)",
        all.len(),
        report.errors,
        report.warnings
    );
    if report.errors > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn read_locale(folder: &Path, report: &mut Report) -> Messages {
    let mut messages = Messages::new();
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "ftl"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            report.error(&file, "cannot be read".into());
            continue;
        };
        let resource = match fluent_syntax::parser::parse(text.as_str()) {
            Ok(resource) => resource,
            Err((resource, errors)) => {
                for error in errors {
                    report.error(&file, format!("does not parse: {error:?}"));
                }
                resource
            }
        };
        for entry in resource.body {
            if let Entry::Message(message) = entry {
                let id = message.id.name.to_owned();
                let mut variables = BTreeSet::new();
                if let Some(value) = &message.value {
                    pattern_variables(value, &mut variables);
                }
                for attribute in &message.attributes {
                    pattern_variables(&attribute.value, &mut variables);
                }
                if messages.contains_key(&id) {
                    report.error(&file, format!("`{id}` is defined twice"));
                }
                messages.insert(id, (variables, file.clone()));
            }
        }
    }
    messages
}

fn pattern_variables(pattern: &Pattern<&str>, out: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_variables(expression, out);
        }
    }
}

fn expression_variables(expression: &Expression<&str>, out: &mut BTreeSet<String>) {
    match expression {
        Expression::Select { selector, variants } => {
            inline_variables(selector, out);
            for variant in variants {
                pattern_variables(&variant.value, out);
            }
        }
        Expression::Inline(inline) => inline_variables(inline, out),
    }
}

fn inline_variables(inline: &InlineExpression<&str>, out: &mut BTreeSet<String>) {
    match inline {
        InlineExpression::VariableReference { id } => {
            out.insert(id.name.to_owned());
        }
        InlineExpression::FunctionReference { arguments, .. } => {
            call_variables(arguments, out);
        }
        InlineExpression::TermReference {
            arguments: Some(arguments),
            ..
        } => call_variables(arguments, out),
        InlineExpression::Placeable { expression } => expression_variables(expression, out),
        _ => {}
    }
}

fn call_variables(arguments: &ast::CallArguments<&str>, out: &mut BTreeSet<String>) {
    for argument in &arguments.positional {
        inline_variables(argument, out);
    }
    for argument in &arguments.named {
        inline_variables(&argument.value, out);
    }
}

/// Message IDs in Rust sources: those `t!`/`tr!` ask for must exist; English messages
/// that no string literal names are reported, since a message may be chosen at run time
/// from a list of literals.
fn check_code(source: &Messages, report: &mut Report) {
    let mut files = Vec::new();
    walk_ext(&root().join("crates"), "rs", &mut files);
    let mut literals = BTreeSet::new();
    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for literal in string_literals(&text) {
            literals.insert(literal.to_owned());
        }
        // Only the interface asks for messages; other crates' tests use made-up IDs.
        if !file.starts_with(root().join("crates/app")) {
            continue;
        }
        for (index, _) in text.match_indices("t!(") {
            // `t!(cx, "id", …)` or `tr!(localizer, "id", …)`: the first literal.
            let name_start = text[..index]
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map_or(0, |at| at + 1);
            if !matches!(&text[name_start..index + 1], "t" | "tr") {
                continue;
            }
            let call = &text[index..text.len().min(index + 160)];
            let Some(id) = string_literals(call).next() else {
                continue;
            };
            let is_id = !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            // Calls whose first literal comes after the closing parenthesis are skipped.
            let first_close = call.find(')').unwrap_or(call.len());
            let at = call.find(&format!("\"{id}\"")).unwrap_or(usize::MAX);
            if is_id && at < first_close && !source.contains_key(id) {
                let line = text[..index].lines().count();
                report.error(
                    file,
                    format!("line {line}: `{id}` is not an {SOURCE_LOCALE} message"),
                );
            }
        }
    }
    let unused: Vec<_> = source
        .keys()
        .filter(|id| !literals.contains(*id))
        .map(String::as_str)
        .collect();
    if !unused.is_empty() {
        report.warning(
            &root().join("locales").join(SOURCE_LOCALE),
            format!(
                "{} message(s) not named in code: {}",
                unused.len(),
                unused.join(", ")
            ),
        );
    }
}

/// The contents of simple string literals (no escapes needed for message IDs).
fn string_literals(text: &str) -> impl Iterator<Item = &str> {
    text.split('"').skip(1).step_by(2)
}

fn walk_ext(folder: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !path.ends_with("target") {
                walk_ext(&path, extension, out);
            }
        } else if path.extension().is_some_and(|ext| ext == extension) {
            out.push(path);
        }
    }
}

/// Translated documents name their source: `<!-- i18n-source: <file> @ <commit> -->`.
fn check_documents(report: &mut Report) {
    let root = root();
    let mut documents: Vec<PathBuf> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".md") && name.matches('.').count() == 2)
        })
        .collect();
    if let Ok(entries) = std::fs::read_dir(root.join("docs")) {
        for folder in entries.flatten().map(|entry| entry.path()) {
            if folder.is_dir() && !folder.ends_with("en") {
                walk(&folder, &mut documents);
            }
        }
    }
    documents.sort();
    for document in documents {
        let Ok(text) = std::fs::read_to_string(&document) else {
            continue;
        };
        let Some(marker) = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("<!-- i18n-source:"))
        else {
            report.warning(&document, "has no i18n-source marker".into());
            continue;
        };
        let marker = marker.trim_end_matches("-->").trim();
        let Some((source, commit)) = marker.split_once(" @ ") else {
            report.error(&document, format!("malformed i18n-source marker: {marker}"));
            continue;
        };
        let (source, commit) = (source.trim(), commit.trim());
        if !root.join(source).is_file() {
            report.error(&document, format!("source {source} does not exist"));
            continue;
        }
        // A source and translation can be added together, before a commit ID exists.
        if let Some(expected) = commit.strip_prefix("blob:") {
            let hash = Command::new("git")
                .current_dir(&root)
                .args(["hash-object", "--", source])
                .output();
            match hash {
                Ok(result) if result.status.success() => {
                    if String::from_utf8_lossy(&result.stdout).trim() != expected {
                        report.warning(&document, format!("{source} changed since translation"));
                    }
                }
                _ => report.warning(&document, format!("could not check {source}")),
            }
            continue;
        }
        let output = Command::new("git")
            .current_dir(&root)
            .args(["log", "--oneline", &format!("{commit}..HEAD"), "--", source])
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let changes = String::from_utf8_lossy(&output.stdout).lines().count();
                if changes > 0 {
                    report.warning(
                        &document,
                        format!("{source} changed in {changes} commit(s) since {commit}"),
                    );
                }
            }
            // A shallow clone may not have the commit; that says nothing about the text.
            _ => {}
        }
    }
}

fn walk(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}
