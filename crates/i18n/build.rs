//! Embeds every Fluent resource under `<workspace>/locales/<tag>/*.ftl` into the binary.
//!
//! The generated table is `(locale tag, file name, contents)`. Adding a language only
//! requires adding a folder: no code changes are needed.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let locales_dir = manifest_dir.join("../../locales");
    let locales_dir = locales_dir.canonicalize().unwrap_or_else(|e| {
        panic!(
            "cannot find locales directory {}: {e}",
            locales_dir.display()
        )
    });

    println!("cargo::rerun-if-changed={}", locales_dir.display());

    let mut entries: Vec<(String, String, PathBuf)> = Vec::new();
    for locale in read_sorted(&locales_dir) {
        if !locale.is_dir() {
            continue;
        }
        println!("cargo::rerun-if-changed={}", locale.display());
        let tag = file_name(&locale);
        for file in read_sorted(&locale) {
            if file.extension().is_some_and(|ext| ext == "ftl") {
                println!("cargo::rerun-if-changed={}", file.display());
                entries.push((tag.clone(), file_name(&file), file));
            }
        }
    }

    let mut out = String::from(
        "/// Embedded Fluent resources: `(locale tag, file name, contents)`.\n\
         pub(crate) static RESOURCES: &[(&str, &str, &str)] = &[\n",
    );
    for (tag, name, path) in &entries {
        writeln!(
            out,
            "    ({tag:?}, {name:?}, include_str!({:?})),",
            path.display().to_string()
        )
        .unwrap();
    }
    out.push_str("];\n");

    let dest = PathBuf::from(env::var("OUT_DIR").unwrap()).join("resources.rs");
    fs::write(dest, out).unwrap();
}

fn read_sorted(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}
