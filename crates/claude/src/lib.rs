//! Claude Code for Mansio's chat view.
//!
//! Mansio's chat speaks the Agent Client Protocol (ACP). Claude Code offers the same
//! structured mode the Claude desktop app uses: the official `claude`, unmodified, with
//! `--output-format stream-json --input-format stream-json --verbose
//! --permission-prompt-tool=stdio`, messages and permission requests as JSON lines on
//! stdin and stdout. [`serve`] sits between the two: Mansio starts it (`mansio
//! --claude-acp`) as an ACP server, and it starts one `claude` per session.
//!
//! `claude` signs in and talks to its model by itself. Nothing here reads, stores or
//! forwards credentials, and no model request passes through it.

mod replay;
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
use crate::translate::Translator;

/// How long to wait for `claude` to answer a control request.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the model may take to answer a question on the side.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// How long after an answer of its own `claude` may take to begin with a message that
/// came meanwhile.
const PICKUP_TIME: Duration = Duration::from_secs(1);
/// Lines of `claude`'s stderr kept for error messages.
const STDERR_LINES: usize = 20;

/// Runs the ACP server on stdin and stdout until stdin closes.
pub fn serve() {
    let server = Arc::new(Server::default());
    let stdin = std::io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // In the order they come: a session closed and opened again must not lose the new
        // `claude` to the closing of the old one.
        match message.get("method").and_then(Value::as_str) {
            Some("session/close") => {
                server.close(&message);
                continue;
            }
            Some("session/load") => {
                if let Some(id) = message.pointer("/params/sessionId").and_then(Value::as_str) {
                    server.abandoned.lock().unwrap().remove(id);
                }
            }
            _ => {}
        }
        let server = server.clone();
        // Requests that wait on `claude` run on their own thread, so the next message
        // (a cancel, a permission answer) is read meanwhile.
        std::thread::spawn(move || server.handle(message));
    }
    // Mansio is gone: end every `claude`, as closing its input does.
    for session in server.sessions.lock().unwrap().drain().map(|(_, s)| s) {
        session.close();
    }
}

#[derive(Default)]
struct Server {
    out: Mutex<()>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Permission requests sent to Mansio, by request ID.
    permissions: Mutex<HashMap<u64, Permission>>,
    /// Sessions closed while their `claude` was still starting.
    abandoned: Mutex<HashSet<String>>,
    next_id: AtomicU64,
}

struct Permission {
    session: Arc<Session>,
    request_id: String,
    input: Value,
    suggestions: Value,
}

struct Session {
    id: String,
    cwd: PathBuf,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    state: Mutex<State>,
    controls: Mutex<HashMap<String, mpsc::Sender<Result<Value, String>>>>,
    next_control: AtomicU64,
    /// Slash commands from `claude`'s initialize answer.
    commands: Mutex<Vec<Value>>,
}

/// What a session runs when nothing else was chosen: `claude`'s newest Opus.
pub const DEFAULT_MODEL: &str = "opus";
pub const DEFAULT_EFFORT: &str = "medium";

/// The order of the model families in the picker.
const FAMILIES: [&str; 4] = ["opus", "fable", "sonnet", "haiku"];

#[derive(Default)]
struct State {
    /// The `session/prompt` request waiting for the turn to end.
    prompt: Option<Value>,
    /// `claude` works without a message from the user: a background task ended.
    own_turn: bool,
    /// That turn ended while a message waited, which it may have answered as well.
    maybe_answered: bool,
    /// Whether `claude` ends what it does for a message that says it is urgent, and says
    /// when it begins with it.
    takes_urgent: bool,
    /// Urgent messages, by ID, that `claude` has not begun with. A turn that ends
    /// meanwhile was ended by them, and the next one belongs to the same prompt.
    urgent: HashSet<String>,
    /// Such a turn has ended.
    handing_over: bool,
    /// The account is at a usage limit: when it is over, in seconds since the epoch, if
    /// `claude` said so. It is told only when that changes.
    limit: Option<Option<i64>>,
    /// A request of this turn was refused for one.
    refused: bool,
    tasks: Tasks,
    cancelled: bool,
    closed: bool,
    model: String,
    mode: String,
    /// How hard the model thinks.
    effort: String,
    /// Model choices from `claude`'s initialize answer.
    models: Vec<Value>,
    /// Where the conversation can be rewound or forked: each cursor (a user message's
    /// ID) and the assistant record to resume at for it.
    cursors: HashMap<String, String>,
    /// The last assistant record, where a cursor for the next message points.
    last_assistant: Option<String>,
    translator: Translator,
    stderr: VecDeque<String>,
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

    /// Mansio closed the chat: end its `claude`.
    fn close(&self, message: &Value) {
        let Some(id) = message.pointer("/params/sessionId").and_then(Value::as_str) else {
            return;
        };
        let session = self.sessions.lock().unwrap().remove(id);
        match session {
            Some(session) => session.close(),
            None => {
                self.abandoned.lock().unwrap().insert(id.to_owned());
            }
        }
        self.permissions
            .lock()
            .unwrap()
            .retain(|_, permission| permission.session.id != id);
    }

    /// Makes `session` the one its ID stands for, unless it was closed while starting.
    fn register(&self, session: &Arc<Session>) -> bool {
        if self.abandoned.lock().unwrap().remove(&session.id) {
            session.close();
            return false;
        }
        let previous = self
            .sessions
            .lock()
            .unwrap()
            .insert(session.id.clone(), session.clone());
        if let Some(previous) = previous {
            previous.close();
        }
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
            (Some(method), Some(id)) => self.request(method, &id, &params),
            (Some("session/cancel"), None) => {
                if let Some(session) = self.session(&params) {
                    session.state.lock().unwrap().cancelled = true;
                    let _ = session.control(json!({"subtype": "interrupt"}), false);
                }
            }
            (None, Some(id)) => self.permission_answer(&id, &message),
            _ => {}
        }
    }

    /// Hands the user's message to `claude`; an `urgent` one ends what it does. Returns
    /// whether `claude` still listens.
    fn say(&self, session: &Session, params: &Value, urgent: bool) -> bool {
        // The message keeps the ID Mansio gave it, so a cursor can name it.
        let message_id = params
            .get("messageId")
            .and_then(Value::as_str)
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .unwrap_or_else(uuid::Uuid::new_v4)
            .to_string();
        let cursor = {
            let mut state = session.state.lock().unwrap();
            if urgent {
                state.urgent.insert(message_id.clone());
            }
            let at = state.last_assistant.clone();
            at.map(|at| state.cursors.insert(message_id.clone(), at))
                .is_some()
        };
        if cursor {
            self.notify(&session.id, replay::cursor_update(&message_id));
        }
        let mut line = json!({
            "type": "user",
            "uuid": message_id,
            "message": {"role": "user", "content": user_content(params.get("prompt"))},
            "parent_tool_use_id": null,
            "session_id": session.id,
        });
        if urgent {
            line["priority"] = json!("now");
        }
        session.send(&line).is_ok()
    }

    fn request(self: &Arc<Self>, method: &str, id: &Value, params: &Value) {
        match method {
            "initialize" => self.respond(
                id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "promptCapabilities": {"image": true, "embeddedContext": true},
                        "sessionCapabilities": {"fork": {}},
                    },
                    "agentInfo": {"name": "mansio-claude", "version": env!("CARGO_PKG_VERSION")}
                }),
            ),
            "session/new" | "session/load" => {
                let load = method == "session/load";
                let session_id = if load {
                    params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    uuid::Uuid::new_v4().to_string()
                };
                let cwd = params
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."));
                let wanted = |key: &str| {
                    params
                        .pointer(&format!("/_meta/claude/{key}"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                };
                let mut carry = Carry {
                    model: wanted("model"),
                    effort: wanted("effort"),
                    ..Carry::default()
                };
                // `claude` saves a session with its first message; before that there is
                // nothing to resume.
                let saved = load && session_file(&session_id).is_some();
                if load {
                    // Never two on the same session.
                    let open = self.sessions.lock().unwrap().remove(&session_id);
                    if let Some(open) = open {
                        open.close();
                    }
                    let replay = read_replay(&session_id);
                    for update in replay.updates {
                        self.notify(&session_id, update);
                    }
                    carry.cursors = replay.cursors.into_iter().collect();
                    carry.last_assistant = replay.last_assistant;
                    // A conversation goes on with the model it had.
                    carry.model = replay.model.or(carry.model);
                }
                let start = if saved { Start::Resume } else { Start::New };
                match Session::start(self, &session_id, &cwd, start, carry) {
                    Ok(session) => {
                        if !self.register(&session) {
                            return self.fail(id, "the session was closed");
                        }
                        let mut result = json!({"configOptions": session.config_options()});
                        if !load {
                            result["sessionId"] = json!(session_id);
                        }
                        self.respond(id, result);
                        self.notify(&session_id, session.commands_update());
                        self.report_usage(&session);
                    }
                    Err(error) => self.fail(id, &error),
                }
            }
            "session/prompt" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                {
                    let mut state = session.state.lock().unwrap();
                    if state.closed {
                        drop(state);
                        return self.fail(id, &session.stopped_message());
                    }
                    state.prompt = Some(id.clone());
                    state.cancelled = false;
                    state.urgent.clear();
                    state.handing_over = false;
                }
                if !self.say(&session, params, false) {
                    session.state.lock().unwrap().prompt = None;
                    self.fail(id, &session.stopped_message());
                }
            }
            "_mansio/send_now" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                {
                    let state = session.state.lock().unwrap();
                    let runs = state.prompt.is_some() || state.own_turn;
                    if state.closed || !runs || !state.takes_urgent {
                        drop(state);
                        return self.fail(id, "claude takes no message now");
                    }
                }
                if self.say(&session, params, true) {
                    self.respond(id, json!({}));
                } else {
                    self.fail(id, &session.stopped_message());
                }
            }
            "session/rewind" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                let cursor = params
                    .get("cursorId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let at = {
                    let state = session.state.lock().unwrap();
                    if state.prompt.is_some() {
                        drop(state);
                        return self.fail(id, "claude is busy");
                    }
                    state.cursors.get(cursor).cloned()
                };
                let Some(at) = at else {
                    return self.fail(id, "unknown cursor");
                };
                // `claude` keeps the history in memory: start it again, resuming there.
                let mut carry = Carry::from(&session);
                carry.last_assistant = Some(at.clone());
                match Session::start(self, &session.id, &session.cwd, Start::ResumeAt(at), carry) {
                    Ok(new) => {
                        // This ends the `claude` before it.
                        if !self.register(&new) {
                            return self.fail(id, "the session was closed");
                        }
                        self.respond(id, json!({}));
                        self.report_usage(&new);
                    }
                    Err(error) => self.fail(id, &error),
                }
            }
            "session/fork" => {
                let Some(from) = params.get("sessionId").and_then(Value::as_str) else {
                    return self.fail(id, "no session to fork");
                };
                let source = self.session(params);
                let cursor = params.get("cursorId").and_then(Value::as_str);
                let mut replay = read_replay(from);
                // A cursor is its message's record ID, so the session file resolves it
                // too, when the source is not open here (a fork restored at launch).
                let at = match cursor {
                    None => None,
                    Some(cursor) => {
                        let live = source.as_ref().and_then(|source| {
                            source.state.lock().unwrap().cursors.get(cursor).cloned()
                        });
                        let saved = || {
                            replay
                                .cursors
                                .iter()
                                .find(|(message, _)| message == cursor)
                                .map(|(_, at)| at.clone())
                        };
                        match live.or_else(saved) {
                            Some(at) => Some(at),
                            None => return self.fail(id, "unknown cursor"),
                        }
                    }
                };
                let cwd = params
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .or_else(|| source.as_ref().map(|source| source.cwd.clone()))
                    .unwrap_or_else(|| PathBuf::from("."));
                // The history the new session starts with, for Mansio to show: the
                // source's, up to the cursor's message.
                if let Some(cursor) = cursor {
                    // A cursor of a message no longer on the branch (rewound away)
                    // names no point in the history Mansio would show.
                    let Some(end) = replay
                        .updates
                        .iter()
                        .position(|update| update["messageId"] == cursor)
                    else {
                        return self.fail(id, "that message is no longer in the conversation");
                    };
                    replay.updates.truncate(end);
                    replay.cursors.retain(|(message, _)| {
                        replay
                            .updates
                            .iter()
                            .any(|update| update["messageId"] == message.as_str())
                    });
                    replay.last_assistant = at.clone();
                }
                let mut carry = source.as_deref().map(Carry::from).unwrap_or_default();
                carry.model = carry.model.or(replay.model);
                carry.cursors = replay.cursors.into_iter().collect();
                carry.last_assistant = replay.last_assistant;
                let new_id = uuid::Uuid::new_v4().to_string();
                let start = Start::Fork {
                    from: from.to_owned(),
                    at,
                };
                match Session::start(self, &new_id, &cwd, start, carry) {
                    Ok(session) => {
                        self.register(&session);
                        self.respond(
                            id,
                            json!({
                                "sessionId": new_id,
                                "configOptions": session.config_options(),
                                "_meta": {"mansio": {"history": replay.updates}},
                            }),
                        );
                        self.notify(&new_id, session.commands_update());
                        self.report_usage(&session);
                    }
                    Err(error) => self.fail(id, &error),
                }
            }
            "_mansio/task_output" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                let task = params["taskId"].as_str().unwrap_or_default();
                let known = session.state.lock().unwrap().tasks.output(task);
                match known.map_or_else(|| session.task_output(task), Ok) {
                    Ok(output) => self.respond(id, json!({"output": output})),
                    Err(error) => self.fail(id, &error),
                }
            }
            "_mansio/stop_task" | "_mansio/side_question" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                let (request, limit) = if method == "_mansio/stop_task" {
                    let request = json!({"subtype": "stop_task", "task_id": params["taskId"]});
                    (request, CONTROL_TIMEOUT)
                } else {
                    let request = json!({
                        "subtype": "side_question",
                        "question": params["question"],
                        "history": params["history"],
                    });
                    (request, ANSWER_TIMEOUT)
                };
                match session.control_within(request, limit) {
                    Ok(answer) => self.respond(id, answer),
                    Err(error) => self.fail(id, &error),
                }
            }
            "session/set_config_option" => {
                let Some(session) = self.session(params) else {
                    return self.fail(id, "unknown session");
                };
                let value = params
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let request = match params.get("configId").and_then(Value::as_str) {
                    Some("model") => json!({
                        "subtype": "set_model",
                        "model": value
                    }),
                    Some("mode") => json!({"subtype": "set_permission_mode", "mode": value}),
                    // For this session only: the user's settings files stay as they are.
                    Some("effort") => json!({
                        "subtype": "apply_flag_settings",
                        "settings": {"effortLevel": value}
                    }),
                    _ => return self.fail(id, "unknown setting"),
                };
                match session.control(request.clone(), true) {
                    Ok(answer) => {
                        {
                            let mut state = session.state.lock().unwrap();
                            if request["subtype"] == "set_model" {
                                state.model = value;
                            } else if request["subtype"] == "apply_flag_settings" {
                                state.effort = value;
                            } else {
                                // `claude` says which mode it is in now.
                                state.mode = answer
                                    .get("mode")
                                    .and_then(Value::as_str)
                                    .map_or(value, str::to_owned);
                            }
                        }
                        self.respond(id, json!({"configOptions": session.config_options()}));
                    }
                    Err(error) => self.fail(id, &error),
                }
            }
            _ => self.write(&json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("{method} is not supported")}
            })),
        }
    }

    /// Mansio answered a permission request.
    fn permission_answer(&self, id: &Value, message: &Value) {
        let Some(permission) = id
            .as_u64()
            .and_then(|id| self.permissions.lock().unwrap().remove(&id))
        else {
            return;
        };
        let option = message
            .pointer("/result/outcome/optionId")
            .and_then(Value::as_str);
        let response = match option {
            Some("allow") | Some("always") => {
                let mut response = json!({"behavior": "allow", "updatedInput": permission.input});
                if option == Some("always")
                    && permission
                        .suggestions
                        .as_array()
                        .is_some_and(|s| !s.is_empty())
                {
                    response["updatedPermissions"] = permission.suggestions.clone();
                }
                response
            }
            Some(_) => json!({"behavior": "deny", "message": "The user denied this tool call."}),
            None => json!({
                "behavior": "deny",
                "message": "The user cancelled this tool call.",
                "interrupt": true
            }),
        };
        let _ = permission.session.send(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": permission.request_id, "response": response}
        }));
    }

    /// `claude` says what became of a message it was given.
    fn lifecycle(&self, session: &Session, message: &Value) {
        let begun = match message["state"].as_str() {
            Some("started") => true,
            Some("completed" | "cancelled") => false,
            _ => return,
        };
        let prompt = {
            let mut state = session.state.lock().unwrap();
            let id = message["command_uuid"].as_str().unwrap_or_default();
            if !state.urgent.remove(id) || !state.urgent.is_empty() {
                return;
            }
            let ended = std::mem::take(&mut state.handing_over);
            // It gets no turn after all, and the one before is over.
            (ended && !begun).then(|| state.prompt.take()).flatten()
        };
        if let Some(prompt) = prompt {
            self.respond(&prompt, json!({"stopReason": "cancelled"}));
        }
    }

    /// `claude` no longer needs an answer: the turn ended.
    fn withdraw(&self, session: &Session, message: &Value) {
        let mut permissions = self.permissions.lock().unwrap();
        let id = permissions
            .iter()
            .find(|(_, asked)| {
                asked.session.id == session.id && message["request_id"] == *asked.request_id
            })
            .map(|(id, _)| *id);
        let Some(id) = id else {
            return;
        };
        permissions.remove(&id);
        drop(permissions);
        self.write(&json!({
            "jsonrpc": "2.0",
            "method": "$/cancel_request",
            "params": {"sessionId": session.id, "requestId": id},
        }));
    }

    /// Asks `claude` how full the context is, and reports it.
    fn report_usage(self: &Arc<Self>, session: &Arc<Session>) {
        let server = self.clone();
        let session = session.clone();
        std::thread::spawn(move || {
            let Ok(usage) = session.control(json!({"subtype": "get_context_usage"}), true) else {
                return;
            };
            let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            if let Some(model) = usage.get("model").and_then(Value::as_str) {
                let changed = {
                    // `/model` changes it without a word to us.
                    let mut state = session.state.lock().unwrap();
                    let active = listed(&state.models, model).filter(|now| *now != state.model);
                    let changed = active.is_some();
                    if let Some(active) = active {
                        state.model = active;
                    }
                    changed
                };
                if changed {
                    server.notify(
                        &session.id,
                        json!({
                            "sessionUpdate": "config_option_update",
                            "configOptions": session.config_options(),
                        }),
                    );
                }
            }
            let categories: Vec<Value> = usage
                .get("categories")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|category| {
                    json!({
                        "id": category.get("id"),
                        "name": category.get("name"),
                        "tokens": category.get("tokens"),
                        "kind": category.get("kind"),
                    })
                })
                .collect();
            // What the largest parts are made of: names and sizes only.
            let details = |path: &str, name: &str, note: &str| -> Vec<Value> {
                usage
                    .pointer(path)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        json!({
                            "name": item.get(name),
                            "note": item.get(note),
                            "tokens": item.get("tokens"),
                            "loaded": item.get("isLoaded"),
                        })
                    })
                    .collect()
            };
            server.notify(
                &session.id,
                json!({
                    "sessionUpdate": "usage_update",
                    "used": count("totalTokens"),
                    "size": count("maxTokens"),
                    "_meta": {"claude": {
                        "categories": categories,
                        "details": {
                            "mcp_tools": details("/mcpTools", "name", "serverName"),
                            "memory_files": details("/memoryFiles", "path", "type"),
                            "skills": details("/skills/skillFrontmatter", "name", "source"),
                            "custom_agents": details("/agents", "agentType", "source"),
                        },
                    }}
                }),
            );
        });
    }

    /// One line from `claude`.
    fn from_claude(self: &Arc<Self>, session: &Arc<Session>, message: Value) {
        let kind = message
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // Subagents' own steps are part of their task, not of the conversation.
        let nested = message
            .get("parent_tool_use_id")
            .is_some_and(|parent| !parent.is_null());
        match kind {
            "control_response" => {
                let response = message.get("response").unwrap_or(&Value::Null);
                let request_id = response
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(sender) = session.controls.lock().unwrap().remove(request_id) {
                    let result = if response.get("subtype").and_then(Value::as_str) == Some("error")
                    {
                        Err(response
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                            .to_owned())
                    } else {
                        Ok(response.get("response").cloned().unwrap_or(Value::Null))
                    };
                    let _ = sender.send(result);
                }
            }
            "control_request" => self.control_request(session, &message),
            "control_cancel_request" => self.withdraw(session, &message),
            "command_lifecycle" => self.lifecycle(session, &message),
            "rate_limit_event" => {
                let info = &message["rate_limit_info"];
                let mut state = session.state.lock().unwrap();
                state.limit =
                    (info["status"] == "rejected").then(|| info["resetsAt"].as_i64().map(seconds));
            }
            "system" => {
                self.turns_and_tasks(session, &message);
                // `claude` also changes the mode by itself, when a plan is approved for one.
                if let Some(mode) = message.get("permissionMode").and_then(Value::as_str) {
                    let changed = {
                        let mut state = session.state.lock().unwrap();
                        let changed = state.mode != mode;
                        state.mode = mode.to_owned();
                        changed
                    };
                    if changed {
                        self.notify(
                            &session.id,
                            json!({
                                "sessionUpdate": "config_option_update",
                                "configOptions": session.config_options(),
                            }),
                        );
                    }
                }
            }
            "stream_event" if !nested => {
                let event = message.get("event").cloned().unwrap_or(Value::Null);
                let updates = session
                    .state
                    .lock()
                    .unwrap()
                    .translator
                    .stream_event(&event);
                for update in updates {
                    self.notify(&session.id, update);
                }
            }
            "assistant" if nested => {
                let parent = message["parent_tool_use_id"].as_str().unwrap_or_default();
                let mut state = session.state.lock().unwrap();
                state.tasks.nested(parent, &message["message"]);
            }
            "assistant" | "user" if !nested => {
                let Some(content) = message.get("message") else {
                    return;
                };
                if kind == "assistant"
                    && let Some(uuid) = message.get("uuid").and_then(Value::as_str)
                {
                    let mut state = session.state.lock().unwrap();
                    state.last_assistant = Some(uuid.to_owned());
                    state.refused |= message["error"] == "rate_limit";
                }
                let updates = {
                    let mut state = session.state.lock().unwrap();
                    if kind == "assistant" {
                        state.translator.assistant(content)
                    } else {
                        state.translator.user(content, false)
                    }
                };
                for update in updates {
                    self.notify(&session.id, update);
                }
            }
            "result" => {
                let (own_turn, prompt, cancelled, limited) = {
                    let mut state = session.state.lock().unwrap();
                    // Requests can go on past a limit, as with credits: only one that ended
                    // the turn counts.
                    let refused = std::mem::take(&mut state.refused);
                    let limited = (message["is_error"] == true
                        && (refused || state.limit.is_some()))
                    .then(|| json!({"resetsAt": state.limit.flatten()}));
                    state.translator.streaming = None;
                    let own_turn = std::mem::take(&mut state.own_turn);
                    let cancelled = std::mem::take(&mut state.cancelled);
                    if cancelled {
                        state.urgent.clear();
                    }
                    if !own_turn && !state.urgent.is_empty() {
                        // An urgent message ended this turn and gets the next one.
                        state.handing_over = true;
                        return;
                    }
                    if own_turn {
                        // A message sent meanwhile gets a turn of its own, or was
                        // answered in this one: `claude` going idle tells.
                        state.maybe_answered = state.prompt.is_some();
                        (true, None, cancelled, limited)
                    } else {
                        (false, state.prompt.take(), cancelled, limited)
                    }
                };
                if own_turn {
                    let mut update = json!({"sessionUpdate": "own_turn", "running": false});
                    if let Some(limit) = &limited {
                        update["usageLimit"] = limit.clone();
                    }
                    self.notify(&session.id, update);
                }
                match (prompt, limited) {
                    (Some(prompt), Some(limit)) if !cancelled => self.write(&json!({
                        "jsonrpc": "2.0", "id": prompt,
                        "error": {"code": -32000, "message": "usage limit reached",
                                  "data": {"usageLimit": limit}}
                    })),
                    (Some(prompt), _) => {
                        let reason = if cancelled { "cancelled" } else { "end_turn" };
                        self.respond(&prompt, json!({"stopReason": reason}));
                    }
                    (None, _) => {}
                }
                self.report_usage(session);
            }
            _ => {}
        }
    }

    /// Follows from a `system` message which turns `claude` takes by itself, and what
    /// runs in the background.
    fn turns_and_tasks(self: &Arc<Self>, session: &Arc<Session>, message: &Value) {
        let subtype = message["subtype"].as_str().unwrap_or_default();
        let mut state = session.state.lock().unwrap();
        if subtype == "init" {
            let offers = |name: &str| {
                message["capabilities"]
                    .as_array()
                    .is_some_and(|offers| offers.iter().any(|offer| offer == name))
            };
            state.takes_urgent = offers("msg_lifecycle_v1") && offers("interrupt_send_now_v1");
            // Each turn begins with one.
            state.maybe_answered = false;
            if state.prompt.is_none() && !state.own_turn {
                state.own_turn = true;
                drop(state);
                self.notify(
                    &session.id,
                    json!({"sessionUpdate": "own_turn", "running": true}),
                );
            }
            return;
        }
        if subtype == "session_state_changed" && message["state"] == "idle" && state.maybe_answered
        {
            drop(state);
            let (server, session) = (self.clone(), session.clone());
            std::thread::spawn(move || {
                std::thread::sleep(PICKUP_TIME);
                let prompt = {
                    let mut state = session.state.lock().unwrap();
                    std::mem::take(&mut state.maybe_answered)
                        .then(|| state.prompt.take())
                        .flatten()
                };
                if let Some(prompt) = prompt {
                    server.respond(&prompt, json!({"stopReason": "end_turn"}));
                }
            });
            return;
        }
        if !state.tasks.system(message) {
            return;
        }
        let update = state.tasks.update();
        drop(state);
        self.notify(&session.id, update);
        if subtype == "task_notification"
            && let Some(task) = message["task_id"].as_str()
        {
            let (session, task) = (session.clone(), task.to_owned());
            std::thread::spawn(move || {
                if let Ok(output) = session.task_output(&task) {
                    session
                        .state
                        .lock()
                        .unwrap()
                        .tasks
                        .keep_output(&task, &output);
                }
            });
        }
    }

    /// `claude` asks something: whether a tool may run.
    fn control_request(&self, session: &Arc<Session>, message: &Value) {
        let request_id = message
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let request = message.get("request").unwrap_or(&Value::Null);
        if request.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
            let _ = session.send(&json!({
                "type": "control_response",
                "response": {"subtype": "error", "request_id": request_id,
                             "error": "not supported by Mansio"}
            }));
            return;
        }
        let name = request
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let input = request.get("input").cloned().unwrap_or(Value::Null);
        let (title, kind) = translate::describe(name, &input);
        let title = request
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(title);
        let suggestions = request
            .get("permission_suggestions")
            .cloned()
            .unwrap_or(Value::Null);
        let mut options = vec![json!({"optionId": "allow", "name": "Allow", "kind": "allow_once"})];
        if suggestions.as_array().is_some_and(|s| !s.is_empty()) {
            options.push(
                json!({"optionId": "always", "name": "Always allow", "kind": "allow_always"}),
            );
        }
        options.push(json!({"optionId": "deny", "name": "Deny", "kind": "reject_once"}));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.permissions.lock().unwrap().insert(
            id,
            Permission {
                session: session.clone(),
                request_id,
                input: input.clone(),
                suggestions,
            },
        );
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/request_permission",
            "params": {
                "sessionId": session.id,
                "toolCall": {
                    "toolCallId": request.get("tool_use_id").and_then(Value::as_str).unwrap_or_default(),
                    "title": title,
                    "kind": kind,
                    "rawInput": input,
                },
                "options": options,
            }
        }));
    }
}

fn session_file(session_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    replay::find(&home, session_id)
}

/// A session's history as its file holds it, or nothing if there is no file yet.
fn read_replay(session_id: &str) -> replay::Replay {
    session_file(session_id)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| replay::updates(&replay::branch(&text)))
        .unwrap_or_default()
}

/// A time that may be in milliseconds, in seconds.
fn seconds(time: i64) -> i64 {
    if time > 100_000_000_000 {
        time / 1000
    } else {
        time
    }
}

/// The content of the user's message, from an ACP prompt. `claude` reads files the text
/// mentions (`@path`) itself, but only in a message that is plain text: one with images
/// is a list of blocks, and there the files the prompt embeds go in as text blocks.
fn user_content(prompt: Option<&Value>) -> Value {
    let blocks = prompt
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let kind = |block: &Value| {
        block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let text = blocks
        .iter()
        .filter(|block| kind(block) == "text")
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let images: Vec<Value> = blocks
        .iter()
        .filter(|block| kind(block) == "image")
        .filter_map(|block| {
            let data = block.get("data").and_then(Value::as_str)?;
            let media_type = block.get("mimeType").and_then(Value::as_str)?;
            Some(json!({
                "type": "image",
                "source": {"type": "base64", "media_type": media_type, "data": data}
            }))
        })
        .collect();
    if images.is_empty() {
        return json!(text);
    }
    let mut content = vec![json!({"type": "text", "text": text})];
    for block in blocks.iter().filter(|block| kind(block) == "resource") {
        let resource = &block["resource"];
        let (Some(uri), Some(body)) = (
            resource.get("uri").and_then(Value::as_str),
            resource.get("text").and_then(Value::as_str),
        ) else {
            continue;
        };
        let path = uri.strip_prefix("file://").unwrap_or(uri);
        content.push(json!({
            "type": "text",
            "text": format!("{}{path}\">\n{body}\n</file>", translate::FILE_PREFIX)
        }));
    }
    content.extend(images);
    Value::Array(content)
}

/// A readable name for a model ID, such as "Haiku 5.5", from `claude`'s model list:
/// a display name or description that carries a version number, else the ID.
fn model_name(models: &[Value], id: &str) -> String {
    let versioned = |text: &&str| text.chars().any(|c| c.is_ascii_digit());
    let matching = models.iter().filter(|model| {
        model.get("value").and_then(Value::as_str) != Some("default")
            && (model.get("value").and_then(Value::as_str) == Some(id)
                || model.get("resolvedModel").and_then(Value::as_str) == Some(id))
    });
    let mut from_description = None;
    for model in matching {
        if let Some(name) = model
            .get("displayName")
            .and_then(Value::as_str)
            .filter(versioned)
        {
            return name.to_owned();
        }
        from_description = from_description.or_else(|| {
            model
                .get("description")
                .and_then(Value::as_str)
                .and_then(|text| text.split(" · ").next())
                .filter(versioned)
        });
    }
    from_description.unwrap_or(id).to_owned()
}

/// The value in `claude`'s list for a model given as an alias or an ID.
fn listed(models: &[Value], id: &str) -> Option<String> {
    let named = |key: &str| {
        models.iter().find(|model| {
            model["value"] != "default" && model.get(key).and_then(Value::as_str) == Some(id)
        })
    };
    named("value")
        .or_else(|| named("resolvedModel"))
        .and_then(|model| model["value"].as_str())
        .map(str::to_owned)
}

/// The family and version in a model ID: `claude-opus-5-6` is `("opus", [5, 6])`.
fn family(id: &str) -> Option<(&str, Vec<u32>)> {
    let id = id.split('[').next()?.strip_prefix("claude-")?;
    let (family, version) = id.split_once('-')?;
    let version = version
        .split('-')
        // Not the date some IDs end with.
        .filter(|part| part.len() < 4)
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<u32>>>()?;
    Some((family, version))
}

/// The model choices: the newest of each family first, the others marked to go under
/// "More models". `claude`'s "default" entry stands for one of them and is left out.
fn model_choices(state: &State) -> Vec<Value> {
    let mut newest: HashMap<&str, (Vec<u32>, usize)> = HashMap::new();
    let mut entries = Vec::new();
    for (index, model) in state.models.iter().enumerate() {
        let Some(value) = model["value"].as_str().filter(|value| *value != "default") else {
            continue;
        };
        let id = model["resolvedModel"].as_str().unwrap_or(value);
        let family = family(id);
        if let Some((family, version)) = &family
            && newest
                .get(family)
                .is_none_or(|(newest, _)| version > newest)
        {
            newest.insert(*family, (version.clone(), index));
        }
        entries.push((index, value, id, family));
    }
    let mut choices: Vec<(usize, Value)> = entries
        .into_iter()
        .map(|(index, value, id, family)| {
            let main = family
                .as_ref()
                .is_none_or(|(family, _)| newest[family].1 == index);
            let place = match family {
                Some((family, _)) if main => FAMILIES
                    .iter()
                    .position(|name| *name == family)
                    .unwrap_or(FAMILIES.len()),
                _ if main => FAMILIES.len(),
                _ => FAMILIES.len() + 1,
            };
            let mut choice = json!({"value": value, "name": model_name(&state.models, id)});
            if !main {
                choice["_meta"] = json!({"more": true});
            }
            (place, choice)
        })
        .collect();
    choices.sort_by_key(|(place, _)| *place);
    if choices.is_empty() {
        return vec![json!({"value": state.model, "name": state.model})];
    }
    choices.into_iter().map(|(_, choice)| choice).collect()
}

/// The efforts the chosen model offers, or none when it has no such setting.
fn effort_levels(state: &State) -> Vec<Value> {
    let levels = state
        .models
        .iter()
        .find(|model| model.get("value").and_then(Value::as_str) == Some(&state.model))
        .and_then(|model| model.get("supportedEffortLevels"))
        .and_then(Value::as_array);
    let Some(levels) = levels.filter(|levels| !levels.is_empty()) else {
        return Vec::new();
    };
    levels
        .iter()
        .filter_map(Value::as_str)
        .map(|level| {
            let name = match level {
                "low" => "Low effort",
                "medium" => "Medium effort",
                "high" => "High effort",
                "xhigh" => "Extra high effort",
                "max" => "Max effort",
                other => other,
            };
            json!({"value": level, "name": name})
        })
        .collect()
}

/// How a session's `claude` starts.
enum Start {
    New,
    Resume,
    /// Resumes with the history up to and including this assistant record.
    ResumeAt(String),
    /// A copy of another session, up to an assistant record or whole.
    Fork {
        from: String,
        at: Option<String>,
    },
}

/// What a session's new `claude` takes over from the one before.
#[derive(Default)]
struct Carry {
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    cursors: HashMap<String, String>,
    last_assistant: Option<String>,
}

impl Carry {
    fn from(session: &Session) -> Self {
        let state = session.state.lock().unwrap();
        Self {
            model: Some(state.model.clone()),
            mode: Some(state.mode.clone()),
            effort: Some(state.effort.clone()),
            cursors: state.cursors.clone(),
            last_assistant: state.last_assistant.clone(),
        }
    }
}

impl Session {
    /// Starts `claude` and waits until it is ready. The caller registers the session.
    fn start(
        server: &Arc<Server>,
        id: &str,
        cwd: &Path,
        start: Start,
        carry: Carry,
    ) -> Result<Arc<Self>, String> {
        // Mansio names the program, unless it is one on the PATH.
        let program = std::env::var_os("MANSIO_CLAUDE").unwrap_or_else(|| "claude".into());
        let mut command = Command::new(program);
        command.args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--permission-prompt-tool=stdio",
            "--include-partial-messages",
            // Only lets the mode picker offer "Bypass permissions", which `claude` refuses
            // to switch to otherwise; the session still starts asking.
            "--allow-dangerously-skip-permissions",
        ]);
        match &start {
            Start::New => {
                command.arg(format!("--session-id={id}"));
            }
            Start::Resume => {
                command.arg(format!("--resume={id}"));
            }
            Start::ResumeAt(at) => {
                command.args([
                    format!("--resume={id}"),
                    format!("--resume-session-at={at}"),
                ]);
            }
            Start::Fork { from, at } => {
                command.arg(format!("--resume={from}"));
                if let Some(at) = at {
                    command.arg(format!("--resume-session-at={at}"));
                }
                command.args(["--fork-session".to_owned(), format!("--session-id={id}")]);
            }
        }
        let model = carry.model.unwrap_or_else(|| DEFAULT_MODEL.to_owned());
        let effort = carry.effort.unwrap_or_else(|| DEFAULT_EFFORT.to_owned());
        command.args([format!("--model={model}"), format!("--effort={effort}")]);
        if let Some(mode) = carry.mode.as_deref().filter(|mode| *mode != "default") {
            command.arg(format!("--permission-mode={mode}"));
        }
        command
            .current_dir(cwd)
            .env_remove("CLAUDECODE")
            // So that it says when it goes idle.
            .env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not start claude: {error}"))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let session = Arc::new(Self {
            id: id.to_owned(),
            cwd: cwd.to_owned(),
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            state: Mutex::new(State {
                model,
                mode: carry.mode.unwrap_or_else(|| "default".to_owned()),
                effort,
                cursors: carry.cursors,
                last_assistant: carry.last_assistant,
                ..State::default()
            }),
            controls: Mutex::default(),
            next_control: AtomicU64::new(0),
            commands: Mutex::default(),
        });
        {
            let session = session.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("claude: {line}");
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
                        server.from_claude(&session, message);
                    }
                }
                session.ended(&server);
            });
        }
        let answer = session.control(json!({"subtype": "initialize", "hooks": null}), true);
        match answer {
            Ok(answer) => {
                let mut state = session.state.lock().unwrap();
                state.models = answer
                    .get("models")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if let Some(mode) = answer
                    .get("current_permission_mode")
                    .and_then(Value::as_str)
                {
                    state.mode = mode.to_owned();
                }
                // Name the model as the list does. One the account or this `claude` does
                // not offer (any more) gives way to the default.
                let known = listed(&state.models, &state.model);
                let other = known.is_none().then(|| {
                    listed(&state.models, DEFAULT_MODEL).or_else(|| {
                        let default = state.models.iter().find(|m| m["value"] == "default")?;
                        listed(&state.models, default["resolvedModel"].as_str()?)
                    })
                });
                let other = other.flatten();
                if let Some(model) = known.or_else(|| other.clone()) {
                    state.model = model;
                }
                drop(state);
                if let Some(model) = other {
                    session.control(json!({"subtype": "set_model", "model": model}), true)?;
                }
                session.initialized(answer);
                Ok(session)
            }
            Err(error) => {
                session.close();
                Err(error)
            }
        }
    }

    fn initialized(&self, answer: Value) {
        let commands: Vec<Value> = answer
            .get("commands")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|command| {
                Some(json!({
                    "name": command.get("name")?.as_str()?,
                    "description": command.get("description").and_then(Value::as_str).unwrap_or_default(),
                }))
            })
            .collect();
        *self.commands.lock().unwrap() = commands;
    }

    fn commands_update(&self) -> Value {
        json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": *self.commands.lock().unwrap(),
        })
    }

    fn config_options(&self) -> Value {
        let state = self.state.lock().unwrap();
        let models = model_choices(&state);
        let modes = [
            ("default", "Ask before acting"),
            ("acceptEdits", "Accept edits"),
            ("auto", "Auto"),
            ("plan", "Plan"),
            ("bypassPermissions", "Bypass permissions"),
        ];
        let efforts = effort_levels(&state);
        json!([
            {
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": state.model, "options": models
            },
            {
                "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                "currentValue": state.effort, "options": efforts
            },
            {
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": state.mode,
                "options": modes.iter().map(|(value, name)| json!({"value": value, "name": name})).collect::<Vec<_>>()
            }
        ])
    }

    fn send(&self, message: &Value) -> std::io::Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        writeln!(stdin, "{message}")?;
        stdin.flush()
    }

    /// Sends a control request; with `wait`, returns its answer.
    /// What a background command printed so far.
    fn task_output(&self, task: &str) -> Result<String, String> {
        let request = json!({"subtype": "get_task_output", "task_id": task});
        let answer = self.control(request, true)?;
        Ok(answer["output"].as_str().unwrap_or_default().to_owned())
    }

    fn control(&self, request: Value, wait: bool) -> Result<Value, String> {
        if wait {
            return self.control_within(request, CONTROL_TIMEOUT);
        }
        self.send_control(request, None).map(|_| Value::Null)
    }

    /// Sends a control request, and its answer to `answer`; returns its ID.
    fn send_control(
        &self,
        request: Value,
        answer: Option<mpsc::Sender<Result<Value, String>>>,
    ) -> Result<String, String> {
        let number = self.next_control.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = format!(
            "req_{number}_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        if let Some(answer) = answer {
            self.controls
                .lock()
                .unwrap()
                .insert(request_id.clone(), answer);
        }
        self.send(
            &json!({"type": "control_request", "request_id": request_id, "request": request}),
        )
        .map_err(|_| self.stopped_message())?;
        Ok(request_id)
    }

    /// Asks `claude` something and waits for the answer, for `limit` at most.
    fn control_within(&self, request: Value, limit: Duration) -> Result<Value, String> {
        let (sender, receiver) = mpsc::channel();
        let request_id = self.send_control(request, Some(sender))?;
        match receiver.recv_timeout(limit) {
            Ok(result) => result,
            Err(_) => {
                self.controls.lock().unwrap().remove(&request_id);
                Err(if self.state.lock().unwrap().closed {
                    self.stopped_message()
                } else {
                    "claude did not answer".to_owned()
                })
            }
        }
    }

    fn stopped_message(&self) -> String {
        let state = self.state.lock().unwrap();
        let tail: Vec<&str> = state.stderr.iter().map(String::as_str).collect();
        if tail.is_empty() {
            "claude stopped".to_owned()
        } else {
            format!("claude stopped: {}", tail.join("\n"))
        }
    }

    /// `claude` ended: answer what waits on it.
    fn ended(self: &Arc<Self>, server: &Server) {
        let prompt = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state.prompt.take()
        };
        self.controls.lock().unwrap().clear();
        if let Some(prompt) = prompt {
            server.fail(&prompt, &self.stopped_message());
        }
        // A rewind replaces the session's `claude`; only forget this one.
        let mut sessions = server.sessions.lock().unwrap();
        if sessions
            .get(&self.id)
            .is_some_and(|session| Arc::ptr_eq(session, self))
        {
            sessions.remove(&self.id);
            drop(sessions);
            // Nobody asked for this: the chat has to know.
            server.notify(
                &self.id,
                json!({"sessionUpdate": "session_closed", "message": self.stopped_message()}),
            );
        }
    }

    fn close(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{State, effort_levels, translate, user_content};
    use serde_json::json;

    #[test]
    fn offers_the_efforts_of_the_chosen_model() {
        let mut state = State {
            model: "opus".to_owned(),
            models: vec![
                json!({"value": "opus", "supportedEffortLevels": ["low", "max"]}),
                json!({"value": "old"}),
            ],
            ..State::default()
        };
        let values: Vec<_> = effort_levels(&state)
            .iter()
            .map(|level| level["value"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(values, ["low", "max"]);
        state.model = "old".to_owned();
        assert!(effort_levels(&state).is_empty());
    }

    #[test]
    fn puts_the_newest_of_each_family_first() {
        // As `claude` 2.1.352 lists them: its aliases are older than one it adds.
        let state = State {
            models: vec![
                json!({"value": "default", "resolvedModel": "claude-opus-5-5"}),
                json!({"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"}),
                json!({"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"}),
                json!({"value": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5"}),
                json!({"value": "claude-opus-5-6", "displayName": "Opus 5.6"}),
                json!({"value": "claude-opus-5", "displayName": "Opus 5"}),
            ],
            ..State::default()
        };
        let choices: Vec<_> = super::model_choices(&state)
            .iter()
            .map(|choice| {
                let more = choice["_meta"]["more"] == true;
                (choice["name"].as_str().unwrap().to_owned(), more)
            })
            .collect();
        let expected = [
            ("Opus 5.6", false),
            ("Haiku 5.5", false),
            ("Opus 5.5", true),
            ("Haiku 4.5", true),
            ("Opus 5", true),
        ];
        assert_eq!(
            choices,
            expected.map(|(name, more)| (name.to_owned(), more))
        );
        assert_eq!(
            super::listed(&state.models, "claude-opus-5-5").as_deref(),
            Some("opus")
        );
        assert_eq!(super::listed(&state.models, "claude-opus-4"), None);
    }

    #[test]
    fn sends_images_with_the_files_the_prompt_embeds() {
        let text = json!([{"type": "text", "text": "@a.txt look"}]);
        assert_eq!(user_content(Some(&text)), json!("@a.txt look"));
        let prompt = json!([
            {"type": "text", "text": "@a.txt look"},
            {"type": "resource", "resource": {"uri": "file:///p/a.txt", "text": "hi"}},
            {"type": "image", "mimeType": "image/png", "data": "AAA"}
        ]);
        let content = user_content(Some(&prompt));
        assert_eq!(content[0]["text"], "@a.txt look");
        assert_eq!(content[1]["text"], "<file path=\"/p/a.txt\">\nhi\n</file>");
        assert_eq!(content[2]["source"]["media_type"], "image/png");
        assert!(translate::user_text(content[1]["text"].as_str().unwrap()).is_none());
    }

    #[test]
    fn names_the_model_in_use() {
        let models = [
            json!({"value": "default", "displayName": "Default (recommended)", "resolvedModel": "claude-opus-5-5", "description": "Use the default model (currently Opus 5.5)"}),
            json!({"value": "haiku", "displayName": "Haiku", "resolvedModel": "claude-haiku-5-5", "description": "Haiku 5.5 · Fastest for quick answers"}),
            json!({"value": "claude-haiku-5-5", "displayName": "Haiku", "description": "Fastest for quick answers"}),
            json!({"value": "claude-opus-5", "displayName": "Opus 5", "description": "Older"}),
        ];
        assert_eq!(super::model_name(&models, "claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(super::model_name(&models, "claude-opus-5"), "Opus 5");
        assert_eq!(super::model_name(&models, "claude-x-1"), "claude-x-1");
    }
}
