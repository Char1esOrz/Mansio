//! Antigravity (`agy`): `~/.gemini/antigravity/conversation_summaries.db`, with titles
//! completed from the command line's own copy in `~/.gemini/antigravity-cli/`.
//!
//! The databases belong to Antigravity and are written while it runs. Mansio opens them
//! read-only, holds no transaction longer than one query and never writes to them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::util::{parse_timestamp, path_from_file_url, title_from};
use crate::{AgentKind, Prompt, RunState, SessionSummary};

fn open(home: &Path) -> rusqlite::Result<Option<Connection>> {
    open_at(&home.join(".gemini/antigravity/conversation_summaries.db"))
}

fn open_at(path: &Path) -> rusqlite::Result<Option<Connection>> {
    if !path.exists() {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    connection.busy_timeout(std::time::Duration::from_millis(500))?;
    Ok(Some(connection))
}

/// Title and time of a conversation in the command line's own summaries.
type Summary = (String, Option<i64>);

/// The command line's own summaries. Loading a session over ACP can leave its title empty in
/// the shared ones, and makes the time there later than the last message.
fn cli_summaries(home: &Path) -> HashMap<String, Summary> {
    let read = || -> rusqlite::Result<HashMap<String, Summary>> {
        let path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
        let Some(connection) = open_at(&path)? else {
            return Ok(HashMap::new());
        };
        let mut statement = connection.prepare(
            "SELECT conversation_id, title, last_modified_time FROM conversation_summaries",
        )?;
        let rows = statement.query_map([], |row| {
            let time = parse_timestamp(&row.get::<_, String>(2)?);
            Ok((row.get(0)?, (row.get(1)?, time.filter(|time| *time > 0))))
        })?;
        Ok(rows.flatten().collect())
    };
    read().unwrap_or_else(|error| {
        log::debug!("agy command line summaries: {error}");
        HashMap::new()
    })
}

pub fn scan(home: &Path) -> Result<Vec<SessionSummary>, rusqlite::Error> {
    let Some(connection) = open(home)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT conversation_id, title, preview, last_modified_time, workspace_uris, status
         FROM conversation_summaries
         WHERE nesting_depth = 0 AND killed = 0
           -- Sessions that never got a message have no time.
           AND last_modified_time NOT LIKE '0001-%'",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut sessions = Vec::new();
    let summaries = cli_summaries(home);
    for row in rows.flatten() {
        let (id, title, preview, modified, workspaces, status) = row;
        let own = summaries.get(&id);
        let updated = own
            .and_then(|(_, time)| *time)
            .or_else(|| parse_timestamp(&modified));
        let title = if !title.trim().is_empty() {
            title
        } else if let Some((title, _)) = own.filter(|(title, _)| !title.is_empty()) {
            title.clone()
        } else {
            preview
        };
        sessions.push(SessionSummary {
            agent: AgentKind::Antigravity,
            id,
            title: title_from(&title),
            cwd: first_workspace(&workspaces),
            updated: updated.unwrap_or(0),
            path: None,
            run_state: Some(if status.ends_with("RUNNING") {
                RunState::Running
            } else {
                RunState::Idle
            }),
            desktop_app: false,
        });
    }
    Ok(sessions)
}

/// The conversations [`scan`] leaves out because they never got a message.
pub fn without_messages(home: &Path) -> Result<Vec<SessionSummary>, rusqlite::Error> {
    let Some(connection) = open(home)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT conversation_id, workspace_uris FROM conversation_summaries
         WHERE nesting_depth = 0 AND killed = 0 AND step_count = 0
           AND last_modified_time LIKE '0001-%' AND status NOT LIKE '%RUNNING'",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(SessionSummary {
            agent: AgentKind::Antigravity,
            id: row.get(0)?,
            title: String::new(),
            cwd: first_workspace(&row.get::<_, String>(1)?),
            updated: 0,
            path: None,
            run_state: Some(RunState::Idle),
            desktop_app: false,
        })
    })?;
    Ok(rows.flatten().collect())
}

fn first_workspace(uris: &str) -> Option<PathBuf> {
    let uris: Value = serde_json::from_str(uris).ok()?;
    uris.as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(path_from_file_url)
}

/// The kind of step that is a message from the user.
const USER_STEP: i64 = 14;

/// The user's messages in the command line's own record of a conversation, a database with
/// one row per step. Of each step only the message's text and time are read.
pub fn recorded_prompts(home: &Path, id: &str) -> Result<Vec<Prompt>, rusqlite::Error> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Ok(Vec::new());
    }
    let path = home.join(format!(".gemini/antigravity-cli/conversations/{id}.db"));
    let read = |connection: Connection| -> rusqlite::Result<Vec<Prompt>> {
        let mut statement = connection.prepare(
            "SELECT metadata, step_payload FROM steps WHERE step_type = ?1 ORDER BY idx",
        )?;
        let rows = statement.query_map([USER_STEP], |row| {
            Ok((
                row.get::<_, Option<Vec<u8>>>(0)?.unwrap_or_default(),
                row.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
            ))
        })?;
        Ok(rows
            .flatten()
            .map(|(metadata, payload)| Prompt {
                text: step_text(&payload),
                timestamp: step_time(&metadata),
            })
            .collect())
    };
    let Some(connection) = open_at(&path)? else {
        return Ok(Vec::new());
    };
    read(connection).or_else(|_| {
        // Closed for good, the database has no write-ahead log, and SQLite cannot open it
        // read-only unless it is told that nobody is writing.
        let connection = Connection::open_with_flags(
            format!("file:{}?immutable=1", uri_path(&path)),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )?;
        read(connection)
    })
}

/// A path as it stands in a `file:` URI.
fn uri_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23")
}

/// The fields of a Protocol Buffers message: the number of each and its value.
fn fields(mut bytes: &[u8]) -> Vec<(u64, Field<'_>)> {
    let mut found = Vec::new();
    while !bytes.is_empty() {
        let Some(key) = varint(&mut bytes) else {
            break;
        };
        let value = match key & 7 {
            0 => varint(&mut bytes).map(Field::Number),
            1 => bytes.split_off(..8).map(|_| Field::Other),
            2 => varint(&mut bytes)
                .and_then(|length| bytes.split_off(..usize::try_from(length).ok()?))
                .map(Field::Bytes),
            5 => bytes.split_off(..4).map(|_| Field::Other),
            _ => None,
        };
        let Some(value) = value else {
            break;
        };
        found.push((key >> 3, value));
    }
    found
}

#[derive(Clone, Copy)]
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Other,
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.split_off_first()?;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn part(message: &[u8], number: u64) -> Option<&[u8]> {
    fields(message)
        .into_iter()
        .find_map(|(field, value)| match value {
            Field::Bytes(bytes) if field == number => Some(bytes),
            _ => None,
        })
}

/// When a step was made: `created_at`, a `google.protobuf.Timestamp`.
fn step_time(metadata: &[u8]) -> Option<i64> {
    fields(part(metadata, 1)?)
        .into_iter()
        .find_map(|(field, value)| match value {
            Field::Number(seconds) if field == 1 => i64::try_from(seconds).ok(),
            _ => None,
        })
}

/// The text of a user's message: whole, or in the pieces it was typed in.
fn step_text(payload: &[u8]) -> String {
    let Some(input) = part(payload, 19) else {
        return String::new();
    };
    if let Some(text) = part(input, 2) {
        return String::from_utf8_lossy(text).into_owned();
    }
    fields(input)
        .into_iter()
        .filter_map(|(field, value)| match value {
            Field::Bytes(piece) if field == 3 => part(piece, 1),
            _ => None,
        })
        .map(String::from_utf8_lossy)
        .collect()
}

/// The user's messages: from the conversation's own record, else from Antigravity's search
/// index, which stores those of each chunk of steps together with their byte offsets.
pub fn prompts(home: &Path, id: &str) -> Result<Vec<Prompt>, rusqlite::Error> {
    match recorded_prompts(home, id) {
        Ok(prompts) if !prompts.is_empty() => return Ok(prompts),
        Ok(_) => {}
        Err(error) => log::debug!("agy conversation {id}: {error}"),
    }
    let Some(connection) = open(home)? else {
        return Ok(Vec::new());
    };
    let mut statement = connection.prepare(
        "SELECT user_step_byte_offsets, user_body FROM conversations_fts
         WHERE conversation_id = ?1 ORDER BY CAST(chunk_index AS INTEGER)",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        ))
    })?;
    let mut prompts = Vec::new();
    for (offsets, body) in rows.flatten() {
        prompts.extend(split_body(&offsets, &body).into_iter().map(|text| Prompt {
            text,
            timestamp: None,
        }));
    }
    Ok(prompts)
}

/// The conversations Antigravity has indexed for search.
pub(crate) fn indexed(home: &Path) -> Result<std::collections::HashSet<String>, rusqlite::Error> {
    let Some(connection) = open(home)? else {
        return Ok(Default::default());
    };
    let mut statement = connection.prepare(
        "SELECT DISTINCT conversation_id FROM conversations_fts
         WHERE COALESCE(user_body, '') != '' OR COALESCE(agent_body, '') != ''",
    )?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.flatten().collect())
}

/// Conversations whose prompts or answers contain `query` (any case), with their text:
/// `(conversation, user text, agent text)`, one row per chunk.
pub(crate) fn search(
    home: &Path,
    query: &str,
) -> Result<Vec<(String, String, String)>, rusqlite::Error> {
    let Some(connection) = open(home)? else {
        return Ok(Vec::new());
    };
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let pattern = format!("%{escaped}%");
    let mut statement = connection.prepare(
        "SELECT conversation_id, COALESCE(user_body, ''), COALESCE(agent_body, '')
         FROM conversations_fts
         WHERE user_body LIKE ?1 ESCAPE '\\' OR agent_body LIKE ?1 ESCAPE '\\'
         ORDER BY CAST(chunk_index AS INTEGER)",
    )?;
    let rows = statement.query_map([pattern], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    Ok(rows.flatten().collect())
}

/// Splits a chunk's user text at the recorded byte offsets: `[[step, offset], ...]`.
fn split_body(offsets: &str, body: &str) -> Vec<String> {
    let starts: Vec<usize> = serde_json::from_str::<Value>(offsets)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|pair| pair.get(1)?.as_u64())
        .map(|offset| offset as usize)
        .collect();
    if starts.is_empty() {
        return body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let mut parts = Vec::new();
    for (index, &start) in starts.iter().enumerate() {
        let end = starts
            .get(index + 1)
            .copied()
            .unwrap_or(body.len())
            .min(body.len());
        if let Some(text) = body.get(start.min(end)..end) {
            let text = text.trim();
            if !text.is_empty() {
                parts.push(text.to_owned());
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A length-delimited field.
    fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
        let key = u16::from(number) << 3 | 2;
        let mut out = if key < 0x80 {
            vec![key as u8]
        } else {
            vec![key as u8 | 0x80, (key >> 7) as u8]
        };
        out.push(bytes.len() as u8);
        out.extend(bytes);
        out
    }

    #[test]
    fn reads_recorded_prompts() {
        let home = std::env::temp_dir().join(format!("mansio-agy-{}", std::process::id()));
        let folder = home.join(".gemini/antigravity-cli/conversations");
        std::fs::create_dir_all(&folder).unwrap();
        let connection = Connection::open(folder.join("one-1.db")).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE steps (idx INTEGER, step_type INTEGER, metadata BLOB, step_payload BLOB)",
            )
            .unwrap();
        // 1797901835 as a varint, in field 1 of field 1.
        let time = field(1, &[0x08, 0x8b, 0x9c, 0xa7, 0xd9, 0x06]);
        let whole = field(19, &field(2, "甲".as_bytes()));
        let pieces = field(
            19,
            &[field(3, &field(1, b"see ")), field(3, &field(1, b"@a.rs"))].concat(),
        );
        for (idx, kind, metadata, payload) in [
            (0, 14, time.clone(), whole),
            (1, 15, time, Vec::new()),
            (2, 14, vec![0xff], pieces),
        ] {
            connection
                .execute(
                    "INSERT INTO steps VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![idx, kind, metadata, payload],
                )
                .unwrap();
        }
        drop(connection);
        let found = recorded_prompts(&home, "one-1").unwrap();
        let none = recorded_prompts(&home, "../one-1").unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(
            found,
            [
                Prompt {
                    text: "甲".into(),
                    timestamp: Some(1_797_901_835)
                },
                Prompt {
                    text: "see @a.rs".into(),
                    timestamp: None
                },
            ]
        );
        assert!(none.is_empty());
    }

    #[test]
    fn splits_at_offsets() {
        let body = "first\nsecond one\nthird";
        assert_eq!(
            split_body("[[0,0],[3,6],[9,17]]", body),
            vec!["first", "second one", "third"]
        );
        assert_eq!(split_body("", "a\n\nb"), vec!["a", "b"]);
    }

    #[test]
    fn workspace_paths() {
        assert_eq!(
            first_workspace("[\"file:///Users/x/p\"]"),
            Some(PathBuf::from("/Users/x/p"))
        );
        assert_eq!(first_workspace("[]"), None);
    }
}
