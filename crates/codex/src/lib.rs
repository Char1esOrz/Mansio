//! Codex for Mansio's chat view.
//!
//! Mansio's chat speaks the Agent Client Protocol (ACP). Codex ships a structured
//! interface of its own, the one its editor extension uses: the official `codex
//! app-server`, JSON messages on stdin and stdout. [`serve`] sits between the two: Mansio
//! starts it (`mansio --codex-acp`) as an ACP server, and it starts one `codex` per
//! session. One each, because `codex` locks a conversation while it is open: with the
//! process gone, a terminal can go on with it.
//!
//! `codex` signs in and talks to its model by itself. Nothing here reads, stores or
//! forwards credentials, and no model request passes through it.

mod tasks;
mod translate;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::tasks::Tasks;
use crate::translate::{Translator, text};

/// How long to wait for `codex` to answer a request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the model may take to answer a question on the side.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// Goes before a question on the side, which a copy of the conversation answers.
const SIDE_NOTE: &str = "This is a side question from the user. Answer it briefly from the \
    conversation and what you can read. Do not go on with the task and do not change \
    anything.";
/// How long a `codex` whose input closed may take to end by itself.
const EXIT_TIMEOUT: Duration = Duration::from_secs(3);
/// Lines of `codex`'s stderr kept for error messages.
const STDERR_LINES: usize = 20;

/// The permission modes, as `codex`'s own `/permissions` offers them: the value, its
/// approval policy and its sandbox.
const MODES: [(&str, &str, &str, &str); 3] = [
    ("read-only", "Read only", "on-request", "readOnly"),
    ("auto", "Edit in project", "on-request", "workspaceWrite"),
    ("full-access", "Full access", "never", "dangerFullAccess"),
];
/// The mode for settings of the user's own in `config.toml`.
const CONFIGURED: &str = "configured";

/// Runs the ACP server on stdin and stdout until stdin closes.
pub fn serve() {
    let server = Arc::new(Server::default());
    let stdin = std::io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // In the order they come: a session closed and opened again must not lose the new
        // `codex` to the closing of the old one.
        let id = message.pointer("/params/sessionId").and_then(Value::as_str);
        match (message.get("method").and_then(Value::as_str), id) {
            (Some("session/close"), Some(id)) => {
                server.close(id);
                continue;
            }
            (Some("session/load"), Some(id)) => {
                server.abandoned.lock().unwrap().remove(id);
            }
            _ => {}
        }
        let server = server.clone();
        // Requests that wait on `codex` run on their own thread, so the next message (a
        // cancel, a permission answer) is read meanwhile.
        std::thread::spawn(move || server.handle(message));
    }
    // Mansio is gone: end every `codex`.
    let sessions: Vec<_> = server.sessions.lock().unwrap().drain().collect();
    for (_, session) in sessions {
        session.close();
    }
}

#[derive(Default)]
struct Server {
    out: Mutex<()>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Permission requests sent to Mansio, by request ID.
    permissions: Mutex<HashMap<u64, Permission>>,
    /// Sessions closed while their `codex` was still starting.
    abandoned: Mutex<HashSet<String>>,
    next_id: AtomicU64,
}

/// What `codex` asked, which decides the form of the answer.
enum Question {
    /// Whether to run a command or change files.
    Action,
    /// Whether to widen the sandbox by these permissions.
    Permissions(Value),
    /// Whether an MCP server's tool may run.
    Elicitation,
}

struct Permission {
    session: Arc<Session>,
    request_id: Value,
    question: Question,
}

struct Session {
    cwd: PathBuf,
    child: Mutex<Child>,
    /// `None` once closed.
    stdin: Mutex<Option<ChildStdin>>,
    state: Mutex<State>,
    requests: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    next_request: AtomicU64,
}

#[derive(Default)]
struct State {
    /// The thread's ID, which is the session's.
    id: String,
    /// The `session/prompt` request waiting for the turn to end.
    prompt: Option<Value>,
    /// The running turn, once `codex` named it.
    turn: Option<String>,
    cancelled: bool,
    closed: bool,
    model: String,
    effort: Option<String>,
    mode: String,
    /// The approval policy and sandbox the session started with.
    configured: (Value, Value),
    /// Something was chosen since the last turn, to send with the next.
    changed: bool,
    /// Models from `model/list`.
    models: Vec<Value>,
    /// The conversation's turns, oldest first.
    turns: Vec<String>,
    /// Where the conversation can be rewound or forked: each user message's ID and the
    /// turn it began.
    cursors: HashMap<String, String>,
    translator: Translator,
    tasks: Tasks,
    side: Option<Side>,
    stderr: VecDeque<String>,
}

/// A copy of the conversation, kept nowhere, that answers questions on the side.
struct Side {
    thread: String,
    /// Questions it answered.
    asked: usize,
    answer: String,
    waiting: Option<mpsc::Sender<Result<String, String>>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

fn cursor_update(message_id: &str) -> Value {
    json!({
        "sessionUpdate": "cursor_update",
        "cursorId": message_id,
        "capabilities": {"fork": {}, "rewind": {}},
        "anchor": {"type": "user_message", "messageId": message_id, "position": "before"},
    })
}

/// How a session's thread begins.
enum Start {
    New,
    Resume(String),
    /// A copy of another thread, up to and including a turn, or whole.
    Fork(String, Option<String>),
}

impl Server {
    fn write(&self, message: &Value) {
        let _guard = self.out.lock().unwrap();
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{message}");
        let _ = stdout.flush();
    }

    fn respond(&self, id: &Value, result: Value) {
        self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn fail(&self, id: &Value, message: &str) {
        self.write(&json!({
            "jsonrpc": "2.0", "id": id,
            "error": {"code": -32000, "message": message}
        }));
    }

    fn notify(&self, session_id: &str, update: Value) {
        self.write(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"sessionId": session_id, "update": update}
        }));
    }

    /// Mansio closed the chat: end its `codex`.
    fn close(&self, id: &str) {
        let session = self.sessions.lock().unwrap().remove(id);
        match session {
            Some(session) => {
                self.forget_permissions(&session);
                session.close();
            }
            None => {
                self.abandoned.lock().unwrap().insert(id.to_owned());
            }
        }
    }

    fn forget_permissions(&self, session: &Arc<Session>) {
        self.permissions
            .lock()
            .unwrap()
            .retain(|_, permission| !Arc::ptr_eq(&permission.session, session));
    }

    /// Makes `session` the one its ID stands for, unless it was closed while starting.
    fn register(&self, id: &str, session: &Arc<Session>) -> bool {
        if self.abandoned.lock().unwrap().remove(id) {
            session.close();
            return false;
        }
        self.sessions
            .lock()
            .unwrap()
            .insert(id.to_owned(), session.clone());
        true
    }

    fn session(&self, params: &Value) -> Option<Arc<Session>> {
        let id = params.get("sessionId")?.as_str()?;
        self.sessions.lock().unwrap().get(id).cloned()
    }

    fn handle(self: &Arc<Self>, message: Value) {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => {
                if let Err(error) = self.request(method, &id, &params) {
                    self.fail(&id, &error);
                }
            }
            (Some("session/cancel"), None) => {
                if let Some(session) = self.session(&params) {
                    session.state.lock().unwrap().cancelled = true;
                    session.interrupt();
                }
            }
            (None, Some(id)) => self.permission_answer(&id, &message),
            _ => {}
        }
    }

    fn request(self: &Arc<Self>, method: &str, id: &Value, params: &Value) -> Result<(), String> {
        let session = || self.session(params).ok_or("unknown session");
        match method {
            "initialize" => self.respond(
                id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "promptCapabilities": {"image": true, "embeddedContext": false},
                        "sessionCapabilities": {"fork": {}},
                    },
                    "agentInfo": {"name": "mansio-codex", "version": env!("CARGO_PKG_VERSION")}
                }),
            ),
            "session/new" => {
                let session = Session::start(self, &directory(params, None))?;
                let thread = session.open(Start::New)?;
                self.opened(id, &session, &thread, false)?;
            }
            "session/load" => {
                let wanted = text(params, "sessionId").to_owned();
                // Never two on the same thread.
                let open = self.sessions.lock().unwrap().remove(&wanted);
                if let Some(open) = open {
                    open.close();
                }
                let session = Session::start(self, &directory(params, None))?;
                let thread = match session.open(Start::Resume(wanted.clone())) {
                    // `codex` saves a thread with its first message; one without any
                    // begins anew, under a new ID.
                    Err(error) if error.contains("no rollout found") => session.open(Start::New)?,
                    other => other?,
                };
                if self.abandoned.lock().unwrap().remove(&wanted) {
                    session.close();
                    return Err("the session was closed".into());
                }
                for update in session.history(&thread) {
                    self.notify(&wanted, update);
                }
                self.opened(id, &session, &thread, false)?;
            }
            "session/fork" => {
                let from = text(params, "sessionId").to_owned();
                let source = self.session(params);
                let cwd = directory(params, source.as_deref());
                let session = Session::start(self, &cwd)?;
                let at = match params.get("cursorId").and_then(Value::as_str) {
                    None => None,
                    Some(cursor) => {
                        let before = match &source {
                            Some(source) => source.state.lock().unwrap().turn_before(cursor),
                            // A fork restored at launch, whose source is not open.
                            None => session.saved_turn_before(&from, cursor),
                        };
                        Some(before.ok_or("that message is no longer in the conversation")?)
                    }
                };
                let thread = session.open(Start::Fork(from, at))?;
                self.opened(id, &session, &thread, true)?;
            }
            "session/prompt" => self.prompt(&session()?, id, params)?,
            "_mansio/send_now" => {
                let session = session()?;
                let (thread, turn) = {
                    let state = session.state.lock().unwrap();
                    (state.id.clone(), state.turn.clone())
                };
                // The message joins the turn, so there is no going back to just before it.
                session.request(
                    "turn/steer",
                    json!({
                        "threadId": thread,
                        "expectedTurnId": turn.ok_or("no turn runs")?,
                        "input": user_input(params.get("prompt")),
                        "clientUserMessageId": params["messageId"],
                    }),
                )?;
                self.respond(id, json!({}));
            }
            "session/rewind" => {
                let session = session()?;
                let (thread, turn) = {
                    let state = session.state.lock().unwrap();
                    if state.prompt.is_some() {
                        return Err("codex is busy".into());
                    }
                    let turn = state.cursors.get(text(params, "cursorId")).cloned();
                    (state.id.clone(), turn.ok_or("unknown cursor")?)
                };
                session.request(
                    "thread/revert",
                    json!({"threadId": thread, "beforeTurnId": turn}),
                )?;
                session.state.lock().unwrap().revert(&turn);
                self.respond(id, json!({}));
            }
            "_mansio/task_output" => {
                let output = {
                    let session = session()?;
                    let state = session.state.lock().unwrap();
                    state.tasks.output(text(params, "taskId"))
                };
                self.respond(id, json!({"output": output.ok_or("unknown task")?}));
            }
            "_mansio/stop_task" => {
                let session = session()?;
                let (thread, process) = {
                    let mut state = session.state.lock().unwrap();
                    let process = state.tasks.stop(text(params, "taskId"));
                    (state.id.clone(), process.ok_or("the task has ended")?)
                };
                session.request(
                    "thread/backgroundTerminals/terminate",
                    json!({"threadId": thread, "processId": process}),
                )?;
                self.respond(id, json!({}));
            }
            "_mansio/side_question" => {
                let earlier = params["history"].as_array().cloned().unwrap_or_default();
                let answer = session()?.ask_aside(text(params, "question"), &earlier)?;
                self.respond(id, json!({"response": answer}));
            }
            "session/set_config_option" => {
                let session = session()?;
                let options = {
                    let mut state = session.state.lock().unwrap();
                    state.set(text(params, "configId"), text(params, "value"))?;
                    state.config_options()
                };
                self.respond(id, json!({"configOptions": options}));
            }
            _ => self.write(&json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("{method} is not supported")}
            })),
        }
        Ok(())
    }

    /// Answers the request that opened a session, then says what the session offers.
    fn opened(
        &self,
        id: &Value,
        session: &Arc<Session>,
        thread: &Value,
        send_history: bool,
    ) -> Result<(), String> {
        let session_id = text(thread, "id");
        if !self.register(session_id, session) {
            return Err("the session was closed".into());
        }
        let mut result = json!({
            "sessionId": session_id,
            "configOptions": session.state.lock().unwrap().config_options(),
        });
        if send_history {
            result["_meta"] = json!({"mansio": {"history": session.history(thread)}});
        }
        self.respond(id, result);
        self.notify(
            session_id,
            json!({
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{
                    "name": "compact",
                    "description": "Summarize the conversation to free up context"
                }],
            }),
        );
        Ok(())
    }

    fn prompt(&self, session: &Arc<Session>, id: &Value, params: &Value) -> Result<(), String> {
        let input = user_input(params.get("prompt"));
        let compact = input.len() == 1 && text(&input[0], "text").trim() == "/compact";
        let message_id = text(params, "messageId").to_owned();
        let (thread, first, mut turn) = {
            let mut state = session.state.lock().unwrap();
            if state.closed {
                drop(state);
                return Err(session.stopped_message());
            }
            if state.prompt.is_some() {
                return Err("codex is busy".into());
            }
            state.prompt = Some(id.clone());
            state.cancelled = false;
            let choices = state.turn_choices();
            (state.id.clone(), state.turns.is_empty(), choices)
        };
        let answer = if compact {
            session.request("thread/compact/start", json!({"threadId": thread}))
        } else {
            turn["threadId"] = json!(thread);
            turn["input"] = json!(input);
            if !message_id.is_empty() {
                turn["clientUserMessageId"] = json!(message_id);
            }
            session.request("turn/start", turn)
        };
        match answer {
            Ok(answer) => {
                let turn = answer.pointer("/turn/id").and_then(Value::as_str);
                if let Some(turn) = turn.filter(|_| !message_id.is_empty()) {
                    let mut state = session.state.lock().unwrap();
                    state.changed = false;
                    state.cursors.insert(message_id.clone(), turn.to_owned());
                    drop(state);
                    // Before the first message there is nothing to keep.
                    if !first {
                        self.notify(&thread, cursor_update(&message_id));
                    }
                }
                Ok(())
            }
            // Unless the turn's end answered it already.
            Err(error) => match session.state.lock().unwrap().prompt.take() {
                Some(_) => Err(error),
                None => Ok(()),
            },
        }
    }

    /// Mansio answered a permission request.
    fn permission_answer(&self, id: &Value, message: &Value) {
        let permission = id
            .as_u64()
            .and_then(|id| self.permissions.lock().unwrap().remove(&id));
        let Some(permission) = permission else {
            return;
        };
        let option = message
            .pointer("/result/outcome/optionId")
            .and_then(Value::as_str);
        let result = answer(&permission.question, option);
        permission
            .session
            .send(&json!({"id": permission.request_id, "result": result}));
    }

    /// One message from `codex`.
    fn received(&self, session: &Arc<Session>, message: Value) {
        let params = message.get("params").unwrap_or(&Value::Null);
        match (
            message.get("method").and_then(Value::as_str),
            message.get("id"),
        ) {
            (None, Some(id)) => {
                let sender = id
                    .as_u64()
                    .and_then(|id| session.requests.lock().unwrap().remove(&id));
                if let Some(sender) = sender {
                    let _ = sender.send(match message.get("error") {
                        Some(error) => Err(text(error, "message").to_owned()),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    });
                }
            }
            (Some(method), Some(id)) => self.ask(session, method, id, params),
            (Some(method), None) => self.event(session, method, params),
            _ => {}
        }
    }

    fn event(&self, session: &Arc<Session>, method: &str, params: &Value) {
        let mut state = session.state.lock().unwrap();
        if let Some(side) = &mut state.side
            && side.thread == text(params, "threadId")
        {
            side.event(method, params);
            return;
        }
        // Subagents have threads of their own; their steps are not the conversation's.
        if state.id.is_empty() || text(params, "threadId") != state.id {
            return;
        }
        if state.tasks.event(method, params, now_ms()) {
            self.notify(&state.id, state.tasks.update());
        }
        let item = params.get("item").unwrap_or(&Value::Null);
        let update = match method {
            "turn/started" => {
                let turn = params.pointer("/turn/id").and_then(Value::as_str);
                let turn = turn.unwrap_or_default().to_owned();
                state.turns.push(turn.clone());
                state.turn = Some(turn);
                if state.cancelled {
                    drop(state);
                    session.interrupt();
                }
                return;
            }
            "turn/completed" => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                if state.turn.as_deref() != Some(text(turn, "id")) {
                    return;
                }
                state.turn = None;
                let prompt = state.prompt.take();
                drop(state);
                self.forget_permissions(session);
                if let Some(prompt) = prompt {
                    match text(turn, "status") {
                        "failed" => {
                            let error = turn.pointer("/error/message").and_then(Value::as_str);
                            let error = error.unwrap_or("the turn failed");
                            if turn.pointer("/error/codexErrorInfo")
                                == Some(&json!("usageLimitExceeded"))
                            {
                                // When it is there again is asked for separately.
                                self.write(&json!({
                                    "jsonrpc": "2.0", "id": prompt,
                                    "error": {"code": -32000, "message": error,
                                              "data": {"usageLimit": {}}}
                                }));
                            } else {
                                self.fail(&prompt, error);
                            }
                        }
                        "interrupted" => self.respond(&prompt, json!({"stopReason": "cancelled"})),
                        _ => self.respond(&prompt, json!({"stopReason": "end_turn"})),
                    }
                }
                return;
            }
            "item/started" => state.translator.started(item),
            "item/completed" => state.translator.completed(item),
            "turn/plan/updated" => Some(translate::plan(params)),
            "thread/tokenUsage/updated" => usage_update(params),
            "thread/name/updated" => params
                .get("threadName")
                .map(|name| json!({"sessionUpdate": "session_info_update", "title": name})),
            _ => state.translator.delta(method, params),
        };
        let id = state.id.clone();
        drop(state);
        if let Some(update) = update {
            self.notify(&id, update);
        }
    }

    /// `codex` asks something.
    fn ask(&self, session: &Arc<Session>, method: &str, request_id: &Value, params: &Value) {
        let (question, title, kind) = match method {
            "item/commandExecution/requestApproval" => {
                let (title, kind) = translate::command_title(params);
                (Question::Action, title, kind)
            }
            "item/fileChange/requestApproval" => {
                // The tool call it is about names the files.
                (Question::Action, String::new(), "edit")
            }
            "item/permissions/requestApproval" => {
                let permissions = params.get("permissions").cloned().unwrap_or(json!({}));
                let title = match text(params, "reason") {
                    "" => permissions.to_string(),
                    reason => reason.to_owned(),
                };
                (Question::Permissions(permissions), title, "other")
            }
            // A server that only wants a yes or no. Forms and links are declined.
            "mcpServer/elicitation/request"
                if text(params, "mode") != "url"
                    && params
                        .pointer("/requestedSchema/properties")
                        .and_then(Value::as_object)
                        .is_none_or(|fields| fields.is_empty()) =>
            {
                (
                    Question::Elicitation,
                    text(params, "message").to_owned(),
                    "other",
                )
            }
            "mcpServer/elicitation/request" => {
                session.send(&json!({"id": request_id, "result": {"action": "decline"}}));
                return;
            }
            _ => {
                session.send(&json!({
                    "id": request_id,
                    "error": {"code": -32601, "message": "not supported by Mansio"}
                }));
                return;
            }
        };
        let mut options = vec![json!({"optionId": "allow", "name": "Allow", "kind": "allow_once"})];
        if !matches!(question, Question::Elicitation) {
            options.push(json!({
                "optionId": "always", "name": "Allow for this session", "kind": "allow_always"
            }));
        }
        options.push(json!({"optionId": "deny", "name": "Deny", "kind": "reject_once"}));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let session_id = session.state.lock().unwrap().id.clone();
        self.permissions.lock().unwrap().insert(
            id,
            Permission {
                session: session.clone(),
                request_id: request_id.clone(),
                question,
            },
        );
        let mut call = json!({
            "toolCallId": params
                .get("itemId")
                .and_then(Value::as_str)
                .map_or_else(|| format!("ask-{id}"), str::to_owned),
            "kind": kind,
        });
        if !title.is_empty() {
            call["title"] = json!(title);
        }
        let reason = text(params, "reason");
        match method {
            "item/commandExecution/requestApproval" => {
                call["rawInput"] =
                    json!({"command": translate::unwrapped(params), "description": reason});
            }
            "item/fileChange/requestApproval" => {
                call["rawInput"] = json!({"description": reason});
            }
            _ => {}
        }
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {"sessionId": session_id, "toolCall": call, "options": options}
        }));
    }
}

/// The answer to `question`, from the option the user chose; none if they stopped the turn.
fn answer(question: &Question, option: Option<&str>) -> Value {
    let allowed = matches!(option, Some("allow" | "always"));
    match question {
        Question::Action => json!({"decision": match option {
            Some("allow") => "accept",
            Some("always") => "acceptForSession",
            Some(_) => "decline",
            None => "cancel",
        }}),
        Question::Permissions(permissions) => json!({
            "permissions": if allowed { permissions.clone() } else { json!({}) },
            "scope": if option == Some("always") { "session" } else { "turn" },
        }),
        Question::Elicitation if allowed => json!({"action": "accept", "content": {}}),
        Question::Elicitation => json!({
            "action": if option.is_some() { "decline" } else { "cancel" }
        }),
    }
}

fn directory(params: &Value, source: Option<&Session>) -> PathBuf {
    params
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| source.map(|source| source.cwd.clone()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// How full the context is: what the last request held.
fn usage_update(params: &Value) -> Option<Value> {
    let usage = params.get("tokenUsage")?;
    Some(json!({
        "sessionUpdate": "usage_update",
        "used": usage.pointer("/last/totalTokens")?.as_u64()?,
        "size": usage.get("modelContextWindow")?.as_u64()?,
    }))
}

/// The user's message for `codex`, from an ACP prompt. Files are mentioned in the text by
/// their path, which `codex` reads itself.
fn user_input(prompt: Option<&Value>) -> Vec<Value> {
    let blocks = prompt.and_then(Value::as_array).into_iter().flatten();
    let mut words = Vec::new();
    let mut images = Vec::new();
    for block in blocks {
        match text(block, "type") {
            "text" => words.push(text(block, "text")),
            "image" => images.push(json!({
                "type": "image",
                "url": format!("data:{};base64,{}", text(block, "mimeType"), text(block, "data")),
            })),
            _ => {}
        }
    }
    let mut input = vec![json!({"type": "text", "text": words.join("\n")})];
    input.extend(images);
    input
}

impl Side {
    /// A notification about the copy.
    fn event(&mut self, method: &str, params: &Value) {
        let item = params.get("item").unwrap_or(&Value::Null);
        match method {
            // The last message is the answer; those before it say what it is doing.
            "item/completed" if text(item, "type") == "agentMessage" => {
                self.answer = text(item, "text").to_owned();
            }
            "turn/completed" => {
                let turn = params.get("turn").unwrap_or(&Value::Null);
                let error = turn.pointer("/error/message").and_then(Value::as_str);
                let result = match text(turn, "status") {
                    "completed" => Ok(std::mem::take(&mut self.answer)),
                    _ => Err(error.unwrap_or("the question was not answered").to_owned()),
                };
                if let Some(waiting) = self.waiting.take() {
                    let _ = waiting.send(result);
                }
            }
            _ => {}
        }
    }
}

impl State {
    /// Takes over what `codex` says about the thread it opened.
    fn opened(&mut self, answer: &Value) {
        let thread = &answer["thread"];
        self.id = text(thread, "id").to_owned();
        self.model = text(answer, "model").to_owned();
        self.effort = answer
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.configured = (answer["approvalPolicy"].clone(), answer["sandbox"].clone());
        self.mode = MODES
            .iter()
            .find(|(_, _, approval, sandbox)| {
                self.configured.0 == *approval && text(&self.configured.1, "type") == *sandbox
            })
            .map_or(CONFIGURED, |(value, ..)| value)
            .to_owned();
        for turn in thread["turns"].as_array().into_iter().flatten() {
            let id = text(turn, "id");
            self.turns.push(id.to_owned());
            let mut items = turn["items"].as_array().into_iter().flatten();
            // The message that began it, not those sent into it.
            if let Some(item) = items.find(|item| text(item, "type") == "userMessage") {
                self.cursors
                    .insert(translate::message_id(item).to_owned(), id.to_owned());
            }
        }
    }

    /// The turn before the one the message `cursor` began.
    fn turn_before(&self, cursor: &str) -> Option<String> {
        let turn = self.cursors.get(cursor)?;
        let index = self.turns.iter().position(|id| id == turn)?;
        self.turns.get(index.checked_sub(1)?).cloned()
    }

    /// Forgets `turn` and those after it.
    fn revert(&mut self, turn: &str) {
        if let Some(index) = self.turns.iter().position(|id| id == turn) {
            self.turns.truncate(index);
        }
        let turns = &self.turns;
        self.cursors.retain(|_, turn| turns.contains(turn));
    }

    fn model(&self) -> Option<&Value> {
        self.models.iter().find(|m| text(m, "model") == self.model)
    }

    fn efforts(&self) -> Vec<&str> {
        self.model()
            .and_then(|model| model["supportedReasoningEfforts"].as_array())
            .into_iter()
            .flatten()
            .map(|option| text(option, "reasoningEffort"))
            .collect()
    }

    /// The chosen effort, or the model's own.
    fn effort(&self) -> &str {
        self.effort
            .as_deref()
            .or_else(|| self.model()?["defaultReasoningEffort"].as_str())
            .unwrap_or_default()
    }

    fn set(&mut self, setting: &str, value: &str) -> Result<(), String> {
        match setting {
            "model" => {
                self.model = value.to_owned();
                if !self.efforts().contains(&self.effort()) {
                    self.effort = None;
                }
            }
            "effort" => self.effort = Some(value.to_owned()),
            "mode" => {
                if value != CONFIGURED && !MODES.iter().any(|(mode, ..)| *mode == value) {
                    return Err("unknown mode".into());
                }
                self.mode = value.to_owned();
            }
            _ => return Err("unknown setting".into()),
        }
        self.changed = true;
        Ok(())
    }

    /// The choices made since the last turn, for `turn/start`, which keeps them for the
    /// turns after it. The user's `config.toml` stays as it is.
    fn turn_choices(&self) -> Value {
        if !self.changed {
            return json!({});
        }
        let (approval, sandbox) = MODES
            .iter()
            .find(|(mode, ..)| *mode == self.mode)
            // What the session started with may allow more than the mode's bare form.
            .filter(|(_, _, approval, sandbox)| {
                self.configured.0 != *approval || text(&self.configured.1, "type") != *sandbox
            })
            .map_or_else(
                || self.configured.clone(),
                |(_, _, approval, sandbox)| (json!(approval), json!({"type": sandbox})),
            );
        json!({
            "model": self.model,
            "effort": self.effort().is_empty().then_some(Value::Null).unwrap_or(json!(self.effort())),
            "approvalPolicy": approval,
            "sandboxPolicy": sandbox,
        })
    }

    fn config_options(&self) -> Value {
        let mut models: Vec<Value> = self
            .models
            .iter()
            .filter(|model| model["hidden"] != true || text(model, "model") == self.model)
            .map(|model| json!({"value": model["model"], "name": model["displayName"]}))
            .collect();
        if self.model().is_none() {
            models.insert(0, json!({"value": self.model, "name": self.model}));
        }
        let efforts: Vec<Value> = self
            .efforts()
            .into_iter()
            .map(|effort| json!({"value": effort, "name": effort}))
            .collect();
        let mut modes: Vec<Value> = MODES
            .iter()
            .map(|(value, name, ..)| json!({"value": value, "name": name}))
            .collect();
        let own = MODES.iter().all(|(_, _, approval, sandbox)| {
            self.configured.0 != *approval || text(&self.configured.1, "type") != *sandbox
        });
        if own {
            modes.insert(0, json!({"value": CONFIGURED, "name": "As configured"}));
        }
        json!([
            {
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": self.model, "options": models
            },
            {
                "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                "currentValue": self.effort(), "options": efforts
            },
            {
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": self.mode, "options": modes
            }
        ])
    }
}

impl Session {
    /// Starts `codex`, without a thread yet.
    fn start(server: &Arc<Server>, cwd: &Path) -> Result<Arc<Self>, String> {
        // Mansio names the program, unless it is one on the PATH.
        let program = std::env::var_os("MANSIO_CODEX").unwrap_or_else(|| "codex".into());
        let mut child = Command::new(program)
            .arg("app-server")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not start codex: {error}"))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let session = Arc::new(Self {
            cwd: cwd.to_owned(),
            child: Mutex::new(child),
            stdin: Mutex::new(Some(stdin)),
            state: Mutex::default(),
            requests: Mutex::default(),
            next_request: AtomicU64::new(0),
        });
        {
            let session = session.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("codex: {line}");
                    let mut state = session.state.lock().unwrap();
                    if state.stderr.len() == STDERR_LINES {
                        state.stderr.pop_front();
                    }
                    state.stderr.push_back(line);
                }
            });
        }
        {
            let session = session.clone();
            let server = server.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if let Ok(message) = serde_json::from_str::<Value>(&line) {
                        server.received(&session, message);
                    }
                }
                session.ended(&server);
            });
        }
        let ready = session.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "mansio", "title": "Mansio", "version": env!("CARGO_PKG_VERSION")
                },
                // For ending commands in the background.
                "capabilities": {"experimentalApi": true},
            }),
        );
        if let Err(error) = ready {
            session.close();
            return Err(error);
        }
        session.send(&json!({"method": "initialized"}));
        Ok(session)
    }

    /// Has a copy of the conversation answer `question`. The copy cannot change files and
    /// is not saved; it goes on for the questions after it. `history` holds the questions
    /// before this one, with their answers.
    fn ask_aside(&self, question: &str, history: &[Value]) -> Result<String, String> {
        let earlier = history.len();
        let (thread, side, model, effort, started) = {
            let state = self.state.lock().unwrap();
            let side = state.side.as_ref();
            if side.is_some_and(|side| side.waiting.is_some()) {
                return Err("another question is being answered".into());
            }
            let side = side.filter(|side| earlier > 0 && side.asked == earlier);
            (
                state.id.clone(),
                side.map(|side| side.thread.clone()),
                state.model.clone(),
                state.effort().to_owned(),
                !state.turns.is_empty(),
            )
        };
        let (side, first) = match side {
            Some(side) => (side, false),
            None => {
                let mut copy = json!({
                    "cwd": self.cwd, "model": model, "ephemeral": true,
                    "sandbox": "read-only", "approvalPolicy": "never",
                });
                let method = if started {
                    copy["threadId"] = json!(thread);
                    copy["excludeTurns"] = json!(true);
                    "thread/fork"
                } else {
                    // Nothing to copy yet.
                    "thread/start"
                };
                let answer = self.request(method, copy)?;
                (text(&answer["thread"], "id").to_owned(), true)
            }
        };
        let (sender, receiver) = mpsc::channel();
        self.state.lock().unwrap().side = Some(Side {
            thread: side.clone(),
            asked: earlier + 1,
            answer: String::new(),
            waiting: Some(sender),
        });
        let mut input = vec![json!({"type": "text", "text": question})];
        if first {
            let mut note = SIDE_NOTE.to_owned();
            // An earlier copy is gone, with what it was asked.
            for one in history {
                let (question, answer) = (text(one, "question"), text(one, "response"));
                note.push_str(&format!(
                    "\n\nEarlier question: {question}\nYour answer: {answer}"
                ));
            }
            input.insert(0, json!({"type": "text", "text": note}));
        }
        let mut turn = json!({"threadId": side, "input": input});
        if !effort.is_empty() {
            turn["effort"] = json!(effort);
        }
        let result = self.request("turn/start", turn).and_then(|_| {
            receiver
                .recv_timeout(ANSWER_TIMEOUT)
                .unwrap_or_else(|_| Err("codex did not answer".into()))
        });
        if result.is_err() {
            // The next question starts from a new copy.
            self.state.lock().unwrap().side = None;
        }
        result
    }

    /// Opens the thread and returns it, with its turns.
    fn open(&self, start: Start) -> Result<Value, String> {
        let cwd = &self.cwd;
        let answer = match start {
            Start::New => self.request("thread/start", json!({"cwd": cwd})),
            Start::Resume(id) => self.request("thread/resume", json!({"threadId": id, "cwd": cwd})),
            Start::Fork(id, at) => self.request(
                "thread/fork",
                json!({"threadId": id, "lastTurnId": at, "cwd": cwd}),
            ),
        };
        let mut answer = match answer {
            Ok(answer) => answer,
            // The caller may try again with a new thread.
            Err(error) if error.contains("no rollout found") => return Err(error),
            Err(error) => {
                self.close();
                return Err(error);
            }
        };
        let models = self
            .request("model/list", json!({"includeHidden": true}))
            .ok()
            .and_then(|list| list["data"].as_array().cloned())
            .unwrap_or_default();
        let mut state = self.state.lock().unwrap();
        state.models = models;
        state.opened(&answer);
        Ok(answer["thread"].take())
    }

    /// The updates that redraw a thread.
    fn history(&self, thread: &Value) -> Vec<Value> {
        let mut translator = Translator::default();
        let mut updates = Vec::new();
        let turns = thread["turns"].as_array().into_iter().flatten();
        for (index, turn) in turns.enumerate() {
            let mut begun = false;
            for item in turn["items"].as_array().into_iter().flatten() {
                let mut shown = translator.replayed(item);
                if let Some(started) = turn["startedAt"].as_i64() {
                    for update in &mut shown {
                        if update["sessionUpdate"] == "user_message_chunk" {
                            update["_meta"] = json!({"mansio": {"time": started}});
                        }
                    }
                }
                let message = text(item, "type") == "userMessage" && !shown.is_empty();
                updates.extend(shown);
                // Later ones were sent into the turn, which only goes away as a whole.
                if message && !std::mem::replace(&mut begun, true) && index > 0 {
                    updates.push(cursor_update(translate::message_id(item)));
                }
            }
        }
        updates
    }

    /// The turn before the message `cursor` in a thread that is not open.
    fn saved_turn_before(&self, thread: &str, cursor: &str) -> Option<String> {
        let answer = self
            .request(
                "thread/read",
                json!({"threadId": thread, "includeTurns": true}),
            )
            .ok()?;
        let mut state = State::default();
        state.opened(&answer);
        state.turn_before(cursor)
    }

    fn send(&self, message: &Value) -> bool {
        let mut stdin = self.stdin.lock().unwrap();
        stdin.as_mut().is_some_and(|stdin| {
            writeln!(stdin, "{message}")
                .and_then(|()| stdin.flush())
                .is_ok()
        })
    }

    /// Sends a request without waiting for its answer.
    fn post(&self, method: &str, params: Value) -> u64 {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed) + 1;
        self.send(&json!({"id": id, "method": method, "params": params}));
        id
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = mpsc::channel();
        self.requests.lock().unwrap().insert(id, sender);
        let sent = self.send(&json!({"id": id, "method": method, "params": params}));
        let answer = if sent {
            receiver.recv_timeout(REQUEST_TIMEOUT)
        } else {
            Err(mpsc::RecvTimeoutError::Disconnected)
        };
        self.requests.lock().unwrap().remove(&id);
        answer.unwrap_or_else(|error| {
            Err(match error {
                mpsc::RecvTimeoutError::Timeout => "codex did not answer".to_owned(),
                mpsc::RecvTimeoutError::Disconnected => self.stopped_message(),
            })
        })
    }

    /// Stops the running turn. One `codex` has not named yet stops when it does.
    fn interrupt(&self) {
        let (thread, turn) = {
            let state = self.state.lock().unwrap();
            (state.id.clone(), state.turn.clone())
        };
        if let Some(turn) = turn {
            self.post(
                "turn/interrupt",
                json!({"threadId": thread, "turnId": turn}),
            );
        }
    }

    fn stopped_message(&self) -> String {
        let state = self.state.lock().unwrap();
        let tail: Vec<&str> = state.stderr.iter().map(String::as_str).collect();
        if tail.is_empty() {
            "codex stopped".to_owned()
        } else {
            format!("codex stopped: {}", tail.join("\n"))
        }
    }

    /// `codex` is gone.
    fn ended(&self, server: &Server) {
        let prompt = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.prompt.take()
        };
        // Dropping the senders wakes those who wait.
        self.requests.lock().unwrap().clear();
        let _ = self.child.lock().unwrap().wait();
        if let Some(prompt) = prompt {
            server.fail(&prompt, &self.stopped_message());
        }
    }

    /// Ends `codex` by closing its input, so it can release the thread, and by force if it
    /// does not go.
    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.stdin.lock().unwrap().take();
        let until = std::time::Instant::now() + EXIT_TIMEOUT;
        while std::time::Instant::now() < until {
            // Locked by whoever already waits for it to end.
            let running = self
                .child
                .try_lock()
                .is_ok_and(|mut child| matches!(child.try_wait(), Ok(None)));
            if !running {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.lock().unwrap().kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let mut state = State {
            models: vec![
                json!({"model": "a", "displayName": "A", "hidden": false,
                    "defaultReasoningEffort": "medium", "supportedReasoningEfforts": [
                        {"reasoningEffort": "medium"}, {"reasoningEffort": "max"}]}),
                json!({"model": "b", "displayName": "B", "hidden": false,
                    "defaultReasoningEffort": "low",
                    "supportedReasoningEfforts": [{"reasoningEffort": "low"}]}),
                json!({"model": "c", "displayName": "C", "hidden": true}),
            ],
            ..State::default()
        };
        let message = |id: &str| json!([{"type": "userMessage", "id": id}, {"type": "userMessage", "id": "sent into it"}]);
        state.opened(&json!({
            "model": "a", "reasoningEffort": null, "approvalPolicy": "on-request",
            "sandbox": {"type": "workspaceWrite", "networkAccess": true},
            "thread": {"id": "t", "turns": [
                {"id": "1", "items": message("x")},
                {"id": "2", "items": message("y")},
                {"id": "3", "items": message("z")},
            ]},
        }));
        state
    }

    #[test]
    fn settings_come_from_codex() {
        let mut state = state();
        assert_eq!(
            state.turn_choices(),
            json!({}),
            "nothing chosen, nothing sent"
        );
        let options = state.config_options();
        assert_eq!(
            options[0]["options"].as_array().unwrap().len(),
            2,
            "not the hidden one"
        );
        assert_eq!(options[1]["currentValue"], "medium");
        assert_eq!(options[2]["currentValue"], "auto");
        assert_eq!(options[2]["options"].as_array().unwrap().len(), 3);

        state.set("effort", "max").unwrap();
        let turn = state.turn_choices();
        assert_eq!(turn["effort"], "max");
        assert_eq!(
            turn["sandboxPolicy"]["networkAccess"], true,
            "as configured"
        );
        state.set("model", "b").unwrap();
        assert_eq!(state.effort(), "low", "b has no max");
        state.set("mode", "full-access").unwrap();
        assert_eq!(state.turn_choices()["approvalPolicy"], "never");
        assert!(state.set("mode", "other").is_err());
    }

    #[test]
    fn cursors_name_turns() {
        let mut state = state();
        assert_eq!(state.turn_before("y").as_deref(), Some("1"));
        assert_eq!(state.turn_before("x"), None);
        assert_eq!(state.turn_before("sent into it"), None);
        state.revert("2");
        assert_eq!(state.turns, ["1"]);
        assert_eq!(state.turn_before("z"), None);
    }

    #[test]
    fn answers_in_the_form_codex_expects() {
        let action = |option| answer(&Question::Action, option)["decision"].clone();
        assert_eq!(action(Some("allow")), "accept");
        assert_eq!(action(Some("always")), "acceptForSession");
        assert_eq!(action(Some("deny")), "decline");
        assert_eq!(action(None), "cancel");
        let wider = Question::Permissions(json!({"network": {"enabled": true}}));
        assert_eq!(answer(&wider, Some("deny"))["permissions"], json!({}));
        assert_eq!(answer(&wider, Some("always"))["scope"], "session");
        assert_eq!(answer(&Question::Elicitation, None)["action"], "cancel");
    }

    #[test]
    fn images_go_along_as_data() {
        let input = user_input(Some(&json!([
            {"type": "text", "text": "look"},
            {"type": "image", "mimeType": "image/png", "data": "AAAA"},
        ])));
        assert_eq!(input[0]["text"], "look");
        assert_eq!(input[1]["url"], "data:image/png;base64,AAAA");
    }
}
