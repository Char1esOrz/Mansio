//! Shared agent processes and a local copy of each chat, so a chat opens at once.
//!
//! Chats in the same directory share the process that serves them ([`hub`]). Until the agent
//! has sent the real history, which can take seconds, Mansio shows its last copy of the
//! conversation ([`load`]).
//!
//! The copy holds the conversation's updates as the agent sent them, in
//! `~/Library/Application Support/Mansio/chats/<session>.jsonl`, readable by the user
//! alone. Copies unused for [`KEEP_DAYS`] are removed.

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, SystemTime};

use mansio_acp::{Hub, Launch};
use serde_json::Value;

/// Days a copy is kept after it was last written.
const KEEP_DAYS: u64 = 30;
/// Larger conversations are not copied.
const MAX_BYTES: usize = 32 * 1024 * 1024;

static HUBS: LazyLock<Mutex<HashMap<String, Weak<Hub>>>> = LazyLock::new(Default::default);

/// The running agent for `launch`, started if there is none. Chats share it only when
/// they run in the same directory with the same settings.
pub fn hub(launch: &Launch) -> std::io::Result<Arc<Hub>> {
    let key = format!(
        "{}\0{:?}\0{}\0{:?}",
        launch.program,
        launch.args,
        launch.working_directory.display(),
        launch.env
    );
    let mut hubs = HUBS.lock().unwrap();
    hubs.retain(|_, hub| hub.strong_count() > 0);
    if let Some(hub) = hubs.get(&key).and_then(Weak::upgrade)
        && !hub.is_closed()
    {
        return Ok(hub);
    }
    let hub = Hub::spawn(launch)?;
    hubs.insert(key, Arc::downgrade(&hub));
    Ok(hub)
}

fn dir() -> PathBuf {
    crate::settings::data_dir().join("chats")
}

/// Session IDs name files; anything else is refused.
fn path(session_id: &str) -> Option<PathBuf> {
    let valid = !session_id.is_empty()
        && session_id.len() <= 128
        && session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| dir().join(format!("{session_id}.jsonl")))
}

/// The file holding the last copy of a session's updates, if there is one.
pub fn file(session_id: &str) -> Option<PathBuf> {
    path(session_id).filter(|path| path.exists())
}

/// The last copy of a session's updates.
pub fn load(session_id: &str) -> Option<Vec<Value>> {
    let text = fs::read_to_string(path(session_id)?).ok()?;
    let updates: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    (!updates.is_empty()).then_some(updates)
}

/// Replaces the copy of a session, on a background thread.
pub fn save(session_id: &str, updates: Vec<Value>) {
    let Some(path) = path(session_id) else {
        return;
    };
    std::thread::spawn(move || {
        let mut text = String::new();
        for update in &updates {
            text.push_str(&update.to_string());
            text.push('\n');
            if text.len() > MAX_BYTES {
                let _ = fs::remove_file(&path);
                return;
            }
        }
        if let Err(error) = write_private(&path, text.as_bytes()) {
            log::warn!("could not save the chat copy: {error}");
        }
    });
}

fn write_private(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    let dir = path.parent().expect("a file in the chats folder");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let partial = path.with_extension("jsonl.partial");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(partial, path)
}

/// Removes the copy of a session.
pub fn remove(session_id: &str) -> std::io::Result<()> {
    let Some(path) = path(session_id) else {
        return Ok(());
    };
    for file in [path.with_extension("jsonl.partial"), path] {
        match fs::remove_file(file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Removes copies not written for [`KEEP_DAYS`].
pub fn prune() {
    std::thread::spawn(|| {
        let Ok(entries) = fs::read_dir(dir()) else {
            return;
        };
        let limit = Duration::from_secs(KEEP_DAYS * 24 * 60 * 60);
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                .is_some_and(|age| age > limit);
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::path;

    #[test]
    fn names_files_only_by_plain_ids() {
        assert!(path("3e8750ba-5e1a-46da-888f-a82b2e3cfe6e").is_some());
        assert!(path("../settings").is_none());
        assert!(path("a/b").is_none());
        assert!(path("").is_none());
    }
}
