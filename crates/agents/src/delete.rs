//! Deletes a conversation from an agent's own storage.
//!
//! Codex and Antigravity have a command for that, which also cleans their databases;
//! [`remove_files`] then removes what it leaves behind. Claude Code can only delete a whole
//! project, and pi nothing, so their files are removed here.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::dirs::{data_dir, pi_sessions};
use crate::{AgentKind, SessionSummary};

/// Something that could not be removed, and why.
pub type Leftover = (PathBuf, io::Error);

/// Whether `id` is a UUID. Paths are made from it, so nothing else will do.
pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The arguments with which an agent's program deletes a conversation, if it can.
pub fn command(agent: AgentKind, id: &str) -> Option<String> {
    if !is_uuid(id) {
        return None;
    }
    match agent {
        AgentKind::Codex => Some(format!("delete --force {id}")),
        AgentKind::Antigravity => Some(format!("conversations clean --yes {id}")),
        AgentKind::Claude | AgentKind::Pi | AgentKind::Shell => None,
    }
}

/// The processes in which Claude Code says it has the conversation open. A process that was
/// killed is listed too.
pub fn claude_processes(home: &Path, id: &str) -> Vec<u32> {
    entries(&data_dir(AgentKind::Claude, home).join("sessions"))
        .into_iter()
        .filter_map(|path| serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?).ok())
        .filter(|state| state.get("sessionId").and_then(Value::as_str) == Some(id))
        .filter_map(|state| u32::try_from(state.get("pid")?.as_u64()?).ok())
        .collect()
}

/// Removes the files of a conversation. Whatever could not be removed is returned; the
/// conversation itself goes last, so that it can be deleted again if something failed.
pub fn remove_files(session: &SessionSummary, home: &Path) -> Vec<Leftover> {
    let id = session.id.as_str();
    let mut failed = Vec::new();
    let paths = match session.agent {
        AgentKind::Claude if is_uuid(id) => {
            let config = data_dir(AgentKind::Claude, home);
            let owner = fs::metadata(home).map(|meta| meta.uid()).unwrap_or(0);
            let temporary = PathBuf::from(format!("/private/tmp/claude-{owner}"));
            if let Err(error) = forget_prompts(&config.join("history.jsonl"), id) {
                failed.push((config.join("history.jsonl"), error));
            }
            claude(&config, &temporary, id)
        }
        AgentKind::Codex if is_uuid(id) => {
            let root = data_dir(AgentKind::Codex, home);
            ["shell_snapshots", "generated_images", "visualizations"]
                .iter()
                .flat_map(|folder| named(&root.join(folder), id))
                .collect()
        }
        AgentKind::Antigravity if is_uuid(id) => {
            let root = data_dir(AgentKind::Antigravity, home);
            for cache in ["conversation_metadata.json", "last_conversations.json"] {
                let cache = root.join("antigravity-cli/cache").join(cache);
                if let Err(error) = forget_cached(&cache, id) {
                    failed.push((cache, error));
                }
            }
            ["antigravity-cli", "antigravity"]
                .iter()
                .flat_map(|app| {
                    let app = root.join(app);
                    ["brain", "annotations", "implicit", "conversations"]
                        .map(|folder| named(&app.join(folder), id))
                })
                .flatten()
                .collect()
        }
        AgentKind::Pi => session
            .path
            .iter()
            .filter(|path| path.starts_with(pi_sessions(home)) && names(path, id))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    for path in paths {
        if let Err(error) = remove(&path) {
            failed.push((path, error));
        }
    }
    failed
}

/// What Claude Code keeps of a conversation. Not the project's `memory` folder: it belongs
/// to all conversations of the project.
fn claude(config: &Path, temporary: &Path, id: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for folder in ["file-history", "session-env", "tasks", "todos", "debug"] {
        paths.extend(named(&config.join(folder), id));
    }
    // Background sessions have a folder with a name of its own.
    for job in entries(&config.join("jobs")) {
        let state = fs::read_to_string(job.join("state.json")).unwrap_or_default();
        let state: Value = serde_json::from_str(&state).unwrap_or_default();
        if state.get("sessionId").and_then(Value::as_str) == Some(id) {
            paths.push(job);
        }
    }
    paths.push(temporary.join(format!("cache-break-state-{id}.json")));
    for project in entries(temporary) {
        paths.extend(named(&project, id));
    }
    let mut transcripts = Vec::new();
    for project in entries(&config.join("projects")) {
        for path in named(&project, id) {
            if path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
            {
                transcripts.push(path);
            } else {
                paths.push(path);
            }
        }
    }
    paths.extend(transcripts);
    paths
}

pub(crate) fn entries(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// Whether a file's name has `id` in it as a whole word.
fn names(path: &Path, id: &str) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let is_part = |c: char| c.is_ascii_alphanumeric();
    !id.is_empty()
        && name
            .and_then(|name| name.split_once(id))
            .is_some_and(|(before, after)| {
                !before.ends_with(is_part) && !after.starts_with(is_part)
            })
}

/// The entries of `folder` named after the conversation: `<id>`, `<id>.jsonl`, `<id>-…`.
fn named(folder: &Path, id: &str) -> Vec<PathBuf> {
    entries(folder)
        .into_iter()
        .filter(|path| {
            names(path, id)
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(id))
        })
        .collect()
}

fn remove(path: &Path) -> io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Drops the conversation's prompts from the list that ↑ goes through in Claude Code's
/// terminal interface.
fn forget_prompts(history: &Path, id: &str) -> io::Result<()> {
    let text = match fs::read_to_string(history) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        text => text?,
    };
    if !text.contains(id) {
        return Ok(());
    }
    let is_of = |line: &&str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|entry| entry.get("sessionId").and_then(Value::as_str) == Some(id))
    };
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| !is_of(line))
        .collect();
    if kept.len() == text.len() {
        return Ok(());
    }
    rewrite(history, &text, &kept)
}

/// Drops the conversation's title from the lists Antigravity's command line keeps: one by
/// conversation, one with the last conversation of each folder.
fn forget_cached(cache: &Path, id: &str) -> io::Result<()> {
    let text = match fs::read_to_string(cache) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        text => text?,
    };
    if !text.contains(id) {
        return Ok(());
    }
    let mut content: Value = serde_json::from_str(&text)?;
    if let Some(conversations) = content
        .get_mut("conversations")
        .and_then(Value::as_object_mut)
    {
        conversations.remove(id);
    } else if let Some(folders) = content.as_object_mut() {
        folders.retain(|_, last| last.as_str() != Some(id));
    }
    rewrite(cache, &text, &serde_json::to_string_pretty(&content)?)
}

/// Replaces a file that held `text`, unless its owner changed it in the meantime.
fn rewrite(path: &Path, text: &str, new: &str) -> io::Result<()> {
    let permissions = fs::metadata(path)?.permissions();
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".mansio-{}", std::process::id()));
    let partial = path.with_file_name(name);
    let result = fs::write(&partial, new)
        .and_then(|()| fs::set_permissions(&partial, permissions))
        .and_then(|()| {
            if fs::read_to_string(path)? != text {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    "changed by the agent meanwhile",
                ));
            }
            fs::rename(&partial, path)
        });
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "2964a870-d03e-45db-b598-7c368f8678b5";
    const OTHER: &str = "2964a870-d03e-45db-b598-7c368f8678b6";

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mansio-delete-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(path: PathBuf) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{}").unwrap();
        path
    }

    fn session(agent: AgentKind, id: &str, path: Option<PathBuf>) -> SessionSummary {
        SessionSummary {
            agent,
            id: id.to_owned(),
            title: String::new(),
            cwd: None,
            updated: 0,
            path,
            run_state: None,
            desktop_app: false,
        }
    }

    #[test]
    fn accepts_only_uuids() {
        assert!(is_uuid(ID));
        for id in ["", "..", "2964a870", "2964a870-d03e-45db-b598-7c368f8678b/"] {
            assert!(!is_uuid(id));
            assert_eq!(command(AgentKind::Codex, id), None);
        }
        assert_eq!(command(AgentKind::Claude, ID), None);
        assert_eq!(
            command(AgentKind::Antigravity, ID).as_deref(),
            Some("conversations clean --yes 2964a870-d03e-45db-b598-7c368f8678b5")
        );
    }

    #[test]
    fn removes_all_of_a_claude_conversation_and_nothing_else() {
        let home = home("claude");
        let config = home.join(".claude");
        let temporary = home.join("tmp");
        let of = |id: &str| {
            [
                config.join(format!("projects/-a/{id}/subagents/agent-1.jsonl")),
                config.join(format!("projects/-a/{id}.desktop-released.json")),
                config.join(format!("projects/-a/{id}.jsonl")),
                config.join(format!("file-history/{id}/x@v1")),
                config.join(format!("session-env/{id}/x")),
                config.join(format!("todos/{id}-agent-{id}.json")),
                config.join(format!("debug/{id}.txt")),
                temporary.join(format!("-a/{id}/tasks/b1.output")),
                temporary.join(format!("cache-break-state-{id}.json")),
            ]
            .map(file)
        };
        let (mine, others) = (of(ID), of(OTHER));
        let memory = file(config.join("projects/-a/memory/MEMORY.md"));
        for (job, id) in [("aa", ID), ("bb", OTHER)] {
            let state = file(config.join(format!("jobs/{job}/state.json")));
            fs::write(state, format!(r#"{{"sessionId":"{id}"}}"#)).unwrap();
        }

        let paths = claude(&config, &temporary, ID);
        assert_eq!(paths.last(), Some(&mine[2]), "the transcript goes last");
        for path in &paths {
            remove(path).unwrap();
        }
        for path in &mine {
            assert!(!path.exists(), "{path:?}");
        }
        for path in others.iter().chain([&memory]) {
            assert!(path.exists(), "{path:?}");
        }
        assert!(!config.join("jobs/aa").exists());
        assert!(config.join("jobs/bb").exists());
        assert!(!config.join(format!("projects/-a/{ID}")).exists());
        // Again: there is nothing left, and that is fine.
        assert!(remove_files(&session(AgentKind::Claude, ID, None), &home).is_empty());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn forgets_only_the_prompts_of_the_conversation() {
        let home = home("history");
        let history = home.join("history.jsonl");
        let line = |id: &str, text: &str| format!(r#"{{"display":"{text}","sessionId":"{id}"}}"#);
        let mentions = line(OTHER, &format!("look at {ID}"));
        let lines = [line(ID, "one"), mentions.clone(), line(ID, "two")];
        fs::write(&history, lines.join("\n") + "\n").unwrap();
        forget_prompts(&history, ID).unwrap();
        assert_eq!(fs::read_to_string(&history).unwrap(), mentions + "\n");
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        forget_prompts(&home.join("none.jsonl"), ID).unwrap();
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn removes_what_antigravity_leaves() {
        let home = home("agy");
        let root = home.join(".gemini/antigravity-cli/brain");
        let left = file(
            root.join(ID)
                .join(".system_generated/logs/transcript.jsonl"),
        );
        let other = file(root.join(OTHER).join("task.md"));
        let cache = home.join(".gemini/antigravity-cli/cache");
        let (titles, last) = (
            file(cache.join("conversation_metadata.json")),
            file(cache.join("last_conversations.json")),
        );
        let entry = |id: &str| format!(r#""{id}":{{"summary":{{"ID":"{id}","Title":"t"}}}}"#);
        let both = [entry(ID), entry(OTHER)].join(",");
        fs::write(&titles, format!(r#"{{"conversations":{{{both}}}}}"#)).unwrap();
        fs::write(&last, format!(r#"{{"/a":"{ID}","/b":"{OTHER}"}}"#)).unwrap();
        assert!(remove_files(&session(AgentKind::Antigravity, ID, None), &home).is_empty());
        assert!(!left.exists() && !root.join(ID).exists());
        assert!(other.exists());
        for list in [&titles, &last] {
            let text = fs::read_to_string(list).unwrap();
            assert!(!text.contains(ID) && text.contains(OTHER), "{text}");
        }
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn removes_a_pi_session_only_from_pis_folder() {
        let home = home("pi");
        let inside = file(home.join(format!(".pi/agent/sessions/--a--/2026_{ID}.jsonl")));
        let outside = file(home.join(format!("notes/2026_{ID}.jsonl")));
        let wrong = file(home.join(format!(".pi/agent/sessions/--a--/2026_{OTHER}.jsonl")));
        for path in [&inside, &outside, &wrong] {
            remove_files(&session(AgentKind::Pi, ID, Some(path.clone())), &home);
        }
        assert!(!inside.exists());
        assert!(outside.exists() && wrong.exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn knows_who_has_a_conversation_open() {
        let home = home("open");
        for (pid, id) in [(41, ID), (42, OTHER)] {
            let state = file(home.join(format!(".claude/sessions/{pid}.json")));
            fs::write(state, format!(r#"{{"pid":{pid},"sessionId":"{id}"}}"#)).unwrap();
        }
        assert_eq!(claude_processes(&home, ID), [41]);
        fs::remove_dir_all(home).unwrap();
    }
}
