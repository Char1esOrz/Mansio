//! Tokens used, as the agents record them in their own session files. Only the usage
//! figures, model names, times and whether a request failed are read.
//!
//! What was read is kept in a ledger of Mansio's own, since the agents delete old
//! sessions, and so that only changed files are read again.
//!
//! No agent but Antigravity records how long a request took. For Claude Code and Codex it
//! is worked out from the times of the records around it. That method, and where to find
//! Antigravity's figures, follow CC Switch (MIT), which reads the same files.

use std::collections::HashMap;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::Value;

use crate::codex::Rollouts;
use crate::util::parse_timestamp_ms;
use crate::{AgentKind, SessionSummary};

/// Tokens one model request used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    pub model: String,
    /// Input not read from or written to the cache.
    pub input: u64,
    pub cache_write: u64,
    /// The part of `cache_write` kept for an hour, which costs more.
    pub cache_write_long: u64,
    pub cache_read: u64,
    /// Output, thinking included.
    pub output: u64,
    /// Answered in fast mode, which costs more.
    pub fast: bool,
    /// From sending the request to the end of the answer.
    pub duration_ms: Option<u64>,
    /// From sending the request to the start of the answer.
    pub first_token_ms: Option<u64>,
    pub failed: bool,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read + self.output
    }

    /// Notes when the request was sent, began to be answered and was done.
    fn time(&mut self, sent: Option<i64>, first: Option<i64>, done: i64) {
        // Anything shorter is a wrong start; anything longer had the computer asleep in it.
        let Some(sent) = sent.filter(|sent| (100..=3_600_000).contains(&(done - sent))) else {
            return;
        };
        self.duration_ms = Some((done - sent) as u64);
        self.first_token_ms = first
            .filter(|first| (sent + 1..=done).contains(first))
            .map(|first| (first - sent) as u64);
    }
}

/// A request in the ledger.
#[derive(Clone, Debug)]
pub struct Entry {
    pub agent: AgentKind,
    pub project: Option<Arc<Path>>,
    pub usage: Usage,
}

/// A request and the key that identifies it across files: forks and resumed sessions
/// copy earlier records, which must be counted once.
type Record = (String, Usage);

/// Reads the requests in a session file.
type Reader = fn(&Path) -> std::io::Result<Vec<Record>>;

/// Raise it when files must be read again because they are now read differently.
const LEDGER_VERSION: i64 = 1;

/// One reader and writer of the ledger at a time.
static LEDGER: Mutex<()> = Mutex::new(());

/// Everything in the ledger at `path`, after adding what is new in `sessions`. If the
/// ledger cannot be used, what the sessions hold now.
pub fn collect(sessions: &[SessionSummary], path: &Path) -> Vec<Entry> {
    let _guard = LEDGER.lock().unwrap_or_else(|error| error.into_inner());
    let through = |ledger: rusqlite::Result<Connection>| {
        let mut ledger = ledger?;
        update(&mut ledger, sessions)?;
        entries(&ledger)
    };
    through(open_ledger(path))
        .or_else(|error| {
            log::warn!("usage ledger: {error}");
            through(Connection::open_in_memory().and_then(prepare_ledger))
        })
        .unwrap_or_default()
}

fn open_ledger(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    prepare_ledger(Connection::open(path)?)
}

fn prepare_ledger(ledger: Connection) -> rusqlite::Result<Connection> {
    ledger.busy_timeout(Duration::from_secs(5))?;
    ledger.execute_batch(
        "CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, stamp TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS usage (
             key TEXT PRIMARY KEY, agent TEXT NOT NULL, project TEXT,
             timestamp INTEGER NOT NULL, model TEXT NOT NULL,
             input INTEGER NOT NULL, cache_write INTEGER NOT NULL,
             cache_write_long INTEGER NOT NULL, cache_read INTEGER NOT NULL,
             output INTEGER NOT NULL, fast INTEGER NOT NULL,
             duration_ms INTEGER, first_token_ms INTEGER, failed INTEGER NOT NULL);",
    )?;
    let version: i64 = ledger.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != LEDGER_VERSION {
        ledger.execute("DELETE FROM files", [])?;
        ledger.pragma_update(None, "user_version", LEDGER_VERSION)?;
    }
    Ok(ledger)
}

/// Reads the files that changed since they were last read.
fn update(ledger: &mut Connection, sessions: &[SessionSummary]) -> rusqlite::Result<()> {
    let home = crate::home_dir();
    let mut known: HashMap<String, String> = ledger
        .prepare("SELECT path, stamp FROM files")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut rollouts = None;
    for session in sessions {
        let (files, read): (Vec<PathBuf>, Reader) = match (session.agent, &session.path) {
            (AgentKind::Claude, Some(path)) => (claude_files(path), read_claude),
            (AgentKind::Codex, Some(path)) => {
                // What was asked before a session went back was used all the same.
                let rollouts = rollouts.get_or_insert_with(|| Rollouts::around(path));
                (rollouts.of(&session.id), read_codex)
            }
            (AgentKind::Pi, Some(path)) => (vec![path.clone()], read_pi),
            (AgentKind::Antigravity, _) => (
                home.as_deref()
                    .and_then(|home| agy_transcript(home, &session.id))
                    .into_iter()
                    .collect(),
                read_agy,
            ),
            _ => continue,
        };
        for file in files {
            let name = file.to_string_lossy().into_owned();
            let Some(stamp) = stamp(&file, session.agent) else {
                continue;
            };
            if known.get(&name) == Some(&stamp) {
                continue;
            }
            let records = match read(&file) {
                Ok(records) => records,
                Err(error) => {
                    log::debug!("usage {name}: {error}");
                    continue;
                }
            };
            save(ledger, session, &name, &stamp, &records)?;
            known.insert(name, stamp);
        }
    }
    Ok(())
}

/// What changes when a file is written to: its size and time.
fn stamp(path: &Path, agent: AgentKind) -> Option<String> {
    let of = |path: &Path| {
        let meta = std::fs::metadata(path).ok()?;
        let time = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(format!("{}:{}", meta.len(), time.as_nanos()))
    };
    let mut stamp = of(path)?;
    if agent == AgentKind::Antigravity
        && let Some(database) = agy_database(path)
    {
        for path in [database.with_extension("db-wal"), database] {
            stamp.push(' ');
            stamp.push_str(&of(&path).unwrap_or_default());
        }
    }
    Some(stamp)
}

fn save(
    ledger: &mut Connection,
    session: &SessionSummary,
    file: &str,
    stamp: &str,
    records: &[Record],
) -> rusqlite::Result<()> {
    let project = session.cwd.as_ref().map(|cwd| cwd.to_string_lossy());
    let change = ledger.transaction()?;
    {
        // A request already there keeps its project, and its figures unless they grew.
        let mut insert = change.prepare_cached(
            "INSERT INTO usage VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(key) DO UPDATE SET
                 timestamp=excluded.timestamp, model=excluded.model, input=excluded.input,
                 cache_write=excluded.cache_write, cache_write_long=excluded.cache_write_long,
                 cache_read=excluded.cache_read, output=excluded.output, fast=excluded.fast,
                 duration_ms=COALESCE(excluded.duration_ms, duration_ms),
                 first_token_ms=COALESCE(excluded.first_token_ms, first_token_ms),
                 failed=excluded.failed
             WHERE excluded.output >= output",
        )?;
        for (key, usage) in records.iter().filter(|(_, usage)| usage.timestamp > 0) {
            insert.execute(params![
                key,
                session.agent.id(),
                project,
                usage.timestamp,
                usage.model,
                usage.input as i64,
                usage.cache_write as i64,
                usage.cache_write_long as i64,
                usage.cache_read as i64,
                usage.output as i64,
                usage.fast,
                usage.duration_ms.map(|ms| ms as i64),
                usage.first_token_ms.map(|ms| ms as i64),
                usage.failed,
            ])?;
        }
        change.execute(
            "INSERT OR REPLACE INTO files VALUES (?1, ?2)",
            [file, stamp],
        )?;
    }
    change.commit()
}

fn entries(ledger: &Connection) -> rusqlite::Result<Vec<Entry>> {
    let mut projects: HashMap<String, Arc<Path>> = HashMap::new();
    let mut query = ledger.prepare(
        "SELECT agent, project, timestamp, model, input, cache_write, cache_write_long,
                cache_read, output, fast, duration_ms, first_token_ms, failed FROM usage",
    )?;
    let mut rows = query.query([])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let agent: String = row.get(0)?;
        let Some(agent) = AgentKind::ALL.into_iter().find(|kind| kind.id() == agent) else {
            continue;
        };
        let number = |index: usize| row.get::<_, i64>(index).map(|value| value.max(0) as u64);
        let millis = |index: usize| {
            row.get::<_, Option<i64>>(index)
                .map(|value| value.map(|value| value.max(0) as u64))
        };
        let project = row.get::<_, Option<String>>(1)?.map(|path| {
            projects
                .entry(path)
                .or_insert_with_key(|path| Arc::from(Path::new(path)))
                .clone()
        });
        entries.push(Entry {
            agent,
            project,
            usage: Usage {
                timestamp: row.get(2)?,
                model: row.get(3)?,
                input: number(4)?,
                cache_write: number(5)?,
                cache_write_long: number(6)?,
                cache_read: number(7)?,
                output: number(8)?,
                fast: row.get(9)?,
                duration_ms: millis(10)?,
                first_token_ms: millis(11)?,
                failed: row.get(12)?,
            },
        });
    }
    Ok(entries)
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Calls `f` with each line of a file that contains one of `needles`, or with every line
/// if there are none.
fn lines(path: &Path, needles: &[&[u8]], mut f: impl FnMut(&[u8])) -> std::io::Result<()> {
    let mut reader = crate::util::open(path)?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if needles.is_empty()
            || needles
                .iter()
                .any(|needle| line.windows(needle.len()).any(|window| window == *needle))
        {
            f(&line);
        }
    }
}

fn records(path: &Path, needles: &[&[u8]], mut f: impl FnMut(Value)) -> std::io::Result<()> {
    lines(path, needles, |line| {
        if let Ok(record) = serde_json::from_slice(line) {
            f(record);
        }
    })
}

/// A failed request does not name its model: take the one used before it, else after it.
fn name_failures(records: &mut [Record]) {
    let mut model = String::new();
    for (_, usage) in records.iter_mut() {
        if usage.failed && usage.model.is_empty() {
            usage.model.clone_from(&model);
        }
        model.clone_from(&usage.model);
    }
    for (_, usage) in records.iter_mut().rev() {
        if usage.failed && usage.model.is_empty() {
            usage.model.clone_from(&model);
        }
        model.clone_from(&usage.model);
    }
}

/// A session's file and those of its subagents, in the folder beside it.
fn claude_files(path: &Path) -> Vec<PathBuf> {
    let mut files = vec![path.to_owned()];
    let mut folders = vec![path.with_extension("").join("subagents")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                files.push(path);
            }
        }
    }
    files
}

/// What is read of a line of a Claude Code session. Everything else, the messages
/// included, is skipped.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    subtype: Option<String>,
    id: Option<String>,
    uuid: Option<String>,
    parent_uuid: Option<String>,
    timestamp: Option<String>,
    request_id: Option<String>,
    request_ref: Option<String>,
    api_block_index: Option<u64>,
    thinking_duration_ms: Option<i64>,
    #[serde(default)]
    is_api_error_message: bool,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    stop_reason: Option<String>,
    usage: Option<Value>,
}

/// The records of one response, one a block.
struct ClaudeResponse {
    index: usize,
    parent: Option<String>,
    request: Option<String>,
    /// The first record read is the response's first block.
    whole: bool,
    first: Option<i64>,
    done: i64,
    stopped: bool,
}

/// Claude Code writes a record for each block of a response, each with the response's
/// usage; the message and request IDs tell them apart.
fn read_claude(path: &Path) -> std::io::Result<Vec<Record>> {
    let mut out: Vec<Record> = Vec::new();
    let mut responses: HashMap<String, ClaudeResponse> = HashMap::new();
    // The records by ID: the one before, the time, and whether it is an attachment, whose
    // time may be later than the request's.
    let mut chain: HashMap<String, (Option<String>, i64, bool)> = HashMap::new();
    let mut requests: HashMap<String, i64> = HashMap::new();
    lines(path, &[], |line| {
        let Ok(line) = serde_json::from_slice::<ClaudeLine>(line) else {
            return;
        };
        let kind = line.kind.as_deref().unwrap_or("");
        let Some(time) = line.timestamp.as_deref().and_then(parse_timestamp_ms) else {
            return;
        };
        if kind == "api-request" {
            requests.extend(line.id.map(|id| (id, time)));
            return;
        }
        let failed = line.is_api_error_message
            || (kind == "system" && line.subtype.as_deref() == Some("api_error"));
        if failed && let Some(uuid) = &line.uuid {
            out.push((
                format!("claude-error:{uuid}"),
                Usage {
                    timestamp: time / 1000,
                    failed: true,
                    ..Usage::default()
                },
            ));
        }
        if let Some(uuid) = line.uuid {
            let attachment = kind == "attachment";
            chain.insert(uuid, (line.parent_uuid.clone(), time, attachment));
        }
        let Some(message) = line.message.filter(|_| kind == "assistant" && !failed) else {
            return;
        };
        let (Some(id), Some(usage)) = (message.id, message.usage) else {
            return;
        };
        let model = message.model.unwrap_or_default();
        if model == "<synthetic>" {
            return;
        }
        let key = format!("claude:{id}:{}", line.request_id.unwrap_or_default());
        let response = responses.entry(key.clone()).or_insert_with(|| {
            out.push((
                key,
                Usage {
                    timestamp: time / 1000,
                    model,
                    ..Usage::default()
                },
            ));
            let whole = line.api_block_index.is_none_or(|index| index == 0);
            ClaudeResponse {
                index: out.len() - 1,
                parent: line.parent_uuid,
                request: line.request_ref,
                whole,
                // Only thinking says how long it took, and so when it began.
                first: line
                    .thinking_duration_ms
                    .filter(|ms| whole && *ms > 0)
                    .map(|ms| time - ms),
                done: time,
                stopped: false,
            }
        });
        response.done = response.done.max(time);
        response.stopped |= message.stop_reason.is_some();
        let record = &mut out[response.index].1;
        // The last count is the whole one.
        let output = number(&usage, "output_tokens");
        if output >= record.output {
            record.output = output;
            record.input = number(&usage, "input_tokens");
            record.cache_write = number(&usage, "cache_creation_input_tokens");
            record.cache_read = number(&usage, "cache_read_input_tokens");
            record.cache_write_long = usage
                .get("cache_creation")
                .map_or(0, |kinds| number(kinds, "ephemeral_1h_input_tokens"));
            record.fast = text(&usage, "speed") == "fast";
        }
    })?;
    for response in responses.into_values() {
        if !response.whole || !response.stopped {
            continue;
        }
        // Sent when the record before it was written, or later if it was sent again.
        let mut before = response.parent.as_ref();
        let mut sent = None;
        for _ in 0..32 {
            let Some((parent, time, attachment)) = before.and_then(|id| chain.get(id)) else {
                break;
            };
            if !attachment {
                sent = Some(*time);
                break;
            }
            before = parent.as_ref();
        }
        let request = response.request.and_then(|id| requests.get(&id).copied());
        out[response.index]
            .1
            .time(sent.max(request), response.first, response.done);
    }
    name_failures(&mut out);
    Ok(out)
}

/// When Codex sent the request now being answered, and began to get the answer.
#[derive(Default)]
struct CodexTimer {
    /// The last thing written that a request may follow.
    before: Option<i64>,
    sent: Option<i64>,
    first: Option<i64>,
    last_output: Option<i64>,
    /// The result of a tool, if it came after the last output.
    tool: Option<i64>,
}

impl CodexTimer {
    fn output(&mut self, time: i64) {
        self.sent = self.sent.or(self.before);
        self.last_output = Some(time);
        self.tool = None;
    }

    /// The request is done; what is written next may start another.
    fn finish(&mut self, usage: &mut Usage, done: i64) {
        usage.time(self.sent.or(self.before), self.first, done);
        *self = Self {
            before: self.before.max(Some(done)),
            ..Self::default()
        };
    }
}

/// Newer versions of Codex write a record for each response. Older ones only a running
/// total, of which each request is the difference. Failed requests are not written.
fn read_codex(path: &Path) -> std::io::Result<Vec<Record>> {
    let mut out: Vec<Record> = Vec::new();
    let mut model = String::new();
    let mut last: Option<[u64; 3]> = None;
    let mut inherits = false;
    let mut has_records = false;
    let mut timer = CodexTimer::default();
    let id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let usage_of = |[input, cached, output]: [u64; 3], write: u64| {
        let cached = cached.min(input);
        let write = write.min(input - cached);
        Usage {
            input: input - cached - write,
            cache_write: write,
            cache_read: cached,
            output,
            ..Usage::default()
        }
    };
    let counts = |usage: &Value| {
        [
            number(usage, "input_tokens"),
            number(usage, "cached_input_tokens"),
            number(usage, "output_tokens"),
        ]
    };
    records(path, &[], |record| {
        let Some(payload) = record.get("payload") else {
            return;
        };
        let Some(time) = parse_timestamp_ms(text(&record, "timestamp")) else {
            return;
        };
        let item = text(payload, "type");
        match text(&record, "type") {
            "session_meta" => {
                inherits = ["forked_from_id", "history_base"]
                    .iter()
                    .any(|key| payload.get(*key).is_some_and(|value| !value.is_null()));
            }
            "turn_context" => {
                if let Some(name) = payload.get("model").and_then(Value::as_str) {
                    model = name.to_owned();
                }
                timer.before = Some(time);
            }
            "response_item" => match item {
                "message" if text(payload, "role") != "assistant" => timer.before = Some(time),
                "message" | "reasoning" => timer.output(time),
                item if item.ends_with("_output") => {
                    timer.before = Some(time);
                    timer.tool = timer.last_output.map(|_| time);
                }
                item if item.ends_with("_call") => timer.output(time),
                _ => {}
            },
            "token_usage_record" => {
                let Some(usage) = payload.get("usage") else {
                    return;
                };
                has_records = true;
                let mut request =
                    usage_of(counts(usage), number(usage, "cache_write_input_tokens"));
                request.timestamp = time / 1000;
                request.model = match text(payload, "model") {
                    "" => model.clone(),
                    name => name.to_owned(),
                };
                timer.finish(&mut request, time);
                out.push((
                    format!(
                        "codex:{}:{}",
                        text(payload, "thread_id"),
                        text(payload, "response_id")
                    ),
                    request,
                ));
            }
            "event_msg" => match item {
                "task_started" | "turn_aborted" => {
                    timer = CodexTimer {
                        before: Some(time),
                        ..CodexTimer::default()
                    };
                }
                "item_completed" => {
                    let answer = payload.get("item").is_some_and(|item| {
                        matches!(text(item, "type"), "Reasoning" | "AgentMessage")
                    });
                    if let Some(began) = payload.get("started_at_ms").and_then(Value::as_i64)
                        && answer
                    {
                        timer.first = Some(timer.first.map_or(began, |first| first.min(began)));
                    }
                }
                "token_count" => {
                    let Some(total) = payload.pointer("/info/total_token_usage") else {
                        return;
                    };
                    let now = counts(total);
                    let before = last.replace(now);
                    if has_records {
                        timer.before = timer.before.max(Some(time));
                        return;
                    }
                    if before == Some(now) {
                        return;
                    }
                    let used = match before {
                        // A smaller total starts a new count.
                        Some(before) if now.iter().zip(&before).all(|(now, was)| now >= was) => {
                            [now[0] - before[0], now[1] - before[1], now[2] - before[2]]
                        }
                        // The total of a fork starts with the conversation it came from.
                        None if inherits && timer.last_output.is_none() => return,
                        None if inherits => {
                            counts(payload.pointer("/info/last_token_usage").unwrap_or(total))
                        }
                        _ => now,
                    };
                    let mut request = usage_of(used, 0);
                    request.timestamp = time / 1000;
                    request.model.clone_from(&model);
                    // Some versions write the total only once the tools have run.
                    let waited = timer.tool.is_some_and(|tool| time - tool <= 100);
                    let done = timer.last_output.filter(|_| waited).unwrap_or(time);
                    timer.finish(&mut request, done);
                    timer.before = Some(time);
                    out.push((format!("codex:{id}:{}:{}", now[0], now[2]), request));
                }
                _ => {}
            },
            _ => {}
        }
    })?;
    Ok(out)
}

/// Antigravity's transcript of a conversation: the desktop app's copy, else the
/// command line's.
fn agy_transcript(home: &Path, id: &str) -> Option<PathBuf> {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    ["antigravity", "antigravity-cli"]
        .iter()
        .map(|root| {
            home.join(".gemini")
                .join(root)
                .join("brain")
                .join(id)
                .join(".system_generated/logs/transcript_full.jsonl")
        })
        .find(|path| path.is_file())
}

/// The database of the conversation whose transcript is at `path`.
fn agy_database(path: &Path) -> Option<PathBuf> {
    let session = path.ancestors().nth(3)?;
    let mut database = session.parent()?.parent()?.join("conversations");
    database.push(session.file_name()?);
    database.set_extension("db");
    database.is_file().then_some(database)
}

/// What Antigravity's database adds to a step of the transcript.
#[derive(Default)]
struct AgyStep {
    /// Copied from the conversation this one was forked from.
    copied: bool,
    /// Until the first token, and from there to the end, in milliseconds.
    timing: Option<(u64, u64)>,
}

fn agy_steps(database: &Path, id: &str) -> rusqlite::Result<HashMap<u64, AgyStep>> {
    let database = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    database.busy_timeout(Duration::from_millis(500))?;
    let mut steps = database.prepare("SELECT idx, metadata FROM steps WHERE step_type = 15")?;
    let mut answers = database.prepare("SELECT data FROM gen_metadata WHERE idx = ?1")?;
    let mut rows = steps.query([])?;
    let mut out = HashMap::new();
    while let Some(row) = rows.next()? {
        let index: i64 = row.get(0)?;
        let Some(metadata) = row.get::<_, Option<Vec<u8>>>(1)? else {
            continue;
        };
        let Some(answer) = proto_bytes(&metadata, 20) else {
            continue;
        };
        let source = proto_bytes(answer, 4).unwrap_or_default();
        let number = proto_number(answer, 3) as i64;
        let timing = answers
            .query_row([number], |row| row.get::<_, Option<Vec<u8>>>(0))
            .ok()
            .flatten()
            .and_then(|data| {
                let answer = proto_bytes(&data, 1)?;
                let millis = |field| {
                    proto_bytes(answer, field).map(|duration| {
                        proto_number(duration, 1).saturating_mul(1000)
                            + proto_number(duration, 2) / 1_000_000
                    })
                };
                Some((millis(11)?, millis(12)?))
            });
        out.insert(
            index.max(0) as u64,
            AgyStep {
                copied: !source.is_empty() && source != id.as_bytes(),
                timing,
            },
        );
    }
    Ok(out)
}

enum Proto<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// The value of a field of a protocol buffer message.
fn proto(mut message: &[u8], field: u64) -> Option<Proto<'_>> {
    fn varint(bytes: &mut &[u8]) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = bytes.split_first()?;
            *bytes = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    while !message.is_empty() {
        let tag = varint(&mut message)?;
        let value = match tag & 7 {
            0 => Proto::Number(varint(&mut message)?),
            kind => {
                let length = match kind {
                    1 => 8,
                    2 => usize::try_from(varint(&mut message)?).ok()?,
                    5 => 4,
                    _ => return None,
                };
                let (bytes, rest) = message.split_at_checked(length)?;
                message = rest;
                Proto::Bytes(bytes)
            }
        };
        if tag >> 3 == field {
            return Some(value);
        }
    }
    None
}

fn proto_bytes(message: &[u8], field: u64) -> Option<&[u8]> {
    match proto(message, field) {
        Some(Proto::Bytes(bytes)) => Some(bytes),
        _ => None,
    }
}

/// Zero is left out of a message.
fn proto_number(message: &[u8], field: u64) -> u64 {
    match proto(message, field) {
        Some(Proto::Number(number)) => number,
        _ => 0,
    }
}

/// Antigravity's `input_tokens` leave out what was read from the cache.
fn read_agy(path: &Path) -> std::io::Result<Vec<Record>> {
    let id = path
        .ancestors()
        .nth(3)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let steps = agy_database(path)
        .and_then(|database| {
            agy_steps(&database, id)
                .inspect_err(|error| log::debug!("usage {}: {error}", database.display()))
                .ok()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    // The message that follows a failed step is about the same request.
    let mut reported = false;
    records(path, &[b"PLANNER_RESPONSE", b"ERROR_MESSAGE"], |row| {
        let index = number(&row, "step_index");
        let key = format!("agy:{id}:{index}");
        let timestamp = parse_timestamp_ms(text(&row, "created_at")).unwrap_or(0) / 1000;
        match text(&row, "type") {
            "ERROR_MESSAGE" => {
                if !std::mem::take(&mut reported) {
                    out.push((
                        key,
                        Usage {
                            timestamp,
                            failed: true,
                            ..Usage::default()
                        },
                    ));
                }
            }
            "PLANNER_RESPONSE" => {
                let step = steps.get(&index);
                let failed = text(&row, "status") == "ERROR";
                reported = failed;
                let timing = step.and_then(|step| step.timing);
                let usage = Usage {
                    timestamp,
                    model: text(&row, "model").to_owned(),
                    input: number(&row, "input_tokens"),
                    cache_write: number(&row, "cache_write_tokens"),
                    cache_read: number(&row, "cache_read_tokens"),
                    output: number(&row, "output_tokens"),
                    duration_ms: timing.map(|(first, rest)| first + rest),
                    first_token_ms: timing.map(|(first, _)| first),
                    failed,
                    ..Usage::default()
                };
                if (usage.total() > 0 || failed) && !step.is_some_and(|step| step.copied) {
                    out.push((key, usage));
                }
            }
            _ => {}
        }
    })?;
    name_failures(&mut out);
    Ok(out)
}

fn read_pi(path: &Path) -> std::io::Result<Vec<Record>> {
    let mut out = Vec::new();
    records(path, &[b"\"usage\""], |record| {
        let Some(message) = record.get("message") else {
            return;
        };
        if text(message, "role") != "assistant" {
            return;
        }
        let Some(usage) = message.get("usage") else {
            return;
        };
        let timestamp = parse_timestamp_ms(text(&record, "timestamp"))
            .or_else(|| message.get("timestamp").and_then(Value::as_i64))
            .unwrap_or(0);
        out.push((
            format!("pi:{}:{timestamp}", text(&record, "id")),
            Usage {
                timestamp: timestamp / 1000,
                model: text(message, "model").to_owned(),
                input: number(usage, "input"),
                cache_write: number(usage, "cacheWrite"),
                cache_read: number(usage, "cacheRead"),
                output: number(usage, "output"),
                failed: text(message, "stopReason") == "error",
                ..Usage::default()
            },
        ));
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(name: &str, lines: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mansio-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, lines.join("\n")).unwrap();
        path
    }

    #[test]
    fn counts_each_claude_response_once() {
        let line = r#"{"type":"assistant","timestamp":"2026-12-21T10:00:00Z","requestId":"r1","message":{"id":"m1","model":"claude-haiku-5-5","usage":{"input_tokens":3,"cache_creation_input_tokens":10,"cache_creation":{"ephemeral_1h_input_tokens":4},"cache_read_input_tokens":100,"output_tokens":7}}}"#;
        let path = write("claude.jsonl", &[line, line]);
        let records = read_claude(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].1.total(), 120);
        assert_eq!(records[0].1.cache_write_long, 4);
        assert_eq!(records[0].1.model, "claude-haiku-5-5");
    }

    #[test]
    fn reads_agy_model_steps() {
        let dir = std::env::temp_dir().join(format!("mansio-usage-agy-{}", std::process::id()));
        let logs = dir.join("brain/abc/.system_generated/logs");
        std::fs::create_dir_all(&logs).unwrap();
        let path = logs.join("transcript_full.jsonl");
        std::fs::write(
            &path,
            concat!(
                r#"{"step_index":0,"type":"USER_INPUT","status":"DONE"}"#,
                "\n",
                r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-19T18:03:18Z","model":"gemini-x","input_tokens":100,"cache_read_tokens":50,"output_tokens":7}"#,
            ),
        )
        .unwrap();
        let records = read_agy(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, "agy:abc:1");
        assert_eq!(records[0].1.total(), 157);
    }

    #[test]
    fn takes_differences_of_codex_totals() {
        let count = |input: u64, cached: u64, output: u64| {
            format!(
                r#"{{"timestamp":"2026-12-21T10:00:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{input},"cached_input_tokens":{cached},"output_tokens":{output}}}}}}}}}"#
            )
        };
        let context = r#"{"timestamp":"2026-12-21T10:00:00Z","type":"turn_context","payload":{"model":"gpt-x"}}"#;
        let (a, b) = (count(100, 40, 10), count(250, 140, 30));
        let path = write("codex.jsonl", &[context, &a, &a, &b]);
        let records = read_codex(&path).unwrap();
        let usage: Vec<_> = records.iter().map(|(_, usage)| usage).collect();
        assert_eq!(usage.len(), 2);
        assert_eq!(
            (usage[0].input, usage[0].cache_read, usage[0].output),
            (60, 40, 10)
        );
        assert_eq!(
            (usage[1].input, usage[1].cache_read, usage[1].output),
            (50, 100, 20)
        );
        assert_eq!(usage[1].model, "gpt-x");
    }

    #[test]
    fn times_a_claude_response_and_counts_failures() {
        let path = write(
            "claude-times.jsonl",
            &[
                r#"{"type":"user","uuid":"u","timestamp":"2026-12-21T10:00:00.000Z","message":{"role":"user","content":"hi"}}"#,
                r#"{"type":"system","subtype":"api_error","uuid":"e","parentUuid":"u","timestamp":"2026-12-21T10:00:01.000Z"}"#,
                r#"{"type":"attachment","uuid":"a","parentUuid":"u","timestamp":"2026-12-21T10:00:04.000Z"}"#,
                r#"{"type":"api-request","id":"q","timestamp":"2026-12-21T10:00:02.000Z"}"#,
                r#"{"type":"assistant","uuid":"x","parentUuid":"a","requestRef":"q","apiBlockIndex":0,"thinkingDurationMs":1500,"timestamp":"2026-12-21T10:00:05.000Z","requestId":"r","message":{"id":"m","model":"claude-x","stop_reason":null,"usage":{"input_tokens":3,"output_tokens":1}}}"#,
                r#"{"type":"assistant","uuid":"y","parentUuid":"x","requestRef":"q","apiBlockIndex":1,"timestamp":"2026-12-21T10:00:07.000Z","requestId":"r","message":{"id":"m","model":"claude-x","stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":400}}}"#,
            ],
        );
        let records = read_claude(&path).unwrap();
        assert_eq!(records.len(), 2);
        assert!(records[0].1.failed);
        assert_eq!(records[0].1.model, "claude-x");
        let answer = &records[1].1;
        assert_eq!(answer.output, 400);
        assert_eq!(answer.duration_ms, Some(5000));
        assert_eq!(answer.first_token_ms, Some(1500));
    }

    #[test]
    fn a_codex_fork_does_not_count_its_source_again() {
        let path = write(
            "codex-fork.jsonl",
            &[
                r#"{"timestamp":"2026-12-21T10:00:00.000Z","type":"session_meta","payload":{"id":"b","forked_from_id":"a"}}"#,
                r#"{"timestamp":"2026-12-21T10:00:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5000,"output_tokens":300}}}}"#,
                r#"{"timestamp":"2026-12-21T10:00:01.000Z","type":"turn_context","payload":{"model":"gpt-x"}}"#,
                r#"{"timestamp":"2026-12-21T10:00:04.000Z","type":"response_item","payload":{"type":"reasoning"}}"#,
                r#"{"timestamp":"2026-12-21T10:00:04.000Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning"},"started_at_ms":1797847203000}}"#,
                r#"{"timestamp":"2026-12-21T10:00:05.000Z","type":"token_usage_record","payload":{"thread_id":"b","response_id":"r1","model":"gpt-x","usage":{"input_tokens":1000,"cached_input_tokens":400,"output_tokens":50}}}"#,
                r#"{"timestamp":"2026-12-21T10:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":6000,"cached_input_tokens":400,"output_tokens":350}}}}"#,
            ],
        );
        let records = read_codex(&path).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, "codex:b:r1");
        let usage = &records[0].1;
        assert_eq!(
            (usage.input, usage.cache_read, usage.output),
            (600, 400, 50)
        );
        assert_eq!(usage.duration_ms, Some(4000));
        assert_eq!(usage.first_token_ms, Some(2000));
    }

    #[test]
    fn reads_protocol_buffers() {
        // Field 1: a message with field 11 {1: 2, 2: 500000000} and field 12 {1: 3}.
        let nanos = [0x10, 0x80, 0xca, 0xb5, 0xee, 0x01];
        let mut first = vec![0x5a, 8, 0x08, 2];
        first.extend(nanos);
        first.extend([0x62, 2, 0x08, 3]);
        let mut message = vec![0x10, 7, 0x0a, first.len() as u8];
        message.extend(first);
        assert_eq!(proto_number(&message, 2), 7);
        let answer = proto_bytes(&message, 1).unwrap();
        let first = proto_bytes(answer, 11).unwrap();
        assert_eq!(
            (proto_number(first, 1), proto_number(first, 2)),
            (2, 500_000_000)
        );
        assert_eq!(proto_number(proto_bytes(answer, 12).unwrap(), 1), 3);
        assert!(proto_bytes(answer, 13).is_none());
        assert!(proto_bytes(&[0x0a, 9, 1], 1).is_none());
    }

    #[test]
    fn the_ledger_outlives_the_session() {
        let path = write(
            "kept.jsonl",
            &[
                r#"{"type":"assistant","timestamp":"2026-12-21T10:00:00Z","requestId":"r1","message":{"id":"kept","model":"claude-x","usage":{"input_tokens":3,"output_tokens":7}}}"#,
            ],
        );
        let ledger = path.with_extension("db");
        std::fs::remove_file(&ledger).ok();
        let session = SessionSummary {
            path: Some(path.clone()),
            cwd: Some(PathBuf::from("/work")),
            agent: AgentKind::Claude,
            id: "kept".to_owned(),
            title: String::new(),
            updated: 0,
            run_state: None,
            desktop_app: false,
        };
        for _ in 0..2 {
            let entries = collect(std::slice::from_ref(&session), &ledger);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].project.as_deref(), Some(Path::new("/work")));
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(collect(&[], &ledger)[0].usage.output, 7);
    }
}
