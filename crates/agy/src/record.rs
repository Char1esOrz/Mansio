//! agy's record of a conversation.
//!
//! agy writes every finished step to `transcript_full.jsonl`, one JSON object a line. What
//! it is still saying is only in the conversation's database, which is opened read-only.
//! Going back to an earlier message changes the database at once, while the transcript goes
//! on with a lower number at the next step.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

/// The kind of step in the database in which the model answers.
const ANSWER_STEP: i64 = 15;

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub index: u64,
    /// Seconds since the epoch.
    pub time: Option<i64>,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    User {
        text: String,
        images: Vec<PathBuf>,
    },
    Answer {
        thinking: String,
        text: String,
        calls: Vec<Call>,
        /// Tokens the model read and wrote.
        usage: Usage,
    },
    /// What a tool call led to.
    Result {
        text: String,
        failed: bool,
        /// It goes on in the background.
        running: bool,
    },
    /// Something agy told the model.
    Notice(String),
    Error(String),
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Value,
}

impl Step {
    pub fn parse(line: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(line).ok()?;
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        let number = |key: &str| value[key].as_u64().unwrap_or(0);
        let what = match value["type"].as_str()? {
            "USER_INPUT" => What::User {
                text: request(value["content"].as_str().unwrap_or_default()).to_owned(),
                images: value["media"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|media| {
                        media["mime_type"]
                            .as_str()
                            .is_some_and(|kind| kind.starts_with("image/"))
                    })
                    .filter_map(|media| media["uri"].as_str())
                    .map(|uri| PathBuf::from(uri.strip_prefix("file://").unwrap_or(uri)))
                    .collect(),
            },
            "PLANNER_RESPONSE" => {
                let calls = value["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|call| {
                        Some(Call {
                            name: call["name"].as_str()?.to_owned(),
                            args: call["args"].clone(),
                        })
                    })
                    .collect();
                What::Answer {
                    thinking: text("thinking"),
                    text: text("content"),
                    calls,
                    usage: Usage {
                        input: number("input_tokens"),
                        cached: number("cache_read_tokens"),
                        output: number("output_tokens"),
                    },
                }
            }
            "GENERIC" => What::Result {
                text: without_times(value["content"].as_str().unwrap_or_default()).to_owned(),
                failed: matches!(value["status"].as_str(), Some("ERROR" | "CANCELED")),
                running: value["status"] == "RUNNING",
            },
            "SYSTEM_MESSAGE" => What::Notice(text("content")),
            "ERROR_MESSAGE" => What::Error(match text("error") {
                error if error.is_empty() => text("content"),
                error => error,
            }),
            _ => What::Other,
        };
        Some(Self {
            index: value["step_index"].as_u64()?,
            time: value["created_at"].as_str().and_then(seconds),
            what,
        })
    }
}

/// The user's own words, which agy puts between tags and adds to.
fn request(content: &str) -> &str {
    let Some((_, rest)) = content.split_once("<USER_REQUEST>") else {
        return content.trim();
    };
    // The last one, should the message have such a tag itself.
    rest.split_once("</USER_REQUEST>\n<ADDITIONAL_METADATA>")
        .or_else(|| rest.rsplit_once("</USER_REQUEST>"))
        .map_or(rest, |(text, _)| text)
        .trim_matches('\n')
}

/// The message as it was written: in plan mode, agy puts the command for it in front.
pub fn without_mode(text: &str) -> &str {
    text.strip_prefix("/plan ")
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(text)
}

/// A result without the times agy puts before it.
fn without_times(content: &str) -> &str {
    let mut rest = content;
    for label in ["Created At: ", "Completed At: "] {
        if rest.starts_with(label) {
            rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
        }
    }
    rest.trim_end()
}

/// Seconds since the epoch of "2026-12-22T02:23:14Z".
fn seconds(time: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| time.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Days from civil, counting years from March.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Where agy keeps a conversation: the command line's own folder, or the one it shares with
/// the desktop app.
#[derive(Clone, Debug)]
pub struct Place {
    roots: [PathBuf; 2],
    id: String,
}

impl Place {
    /// `data` is `~/.gemini`. An ID names files, so any other text is refused.
    pub fn new(data: &Path, id: &str) -> Option<Self> {
        let valid = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        valid.then(|| Self {
            roots: ["antigravity-cli", "antigravity"].map(|root| data.join(root)),
            id: id.to_owned(),
        })
    }

    /// The place of a conversation that has no ID yet, where nothing is.
    pub fn unknown(data: &Path) -> Self {
        Self {
            roots: ["antigravity-cli", "antigravity"].map(|root| data.join(root)),
            id: String::new(),
        }
    }

    fn generated(&self, name: &str) -> impl Iterator<Item = PathBuf> {
        let within = format!("brain/{}/.system_generated/{name}", self.id);
        self.roots.iter().map(move |root| root.join(&within))
    }

    fn transcript(&self) -> Option<PathBuf> {
        self.generated("logs/transcript_full.jsonl")
            .chain(self.generated("logs/transcript.jsonl"))
            .find(|path| path.exists())
    }

    /// The output so far of a command that runs in the background.
    pub fn task_log(&self, task: &str) -> Option<PathBuf> {
        let name = task.rsplit('/').next()?;
        let valid = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid || name.is_empty() {
            return None;
        }
        self.generated(&format!("tasks/{name}.log"))
            .find(|path| path.exists())
    }

    pub fn database(&self) -> Option<PathBuf> {
        self.roots
            .iter()
            .map(|root| root.join(format!("conversations/{}.db", self.id)))
            .find(|path| path.exists())
    }
}

/// Reads a transcript as it grows.
pub struct Transcript {
    place: Place,
    read: u64,
    /// The beginning of a line that is still being written.
    rest: Vec<u8>,
}

impl Transcript {
    pub fn new(place: Place) -> Self {
        Self {
            place,
            read: 0,
            rest: Vec::new(),
        }
    }

    /// The steps that were added since the last time.
    pub fn read(&mut self) -> Vec<Step> {
        let Some(mut file) = self
            .place
            .transcript()
            .and_then(|path| File::open(path).ok())
        else {
            return Vec::new();
        };
        let length = file.metadata().map_or(0, |meta| meta.len());
        if length < self.read {
            // Written anew.
            self.read = 0;
            self.rest.clear();
        }
        if length == self.read || file.seek(SeekFrom::Start(self.read)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        self.read += bytes.len() as u64;
        self.rest.extend_from_slice(&bytes);
        let Some(end) = self.rest.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let after = self.rest.split_off(end + 1);
        let whole = std::mem::replace(&mut self.rest, after);
        String::from_utf8_lossy(&whole)
            .lines()
            .filter_map(Step::parse)
            .collect()
    }
}

/// An answer that is being written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partial {
    pub index: u64,
    pub thinking: String,
    pub text: String,
}

/// Looks into the conversation's database.
pub struct Database {
    place: Place,
    connection: Option<Connection>,
}

impl Database {
    pub fn new(place: Place) -> Self {
        Self {
            place,
            connection: None,
        }
    }

    fn query<T>(&mut self, look: impl Fn(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        if self.connection.is_none() {
            let path = self.place.database()?;
            let connection = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .ok()?;
            connection.busy_timeout(Duration::from_millis(50)).ok()?;
            self.connection = Some(connection);
        }
        match look(self.connection.as_ref()?) {
            Ok(found) => Some(found),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => {
                log::debug!("agy conversation: {error}");
                self.connection = None;
                None
            }
        }
    }

    /// How many steps the conversation has now.
    pub fn len(&mut self) -> Option<u64> {
        self.query(|db| {
            db.query_row("SELECT COALESCE(MAX(idx) + 1, 0) FROM steps", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .map(|count| count.max(0) as u64)
    }

    /// The last step, if it is an answer that the transcript, which has `known` steps, does
    /// not have yet.
    pub fn partial(&mut self, known: u64) -> Option<Partial> {
        let (index, kind, payload) = self.query(|db| {
            db.query_row(
                "SELECT idx, step_type, step_payload FROM steps WHERE idx >= ?1
                 ORDER BY idx DESC LIMIT 1",
                [i64::try_from(known).unwrap_or(i64::MAX)],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
                    ))
                },
            )
        })?;
        if kind != ANSWER_STEP {
            return None;
        }
        let answer = bytes_field(&payload, 20)?;
        let text = |number| {
            bytes_field(answer, number)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default()
        };
        Some(Partial {
            index: u64::try_from(index).ok()?,
            thinking: text(3),
            text: text(1),
        })
    }
}

/// The first field `number` of a Protocol Buffers message that holds bytes.
fn bytes_field(mut message: &[u8], number: u64) -> Option<&[u8]> {
    while !message.is_empty() {
        let key = varint(&mut message)?;
        match key & 7 {
            0 => {
                varint(&mut message)?;
            }
            1 => {
                message.split_off(..8)?;
            }
            2 => {
                let length = usize::try_from(varint(&mut message)?).ok()?;
                let value = message.split_off(..length)?;
                if key >> 3 == number {
                    return Some(value);
                }
            }
            5 => {
                message.split_off(..4)?;
            }
            _ => return None,
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mansio-agy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("antigravity-cli");
        std::fs::create_dir_all(root.join("brain/c1/.system_generated/logs")).unwrap();
        std::fs::create_dir_all(root.join("brain/c1/.system_generated/tasks")).unwrap();
        std::fs::create_dir_all(root.join("conversations")).unwrap();
        dir
    }

    #[test]
    fn reads_the_kinds_of_steps() {
        let user = Step::parse(r#"{"step_index":58,"type":"USER_INPUT","created_at":"2026-12-22T02:23:14Z","media":[{"mime_type":"image/png","uri":"/a/b.png"}],"content":"<USER_REQUEST>\nWhat color?\nOne word.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe time\n</ADDITIONAL_METADATA>"}"#).unwrap();
        assert_eq!(user.time, Some(1_797_906_194));
        assert_eq!(
            user.what,
            What::User {
                text: "What color?\nOne word.".into(),
                images: vec!["/a/b.png".into()]
            }
        );
        let failed = Step::parse(r#"{"step_index":63,"type":"GENERIC","status":"ERROR","content":"Created At: x\nCompleted At: y\nEncountered error"}"#).unwrap();
        assert_eq!(
            failed.what,
            What::Result {
                text: "Encountered error".into(),
                failed: true,
                running: false
            }
        );
        let answer = Step::parse(r#"{"step_index":2,"type":"PLANNER_RESPONSE","thinking":"Hm","input_tokens":5,"tool_calls":[{"name":"run_command","args":{"CommandLine":"ls"}}]}"#).unwrap();
        let What::Answer {
            thinking,
            text,
            calls,
            usage,
        } = answer.what
        else {
            panic!("not an answer")
        };
        assert_eq!((&*thinking, &*text, usage.input), ("Hm", "", 5));
        assert_eq!(calls[0].args["CommandLine"], "ls");
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(seconds("soon"), None);
    }

    #[test]
    fn keeps_tags_in_the_users_own_words() {
        assert_eq!(request("no tags"), "no tags");
        assert_eq!(
            request("<USER_REQUEST>\nwhat is </USER_REQUEST>?\n</USER_REQUEST>"),
            "what is </USER_REQUEST>?"
        );
    }

    #[test]
    fn follows_a_transcript_line_by_line() {
        let root = folder("transcript");
        let path =
            root.join("antigravity-cli/brain/c1/.system_generated/logs/transcript_full.jsonl");
        let mut transcript = Transcript::new(Place::new(&root, "c1").unwrap());
        assert!(transcript.read().is_empty());
        let mut file = File::create(&path).unwrap();
        write!(
            file,
            "{{\"step_index\":0,\"type\":\"CHECKPOINT\"}}\n{{\"step_index\":1,"
        )
        .unwrap();
        assert_eq!(transcript.read().len(), 1);
        assert!(transcript.read().is_empty());
        writeln!(file, "\"type\":\"CHECKPOINT\"}}").unwrap();
        assert_eq!(transcript.read()[0].index, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_an_answer_while_it_is_written() {
        let root = folder("database");
        let place = Place::new(&root, "c1").unwrap();
        let mut database = Database::new(place.clone());
        assert_eq!(database.len(), None);
        let db = Connection::open(root.join("antigravity-cli/conversations/c1.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE steps (idx integer PRIMARY KEY, step_type integer, step_payload blob)",
        )
        .unwrap();
        // Field 1 (a number), then field 20 with field 1 "Hi" and field 3 "Hm".
        let payload = [
            &[0x08, 15, 0xa2, 0x01, 8][..],
            &[0x0a, 2, b'H', b'i', 0x1a, 2, b'H', b'm'],
        ]
        .concat();
        db.execute("INSERT INTO steps VALUES (4, 15, ?1)", [payload])
            .unwrap();
        assert_eq!(database.len(), Some(5));
        assert_eq!(
            database.partial(4),
            Some(Partial {
                index: 4,
                thinking: "Hm".into(),
                text: "Hi".into()
            })
        );
        assert_eq!(database.partial(5), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ids_and_tasks_name_files() {
        let root = folder("tasks");
        assert!(Place::new(&root, "../x").is_none() && Place::new(&root, "").is_none());
        let place = Place::new(&root, "c1").unwrap();
        assert_eq!(place.task_log("c1/task-6"), None);
        let log = root.join("antigravity-cli/brain/c1/.system_generated/tasks/task-6.log");
        std::fs::write(&log, "hi").unwrap();
        assert_eq!(place.task_log("c1/task-6"), Some(log));
        assert_eq!(place.task_log("c1/.."), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
