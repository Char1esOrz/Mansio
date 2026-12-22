//! `licenses`: the licenses of everything built into the app, as one text file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode};

use serde_json::Value;

use crate::root;

/// Licenses that ask for no more than keeping their text.
const ALLOWED: &[&str] = &[
    "0BSD",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSL-1.0",
    "CC0-1.0",
    "ISC",
    "MIT",
    // Asks that changes to its own files stay available; Mansio makes none.
    "MPL-2.0",
    "Unicode-3.0",
    "Unlicense",
    "Zlib",
];

/// Whether some choice the expression offers uses only allowed licenses.
fn allowed(expression: &str) -> bool {
    let expression = expression.replace('/', " OR ");
    // `(A OR B) AND C`: each part of an AND needs one allowed choice.
    expression.split(" AND ").all(|part| {
        part.trim_matches(['(', ')', ' '])
            .split(" OR ")
            .any(|license| ALLOWED.contains(&license.trim_matches(['(', ')', ' '])))
    })
}

fn metadata() -> Option<Value> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .args(["--filter-platform", "aarch64-apple-darwin"])
        .current_dir(root())
        .output()
        .ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

/// The packages linked into the app, leaving out build tools and tests.
fn linked(metadata: &Value) -> Vec<&Value> {
    let list = |value: &'static str| metadata.pointer(value).and_then(Value::as_array);
    let (Some(packages), Some(nodes)) = (list("/packages"), list("/resolve/nodes")) else {
        return Vec::new();
    };
    let by_id = |list: &'static str, items: &'_ [Value]| {
        items
            .iter()
            .filter_map(|item| Some((item[list].as_str()?.to_owned(), item.clone())))
            .collect::<HashMap<_, _>>()
    };
    let nodes = by_id("id", nodes);
    let mut open: Vec<String> = packages
        .iter()
        .filter(|package| package["name"] == "mansio")
        .filter_map(|package| package["id"].as_str().map(str::to_owned))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(id) = open.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dep in nodes
            .get(&id)
            .and_then(|node| node["deps"].as_array())
            .into_iter()
            .flatten()
        {
            let normal = dep["dep_kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind["kind"].is_null()));
            if normal && let Some(id) = dep["pkg"].as_str() {
                open.push(id.to_owned());
            }
        }
    }
    packages
        .iter()
        .filter(|package| !package["source"].is_null())
        .filter(|package| package["id"].as_str().is_some_and(|id| seen.contains(id)))
        .collect()
}

fn license_texts(directory: &Path) -> Vec<String> {
    let Ok(files) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = files.flatten().map(|file| file.path()).collect();
    paths.sort();
    paths
        .iter()
        .filter(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"]
                .iter()
                .any(|start| name.starts_with(start))
        })
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.trim().replace("\r\n", "\n"))
        .filter(|text| !text.is_empty())
        .collect()
}

/// Writes the file, or only checks the licenses when `out` is `None`.
pub fn run(out: Option<&str>) -> ExitCode {
    let Some(metadata) = metadata() else {
        eprintln!("licenses: `cargo metadata` failed");
        return ExitCode::FAILURE;
    };
    let packages = linked(&metadata);
    if packages.is_empty() {
        eprintln!("licenses: no packages found");
        return ExitCode::FAILURE;
    }
    let mut refused = false;
    let mut list = String::new();
    // Each text once, with the packages that carry it.
    let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for package in &packages {
        let field = |name: &str| package[name].as_str().unwrap_or_default();
        let name = format!("{} {}", field("name"), field("version"));
        let license = field("license");
        if !allowed(license) {
            eprintln!("licenses: {name} is under \"{license}\", which is not on the list");
            refused = true;
        }
        let _ = writeln!(list, "{name} — {license} — {}", field("repository"));
        let directory = Path::new(field("manifest_path")).parent();
        for text in directory.map(license_texts).unwrap_or_default() {
            texts.entry(text).or_default().push(name.clone());
        }
    }
    if refused {
        return ExitCode::FAILURE;
    }
    if let Some(out) = out {
        let mut file = format!(
            "Mansio includes the following software. Each is used under the license named \
             beside it; where there is a choice, under the most permissive one. The texts \
             follow the list.\n\n{list}"
        );
        for (text, names) in &texts {
            let _ = write!(
                file,
                "\n{}\n{}\n\n{text}\n",
                "=".repeat(78),
                names.join(", ")
            );
        }
        if let Err(error) = std::fs::write(out, file) {
            eprintln!("licenses: {out}: {error}");
            return ExitCode::FAILURE;
        }
    }
    println!(
        "licenses: {} packages, {} texts, all allowed",
        packages.len(),
        texts.len()
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::allowed;

    #[test]
    fn reads_license_expressions() {
        assert!(allowed("MIT/Apache-2.0"));
        assert!(allowed("Apache-2.0 OR GPL-2.0-only"));
        assert!(allowed("(MIT OR Apache-2.0) AND Unicode-3.0"));
        assert!(!allowed("GPL-3.0-or-later"));
        assert!(!allowed("(MIT OR Apache-2.0) AND GPL-3.0-only"));
        assert!(!allowed(""));
    }
}
