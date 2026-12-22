//! A client for the Agent Client Protocol (ACP).
//!
//! Mansio starts an agent's own ACP server (for example `agy acp`), unmodified, and
//! exchanges JSON-RPC messages with it over stdin and stdout. The agent signs in and
//! talks to its model by itself: Mansio never sees credentials or model traffic.
//!
//! A server can also run inside Mansio; [`Client::connect`] talks to it over a socket.

mod hub;
mod types;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use serde_json::{Value, json};

pub use hub::{Hub, Route};
pub use types::*;

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// Lines of the agent's stderr kept for error messages.
const STDERR_LINES: usize = 20;

/// How to start the agent's ACP server.
#[derive(Clone, Debug)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub working_directory: PathBuf,
    /// Start through the user's login shell (`$SHELL -l -c`), so the agent finds the
    /// same `PATH` as in a terminal. Not interactive (`-i`): an interactive shell may
    /// print to stdout, which would corrupt the protocol stream.
    pub through_login_shell: bool,
    /// Extra environment variables for the agent.
    pub env: Vec<(String, String)>,
}

impl Launch {
    fn command(&self) -> Command {
        let mut command = if self.through_login_shell {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            let mut command = Command::new(shell);
            // `exec "$0" "$@"` replaces the shell with the program and passes the
            // arguments through without quoting.
            command
                .args(["-l", "-c", "exec \"$0\" \"$@\""])
                .arg(&self.program)
                .args(&self.args);
            command
        } else {
            let mut command = Command::new(&self.program);
            command.args(&self.args);
            command
        };
        command
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .current_dir(&self.working_directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

/// Something the agent sent that was not an answer to a request.
#[derive(Clone, Debug)]
pub enum Event {
    Update {
        session_id: String,
        update: SessionUpdate,
        /// The update as the agent sent it, for keeping a copy of the conversation.
        raw: Value,
    },
    Permission(PermissionRequest),
    /// The request with this ID needs no answer any more, as when the user answered it in the
    /// agent's own interface.
    Withdrawn {
        session_id: String,
        request_id: Value,
    },
    /// The agent's process ended. Holds the end of its stderr.
    Closed {
        stderr: String,
    },
}

/// An error answer, or a failure to talk to the agent at all.
#[derive(Clone, Debug)]
pub struct Error {
    pub code: i64,
    pub message: String,
    /// The account has used up a limit (an extension of Mansio's servers).
    pub usage_limit: Option<UsageLimit>,
}

impl Error {
    /// An error found on this side.
    pub fn new(message: &str) -> Self {
        Self {
            code: -32603,
            message: message.to_owned(),
            usage_limit: None,
        }
    }

    pub(crate) fn closed() -> Self {
        Self {
            code: -32000,
            message: "the agent stopped".to_owned(),
            usage_limit: None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>>;
type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// What a client ends when it is dropped.
enum Peer {
    Process(Mutex<Child>),
    Socket(UnixStream),
}

/// A running ACP server. Dropping the client stops the agent.
pub struct Client {
    peer: Peer,
    writer: Writer,
    next_id: AtomicU64,
    pending: Pending,
}

impl Client {
    /// Starts the agent. `on_event` runs on a background thread.
    pub fn spawn(
        launch: &Launch,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let mut child = launch.command().spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let writer: Writer = Arc::new(Mutex::new(Box::new(stdin)));
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let pending: Pending = Arc::default();
        let on_event = Arc::new(on_event);

        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        {
            let tail = stderr_tail.clone();
            std::thread::Builder::new()
                .name("acp-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        log::debug!("agent: {line}");
                        let mut tail = tail.lock().unwrap();
                        if tail.len() == STDERR_LINES {
                            tail.pop_front();
                        }
                        tail.push_back(line);
                    }
                })?;
        }

        {
            let pending = pending.clone();
            let writer = writer.clone();
            std::thread::Builder::new()
                .name("acp-stdout".into())
                .spawn(move || {
                    read_messages(stdout, &pending, &writer, on_event.as_ref());
                    // Let stderr drain so the message includes the reason.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let stderr = stderr_tail
                        .lock()
                        .unwrap()
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n");
                    on_event(Event::Closed { stderr });
                })?;
        }

        Ok(Self {
            peer: Peer::Process(Mutex::new(child)),
            writer,
            next_id: AtomicU64::new(1),
            pending,
        })
    }

    /// Talks to a server at the other end of `socket`. Dropping the client closes it.
    pub fn connect(
        socket: UnixStream,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let writer: Writer = Arc::new(Mutex::new(Box::new(socket.try_clone()?)));
        let reader = socket.try_clone()?;
        let pending: Pending = Arc::default();
        {
            let pending = pending.clone();
            let writer = writer.clone();
            std::thread::Builder::new()
                .name("acp-socket".into())
                .spawn(move || {
                    read_messages(reader, &pending, &writer, &on_event);
                    on_event(Event::Closed {
                        stderr: String::new(),
                    });
                })?;
        }
        Ok(Self {
            peer: Peer::Socket(socket),
            writer,
            next_id: AtomicU64::new(1),
            pending,
        })
    }

    /// Sends a request; the receiver gets its result.
    pub fn request(&self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, Error>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, sender);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if write_message(&self.writer, &message).is_err()
            && let Some(sender) = self.pending.lock().unwrap().remove(&id)
        {
            let _ = sender.send(Err(Error::closed()));
        }
        receiver
    }

    /// Sends a notification, which has no answer.
    pub fn notify(&self, method: &str, params: Value) {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let _ = write_message(&self.writer, &message);
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.request(method, params)
            .await
            .unwrap_or_else(|_| Err(Error::closed()))
    }

    /// Negotiates the protocol. Mansio offers no file system or terminal access: the
    /// agent uses its own tools.
    pub async fn initialize(&self) -> Result<Value, Error> {
        self.call("initialize", initialize_params()).await
    }

    /// `meta` carries extensions, such as the settings a Claude Code session starts with.
    pub async fn new_session(
        &self,
        cwd: &Path,
        meta: Option<Value>,
    ) -> Result<SessionSetup, Error> {
        let result = self
            .call(
                "session/new",
                with_meta(json!({"cwd": cwd, "mcpServers": []}), meta),
            )
            .await?;
        parse(result)
    }

    /// Opens an earlier session. The agent first replays its history as updates.
    pub async fn load_session(
        &self,
        session_id: &str,
        cwd: &Path,
        meta: Option<Value>,
    ) -> Result<SessionSetup, Error> {
        let result = self
            .call(
                "session/load",
                with_meta(
                    json!({"sessionId": session_id, "cwd": cwd, "mcpServers": []}),
                    meta,
                ),
            )
            .await?;
        parse(result)
    }

    /// Sends the user's message, as content blocks, and waits until the agent's turn
    /// ends. `message_id` names the message, so the agent can refer to it (a cursor's
    /// anchor).
    pub async fn prompt(
        &self,
        session_id: &str,
        prompt: Vec<Value>,
        message_id: Option<&str>,
    ) -> Result<StopReason, Error> {
        let mut params = json!({"sessionId": session_id, "prompt": prompt});
        if let Some(id) = message_id {
            params["messageId"] = json!(id);
        }
        let result = self.call("session/prompt", params).await?;
        Ok(StopReason::parse(&result))
    }

    /// Copies a session into a new one: up to `cursor_id`, or all of it. The new
    /// session is open at once.
    pub async fn fork_session(
        &self,
        session_id: &str,
        cursor_id: Option<&str>,
        cwd: &Path,
    ) -> Result<SessionSetup, Error> {
        let mut params = json!({"sessionId": session_id, "cwd": cwd, "mcpServers": []});
        if let Some(cursor) = cursor_id {
            params["cursorId"] = json!(cursor);
        }
        parse(self.call("session/fork", params).await?)
    }

    /// Removes the history after `cursor_id`.
    pub async fn rewind_session(&self, session_id: &str, cursor_id: &str) -> Result<(), Error> {
        self.call(
            "session/rewind",
            json!({"sessionId": session_id, "cursorId": cursor_id}),
        )
        .await
        .map(|_| ())
    }

    /// The output of a background task so far (an extension of Mansio's servers).
    pub async fn task_output(&self, session_id: &str, task_id: &str) -> Result<String, Error> {
        let result = self
            .call(
                "_mansio/task_output",
                json!({"sessionId": session_id, "taskId": task_id}),
            )
            .await?;
        Ok(result["output"].as_str().unwrap_or_default().to_owned())
    }

    /// Sends the user's message into the turn that runs, instead of after it (an extension of
    /// Mansio's servers).
    pub async fn send_now(
        &self,
        session_id: &str,
        prompt: Vec<Value>,
        message_id: &str,
    ) -> Result<(), Error> {
        self.call(
            "_mansio/send_now",
            json!({"sessionId": session_id, "prompt": prompt, "messageId": message_id}),
        )
        .await
        .map(|_| ())
    }

    /// Removes the user's message `text` and what follows it, for an agent that has no
    /// cursors. `later` holds the messages after it (an extension of Mansio's servers).
    pub async fn rewind_to(
        &self,
        session_id: &str,
        text: &str,
        later: &[String],
    ) -> Result<(), Error> {
        self.call(
            "_mansio/rewind",
            json!({"sessionId": session_id, "text": text, "later": later}),
        )
        .await
        .map(|_| ())
    }

    /// The user trusts the folder the agent asks about (an extension of Mansio's servers).
    pub async fn trust_folder(&self) -> Result<(), Error> {
        self.call("_mansio/trust", json!({})).await.map(|_| ())
    }

    /// Asks for what the user was writing in the agent's own interface. It comes as
    /// [`SessionUpdate::Draft`], if there is anything (an extension of Mansio's servers).
    pub fn take_draft(&self) {
        self.notify("_mansio/take_draft", json!({}));
    }

    /// Ends a background task (an extension of Mansio's servers).
    pub async fn stop_task(&self, session_id: &str, task_id: &str) -> Result<(), Error> {
        self.call(
            "_mansio/stop_task",
            json!({"sessionId": session_id, "taskId": task_id}),
        )
        .await
        .map(|_| ())
    }

    /// Asks something about the conversation without adding to it (an extension of
    /// Mansio's servers). `earlier` holds the questions and answers before it.
    pub async fn side_question(
        &self,
        session_id: &str,
        question: &str,
        earlier: &[(String, String)],
    ) -> Result<String, Error> {
        let history: Vec<Value> = earlier
            .iter()
            .map(|(question, response)| json!({"question": question, "response": response}))
            .collect();
        let result = self
            .call(
                "_mansio/side_question",
                json!({"sessionId": session_id, "question": question, "history": history}),
            )
            .await?;
        Ok(result["response"].as_str().unwrap_or_default().to_owned())
    }

    /// Asks the agent to stop the current turn.
    pub fn cancel(&self, session_id: &str) {
        self.notify("session/cancel", json!({"sessionId": session_id}));
    }

    /// Tells the agent that nobody uses the session any more. Only for agents known to
    /// understand it.
    pub fn close_session(&self, session_id: &str) {
        self.notify("session/close", json!({"sessionId": session_id}));
    }

    /// The same for an agent that says it understands this. Nothing waits for its answer.
    pub fn request_close(&self, session_id: &str) {
        drop(self.request("session/close", json!({"sessionId": session_id})));
    }

    /// Changes a session setting; returns the settings as they are now.
    pub async fn set_config_option(
        &self,
        session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<ConfigOption>, Error> {
        let result = self
            .call(
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "value": value}),
            )
            .await?;
        Ok(result
            .get("configOptions")
            .and_then(|options| serde_json::from_value(options.clone()).ok())
            .unwrap_or_default())
    }

    /// Answers a permission request with one of its options, or `None` to cancel it.
    pub fn answer_permission(&self, request: &PermissionRequest, option_id: Option<&str>) {
        let outcome = match option_id {
            Some(id) => json!({"outcome": "selected", "optionId": id}),
            None => json!({"outcome": "cancelled"}),
        };
        let message = json!({
            "jsonrpc": "2.0",
            "id": request.request_id,
            "result": {"outcome": outcome}
        });
        let _ = write_message(&self.writer, &message);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        match &self.peer {
            Peer::Process(child) => {
                if let Ok(mut child) = child.lock() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            Peer::Socket(socket) => {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

fn with_meta(mut params: Value, meta: Option<Value>) -> Value {
    if let Some(meta) = meta {
        params["_meta"] = meta;
    }
    params
}

/// What Mansio offers in `initialize`: no file system or terminal access.
fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false
        },
        "clientInfo": {"name": "Mansio", "version": env!("CARGO_PKG_VERSION")}
    })
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|error| Error {
        code: -32700,
        usage_limit: None,
        message: format!("unexpected answer from the agent: {error}"),
    })
}

fn write_message(writer: &Writer, message: &Value) -> std::io::Result<()> {
    let mut line = message.to_string();
    line.push('\n');
    let mut writer = writer.lock().unwrap();
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

/// Handles what the agent sends until it stops, then fails what still waits for an answer.
fn read_messages(
    from: impl Read,
    pending: &Pending,
    writer: &Writer,
    on_event: &(dyn Fn(Event) + Send + Sync),
) {
    for line in BufReader::new(from).lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            // Not protocol output; a login script printed something.
            log::debug!("agent stdout: {line}");
            continue;
        };
        dispatch(message, pending, writer, on_event);
    }
    for (_, sender) in pending.lock().unwrap().drain() {
        let _ = sender.send(Err(Error::closed()));
    }
}

fn dispatch(
    message: Value,
    pending: &Pending,
    writer: &Writer,
    on_event: &(dyn Fn(Event) + Send + Sync),
) {
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").cloned();
    match (method, id) {
        // An answer to one of our requests.
        (None, Some(id)) => {
            let Some(sender) = id
                .as_u64()
                .and_then(|id| pending.lock().unwrap().remove(&id))
            else {
                return;
            };
            let result = match message.get("error") {
                Some(error) => Err(Error {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_owned(),
                    usage_limit: error
                        .pointer("/data/usageLimit")
                        .and_then(|limit| serde_json::from_value(limit.clone()).ok()),
                }),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = sender.send(result);
        }
        // A request from the agent.
        (Some(method), Some(id)) => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            if method == "session/request_permission"
                && let Some(request) = PermissionRequest::parse(id.clone(), &params)
            {
                on_event(Event::Permission(request));
                return;
            }
            // File system and terminal methods are not offered in `initialize`.
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("{method} is not supported")}
            });
            let _ = write_message(writer, &answer);
        }
        (Some("session/update"), None) => {
            let params = message.get("params");
            let session_id = params
                .and_then(|params| params.get("sessionId"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let Some(raw) = params.and_then(|params| params.get("update")) else {
                return;
            };
            if let Ok(update) = serde_json::from_value(raw.clone()) {
                on_event(Event::Update {
                    session_id,
                    update,
                    raw: raw.clone(),
                });
            }
        }
        (Some("$/cancel_request"), None) => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            on_event(Event::Withdrawn {
                session_id: params["sessionId"].as_str().unwrap_or_default().to_owned(),
                request_id: params["requestId"].clone(),
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in agent: a shell script that answers `initialize`, sends an update and
    /// a permission request, and echoes what it receives to stderr.
    fn fake_agent() -> Launch {
        let script = r#"
read -r line
id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id"
printf '%s\n' 'not json from a login script'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t1","title":"rm x"},"options":[{"optionId":"ok","name":"Allow","kind":"allow_once"}]}}'
read -r answer
printf '%s\n' "$answer" >&2
"#;
        Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            working_directory: std::env::temp_dir(),
            through_login_shell: false,
            env: vec![("MANSIO_TEST".to_owned(), "1".to_owned())],
        }
    }

    #[test]
    fn talks_json_rpc() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let client = Client::spawn(&fake_agent(), move |event| {
            let _ = sender.send(event);
        })
        .unwrap();
        let result = futures::executor::block_on(client.initialize()).unwrap();
        assert_eq!(result["protocolVersion"], 1);

        let timeout = std::time::Duration::from_secs(5);
        let Event::Update { update, .. } = receiver.recv_timeout(timeout).unwrap() else {
            panic!("expected an update")
        };
        assert!(matches!(update, SessionUpdate::AgentMessageChunk { .. }));
        let Event::Permission(request) = receiver.recv_timeout(timeout).unwrap() else {
            panic!("expected a permission request")
        };
        client.answer_permission(&request, Some("ok"));
        let Event::Closed { stderr } = receiver.recv_timeout(timeout).unwrap() else {
            panic!("expected the agent to stop")
        };
        assert!(stderr.contains(r#""id":"p1""#), "{stderr}");
        assert!(stderr.contains(r#""optionId":"ok""#), "{stderr}");
    }
}
