//! Other terminal agents: known ones found on the PATH, and the user's own from
//! `agents.json` in Mansio's data folder:
//!
//! ```json
//! [{ "name": "My agent", "command": ["my-agent", "--verbose"] }]
//! ```
//!
//! They run in a plain terminal tab. Mansio does not know their session files, so they
//! have no history, search or usage.

use std::path::PathBuf;

use serde::Deserialize;

use crate::settings;

const FILE_NAME: &str = "agents.json";

const TEMPLATE: &str = r#"[
  { "name": "Example", "command": ["echo", "Replace this with your agent's command"] }
]
"#;

/// Names and executables of agents offered when they are installed.
pub(crate) const KNOWN: &[(&str, &str)] = &[
    ("Aider", "aider"),
    ("Amp", "amp"),
    ("Auggie", "auggie"),
    ("Cline", "cline"),
    ("Copilot", "copilot"),
    ("Crush", "crush"),
    ("Cursor", "cursor-agent"),
    ("Droid", "droid"),
    ("Goose", "goose"),
    ("Kimi", "kimi"),
    ("Kiro", "kiro-cli"),
    ("OpenCode", "opencode"),
    ("Qwen Code", "qwen"),
    ("Vibe", "vibe"),
];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct Tool {
    pub name: String,
    /// The executable and its arguments.
    pub command: Vec<String>,
}

pub(crate) fn file_path() -> PathBuf {
    settings::data_dir().join(FILE_NAME)
}

/// Creates the file with an example if it does not exist yet, and returns its path.
pub(crate) fn ensure_file() -> std::io::Result<PathBuf> {
    let path = file_path();
    if !path.exists() {
        std::fs::create_dir_all(settings::data_dir())?;
        std::fs::write(&path, TEMPLATE)?;
    }
    Ok(path)
}

/// The known agents among `found` executables, then the user's own. The second value says
/// what is wrong with `agents.json`, if anything.
pub(crate) fn list(found: &[String]) -> (Vec<Tool>, Option<String>) {
    let mut tools: Vec<Tool> = KNOWN
        .iter()
        .filter(|(_, program)| found.iter().any(|name| name == program))
        .map(|(name, program)| Tool {
            name: (*name).to_owned(),
            command: vec![(*program).to_owned()],
        })
        .collect();
    let error = match std::fs::read_to_string(file_path()) {
        Ok(text) => match parse(&text) {
            Ok(own) => {
                tools.extend(own);
                None
            }
            Err(error) => Some(format!("{FILE_NAME}: {error}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!("{FILE_NAME}: {error}")),
    };
    (tools, error)
}

fn parse(text: &str) -> Result<Vec<Tool>, serde_json::Error> {
    let tools: Vec<Tool> = serde_json::from_str(text)?;
    Ok(tools
        .into_iter()
        .filter(|tool| {
            tool.command
                .first()
                .is_some_and(|program| !program.is_empty())
        })
        .collect())
}

/// Keep the original JSON so editing one entry preserves unrecognized fields.
#[derive(Default)]
pub(crate) struct Document {
    original: Option<String>,
    rows: Vec<serde_json::Value>,
    pub entries: Vec<Tool>,
}

impl Document {
    pub fn read(path: &std::path::Path) -> std::io::Result<Self> {
        let original = match std::fs::read_to_string(path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let text = original.as_deref().unwrap_or("[]");
        let rows = serde_json::from_str(text)?;
        let entries = serde_json::from_str(text)?;
        Ok(Self {
            original,
            rows,
            entries,
        })
    }

    /// False means an external editor changed the file.
    pub fn save(
        &self,
        path: &std::path::Path,
        index: Option<usize>,
        tool: Option<&Tool>,
    ) -> std::io::Result<bool> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut rows = self.rows.clone();
        match (index, tool) {
            (Some(i), Some(tool)) => {
                rows[i]["name"] = serde_json::json!(tool.name);
                rows[i]["command"] = serde_json::json!(tool.command);
            }
            (Some(i), None) => {
                rows.remove(i);
            }
            (None, Some(tool)) => rows.push(serde_json::to_value(tool)?),
            (None, None) => return Ok(true),
        }
        let contents = serde_json::to_string_pretty(&rows)? + "\n";
        if path.is_symlink() || Self::read(path)?.original != self.original {
            return Ok(false);
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = file
            .write_all(contents.as_bytes())
            .and_then(|_| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.map(|_| true)
    }
}

pub(crate) fn from_fields(name: &str, line: &str) -> Option<Tool> {
    let name = name.trim();
    let command = shlex::split(line)?;
    if name.is_empty()
        || name.contains(['\0', '\n', '\r'])
        || line.contains(['\0', '\n', '\r'])
        || command.first()?.trim().is_empty()
        || command[0].starts_with('-')
    {
        return None;
    }
    Some(Tool {
        name: name.to_owned(),
        command,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_users_agents() {
        let tools =
            super::parse(r#"[{"name":"A","command":["a","-x"]},{"name":"B","command":[]}]"#)
                .unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].command, ["a", "-x"]);
        assert!(super::parse("{").is_err());
    }
    use super::{Document, from_fields};

    #[test]
    fn quoted_arguments_and_unicode_survive_editing() {
        let t = from_fields(
            "  我的 Agent ",
            r#""/Applications/My Tool" --arg "a b" '' '$HOME' ";" "#,
        )
        .unwrap();
        assert_eq!(t.name, "我的 Agent");
        assert_eq!(
            t.command,
            ["/Applications/My Tool", "--arg", "a b", "", "$HOME", ";"]
        );
        let line = shlex::try_join(t.command.iter().map(String::as_str)).unwrap();
        assert_eq!(from_fields(&t.name, &line), Some(t));
    }
    #[test]
    fn invalid_commands_are_not_saved() {
        for line in ["", "   ", "'' --flag", "'unclosed", "a\nb", "a\0b", "-x"] {
            assert!(from_fields("Test", line).is_none());
        }
        assert!(from_fields(" ", "echo").is_none());
    }
    #[test]
    fn editing_preserves_extra_fields_and_detects_stale_documents() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("agents.json");
        let initial = Document::read(&path).unwrap();
        let tool = from_fields("A", "echo ok").unwrap();
        assert!(initial.save(&path, None, Some(&tool)).unwrap());
        assert!(!initial.save(&path, None, Some(&tool)).unwrap());
        let doc = Document::read(&path).unwrap();
        assert_eq!(doc.entries, std::slice::from_ref(&tool));
        std::fs::write(&path, r#"[{"name":"B","command":["cat"],"more":true}]"#).unwrap();
        assert!(!doc.save(&path, Some(0), None).unwrap());
        assert!(
            Document::read(&path)
                .unwrap()
                .save(&path, Some(0), Some(&tool))
                .unwrap()
        );
        let doc = Document::read(&path).unwrap();
        assert_eq!(doc.rows[0]["more"], true);
        assert!(doc.save(&path, Some(0), None).unwrap());
        assert!(Document::read(&path).unwrap().entries.is_empty());
        std::fs::write(&path, "{").unwrap();
        assert!(Document::read(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
