//! Stands between the chat view and a running agy.
//!
//! The chat view speaks the Agent Client Protocol at the other end of a socket. All that
//! happens here happens on one thread, step by step: what the chat asks for is done in
//! agy's interface, and between that agy's record, state and screen are looked at for
//! anything new.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli::{self, Cli, Problem, letters, wait};
use crate::models::{Model, Models};
use crate::record::{Database, Place, Step, Transcript, What, without_mode};
use crate::rewind::{self, Target};
use crate::screen::{self, Approval, Dialog};
use crate::state::State;
use crate::updates::{Translator, history};

/// How often agy is looked at while it works, and while it does not.
const WATCHES: Duration = Duration::from_millis(100);
const RESTS: Duration = Duration::from_millis(300);
/// How long agy may take to begin or open the conversation.
const OPENS_IN: Duration = Duration::from_secs(40);
/// How long nothing may run before a turn counts as over.
const ENDS_AFTER: Duration = Duration::from_millis(300);
/// The same for a command, which may take a moment to do something.
const COMMAND_ENDS_AFTER: Duration = Duration::from_millis(1200);
/// The same when agy did not record the message, whatever the reason.
const GIVES_UP_AFTER: Duration = Duration::from_secs(5);
/// How long the interface may show something that is not understood.
const UNCLEAR_FOR: Duration = Duration::from_millis(1500);
/// How long the record may be shorter than what was shown, before the user must have gone
/// back in agy's own interface.
const SHORTER_FOR: Duration = Duration::from_secs(1);
/// How long agy may count no background task before those shown must have ended.
const NO_TASKS_AFTER: Duration = Duration::from_secs(3);
/// How long an answered question may stay on the screen.
const CLOSES_IN: Duration = Duration::from_millis(1500);
/// How long the mode or the model may take to change.
const CHANGES_IN: Duration = Duration::from_millis(1500);
/// How long the messages may take to go once the list of them has closed.
const REMOVES_IN: Duration = Duration::from_secs(6);

/// The answer that shows agy's own interface instead.
const SHOW_CLI: &str = "cli";
const SKIP: &str = "skip";
const APPROVE: &str = "approve";
const REFUSE: &str = "refuse";

pub struct Setup {
    pub cli: Arc<dyn Cli>,
    /// Where agy reports its state; see [`crate::reporting_args`].
    pub state_file: PathBuf,
    /// Whether agy was started to go on with a conversation, not to begin one.
    pub resumes: bool,
    /// agy's data, `~/.gemini`.
    pub data: PathBuf,
    /// Where pictures from messages are put for agy to read. Without spaces, as agy takes a
    /// path that has some for text.
    pub pictures: PathBuf,
    pub models: Arc<Models>,
}

/// Serves one chat view at the other end of `socket`, until either side is gone.
pub fn serve(setup: Setup, socket: UnixStream) -> std::io::Result<()> {
    let (sender, messages) = channel();
    let reader = socket.try_clone()?;
    std::thread::Builder::new()
        .name("agy-messages".into())
        .spawn(move || {
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str::<Value>(&line)
                    && sender.send(message).is_err()
                {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name("agy-bridge".into())
        .spawn(move || {
            Bridge {
                setup,
                out: socket,
                session: None,
                next_request: 1,
            }
            .run(&messages)
        })?;
    Ok(())
}

struct Bridge {
    setup: Setup,
    out: UnixStream,
    session: Option<Session>,
    next_request: u64,
}

/// The conversation agy has open.
struct Session {
    /// What the chat calls it.
    id: String,
    /// What agy calls it. Empty until the first message of a new conversation.
    conversation: String,
    place: Place,
    transcript: Transcript,
    database: Database,
    translator: Translator,
    state: State,
    /// Messages of the chat that agy has not recorded yet.
    sent: VecDeque<String>,
    /// The message being answered.
    prompt: Option<Prompt>,
    /// agy works without a message from the chat.
    own_turn: bool,
    /// What the screen says about a used up limit is from before this turn. An old
    /// conversation that ended that way says so again when it is opened.
    old_limit: bool,
    /// Since when nothing runs.
    quiet: Option<Instant>,
    /// Since when agy counts no background tasks.
    idle_since: Option<Instant>,
    /// Since when the record is shorter than what was shown.
    shorter: Option<Instant>,
    /// What agy asks, as last seen, and since when.
    seen: Option<(Question, Instant)>,
    /// What the chat was asked, and the request's ID.
    asked: Option<(Question, u64)>,
    /// Chosen while agy worked, to be set once it does not.
    wanted: Option<Model>,
    /// The model agy uses.
    model: Option<Model>,
    /// What the chat was last told.
    told: Told,
}

struct Prompt {
    request: Value,
    cancelled: bool,
    command: bool,
    sent: Instant,
}

#[derive(Default)]
struct Told {
    settings: Vec<Value>,
    tasks: Vec<Value>,
    usage: Value,
    title: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Question {
    Dialog(Dialog),
    Approval(Approval),
    /// agy waits for something, but the screen does not tell for what.
    Unclear,
}

impl Bridge {
    fn run(mut self, messages: &Receiver<Value>) {
        loop {
            let works = self.session.as_ref().is_some_and(Session::works);
            match messages.recv_timeout(if works { WATCHES } else { RESTS }) {
                Ok(message) => self.handle(&message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.look();
            if self.setup.cli.has_exited() {
                break;
            }
        }
        let _ = self.out.shutdown(Shutdown::Both);
    }

    fn cli(&self) -> &dyn Cli {
        &*self.setup.cli
    }

    fn write(&self, message: &Value) {
        let mut line = message.to_string();
        line.push('\n');
        if let Err(error) = (&self.out).write_all(line.as_bytes()) {
            log::debug!("agy bridge: {error}");
        }
    }

    fn respond(&self, request: &Value, result: Value) {
        self.write(&json!({"jsonrpc": "2.0", "id": request, "result": result}));
    }

    fn fail(&self, request: &Value, problem: Problem) {
        log::warn!("agy: {problem:?}");
        let mut error = json!({"code": -32000, "message": problem.code()});
        if problem == Problem::Limit {
            error["data"] = json!({"usageLimit": {}});
        }
        self.write(&json!({"jsonrpc": "2.0", "id": request, "error": error}));
    }

    fn finish(&self, request: &Value, result: Result<Value, Problem>) {
        match result {
            Ok(result) => self.respond(request, result),
            Err(problem) => self.fail(request, problem),
        }
    }

    fn notify(&self, session: &str, update: &Value) {
        self.write(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}
        }));
    }

    // ----- What the chat asks for -------------------------------------------------------

    fn handle(&mut self, message: &Value) {
        let params = &message["params"];
        let request = &message["id"];
        match message["method"].as_str() {
            Some("initialize") => self.respond(
                request,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "promptCapabilities": {"image": true},
                        "sessionCapabilities": {"fork": {}},
                    },
                    "agentInfo": {"name": "mansio-agy", "version": env!("CARGO_PKG_VERSION")}
                }),
            ),
            // Which conversation it is was settled when agy was started.
            Some("session/new" | "session/load") => {
                let opened = self.open();
                self.finish(request, opened);
            }
            Some("_mansio/trust") => {
                if screen::asks_for_trust(&self.cli().screen()) {
                    self.cli().press(b"\r");
                    wait(self.cli(), CLOSES_IN, |rows| {
                        (!screen::asks_for_trust(rows)).then_some(())
                    });
                }
                self.respond(request, json!({}));
            }
            Some("_mansio/take_draft") => self.take_draft(),
            Some("session/prompt") => {
                let command = is_command(&params["prompt"]);
                let written = cli::take(self.cli());
                let said = self.say(&params["prompt"]);
                self.put_back(written);
                match said {
                    Ok(()) => {
                        if let Some(session) = &mut self.session {
                            session.quiet = None;
                            session.prompt = Some(Prompt {
                                request: request.clone(),
                                cancelled: false,
                                command,
                                sent: Instant::now(),
                            });
                        }
                    }
                    Err(problem) => self.fail(request, problem),
                }
            }
            Some("_mansio/send_now") => {
                let written = cli::take(self.cli());
                let result = self.say(&params["prompt"]).map(|()| {
                    self.send_queued();
                    json!({})
                });
                self.put_back(written);
                self.finish(request, result);
            }
            Some("session/cancel") => self.cancel(),
            Some("session/set_config_option") => {
                let text = |key: &str| params[key].as_str().unwrap_or_default();
                let result = self.set(text("configId"), text("value"));
                self.finish(request, result);
            }
            Some("_mansio/rewind") => {
                let target = Target {
                    text: params["text"].as_str().unwrap_or_default().to_owned(),
                    later: params["later"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|text| text.as_str().map(str::to_owned))
                        .collect(),
                };
                let result = self.go_back(&target);
                self.finish(request, result);
            }
            Some("_mansio/task_output") => {
                let output = self
                    .session
                    .as_ref()
                    .and_then(|session| session.place.task_log(params["taskId"].as_str()?))
                    .and_then(|path| std::fs::read(path).ok());
                self.finish(
                    request,
                    output
                        .map(|text| json!({"output": String::from_utf8_lossy(&text)}))
                        .ok_or(Problem::NoOutput),
                );
            }
            Some("session/close") => {}
            Some(_) if !request.is_null() => self.fail(request, Problem::Page),
            Some(_) => {}
            None => self.answered(message),
        }
    }

    /// Waits until agy has a conversation open, and tells all there is to know about it.
    fn open(&mut self) -> Result<Value, Problem> {
        self.session = None;
        let until = Instant::now() + OPENS_IN;
        let state = loop {
            let rows = self.cli().screen();
            if screen::asks_for_trust(&rows) {
                return Err(Problem::NotTrusted);
            }
            if let Some(state) = State::load(&self.setup.state_file) {
                // A new conversation gets its ID with the first message.
                let begins =
                    !self.setup.resumes && state.agent_state == "idle" && screen::is_ready(&rows);
                if begins || !state.conversation_id.is_empty() {
                    break state;
                }
            }
            if Instant::now() >= until || self.cli().has_exited() {
                return Err(Problem::Unknown);
            }
            std::thread::sleep(WATCHES);
        };
        self.setup.resumes = false;
        let conversation = state.conversation_id.clone();
        let begins = conversation.is_empty();
        let place = if begins {
            Place::unknown(&self.setup.data)
        } else {
            Place::new(&self.setup.data, &conversation).ok_or(Problem::Unknown)?
        };
        let mut transcript = Transcript::new(place.clone());
        let mut database = Database::new(place.clone());
        let steps = transcript.read();
        let count = database.len();
        let (translator, updates) = history(&steps, count);
        let model = self.setup.models.named(&state.model.display_name);
        let mut session = Session {
            id: if begins {
                uuid::Uuid::new_v4().to_string()
            } else {
                conversation.clone()
            },
            conversation,
            place,
            transcript,
            database,
            translator,
            state,
            sent: VecDeque::new(),
            prompt: None,
            own_turn: false,
            old_limit: true,
            quiet: Some(Instant::now()),
            idle_since: None,
            shorter: None,
            seen: None,
            asked: None,
            wanted: None,
            model,
            told: Told::default(),
        };
        session.told.settings = session.settings(&self.setup.models);
        let mut result = json!({
            "sessionId": session.id,
            "configOptions": session.told.settings
        });
        // A few old conversations have no transcript. The chat keeps its own copy then.
        if !steps.is_empty() || count.unwrap_or(0) == 0 {
            result["_meta"] = json!({"mansio": {"history": updates, "begins": begins}});
        }
        self.session = Some(session);
        Ok(result)
    }

    /// Types a message with its pictures and sends it.
    fn say(&mut self, blocks: &Value) -> Result<(), Problem> {
        let cli = self.cli();
        let rows = cli.screen();
        if self.session.is_none() {
            return Err(Problem::Unknown);
        }
        if screen::dialog(&rows).is_some() || screen::asks_for_trust(&rows) {
            return Err(Problem::Asks);
        }
        let blocks = blocks.as_array().map_or(&[][..], Vec::as_slice);
        let text = blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let pictures: Vec<PathBuf> = blocks
            .iter()
            .filter(|block| block["type"] == "image")
            .filter_map(|block| save_picture(&self.setup.pictures, block))
            .collect();
        cli::send(cli, &text, &pictures)?;
        if let Some(session) = &mut self.session {
            session.sent.push_back(text);
        }
        Ok(())
    }

    /// Moves what the user has written in agy's composer to the chat's.
    fn take_draft(&self) {
        if let Some(text) = cli::take(self.cli()) {
            self.notify_session(&json!({"sessionUpdate": "draft", "text": text}));
        }
    }

    /// Gives back what the user was writing in agy's composer when the chat needed it.
    fn put_back(&self, written: Option<String>) {
        let Some(text) = written else { return };
        let is_empty = cli::clear(self.cli()).is_ok();
        if !(is_empty && self.cli().paste(&text)) {
            self.notify_session(&json!({"sessionUpdate": "draft", "text": text}));
        }
    }

    /// Has agy take a message that waits for the end of the turn into the turn.
    fn send_queued(&self) {
        let waits = |rows: &[String]| {
            let waits = rows
                .iter()
                .any(|row| row.contains("(alt+m to send immediately)"));
            (waits && screen::dialog(rows).is_none()).then_some(())
        };
        // Without the note the message was taken at once, or the user has other keys.
        if wait(self.cli(), Duration::from_millis(800), waits).is_some() {
            self.cli().press(b"\x1bm");
        }
    }

    /// Stops the turn, as Esc does.
    fn cancel(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        if let Some(prompt) = &mut session.prompt {
            prompt.cancelled = true;
        }
        let stoppable = |rows: &[String]| {
            (screen::is_busy(rows) && screen::composer(rows).is_some()).then_some(())
        };
        if wait(self.cli(), Duration::from_millis(600), stoppable).is_some() {
            self.cli().press(b"\x1b");
        }
    }

    fn set(&mut self, setting: &str, value: &str) -> Result<Value, Problem> {
        let models = self.setup.models.clone();
        if setting == "mode" {
            self.set_mode(value)?;
        } else {
            let session = self.session.as_mut().ok_or(Problem::Unknown)?;
            let current = session.wanted.as_ref().or(session.model.as_ref());
            let model = models
                .changed(current, setting, value)
                .ok_or(Problem::NotChanged)?;
            session.wanted = Some(model);
            if !session.works() {
                self.set_model()?;
            }
        }
        let session = self.session.as_mut().ok_or(Problem::Unknown)?;
        session.told.settings = session.settings(&models);
        Ok(json!({"configOptions": session.told.settings}))
    }

    /// Presses Shift+Tab until agy is in the mode.
    fn set_mode(&mut self, mode: &str) -> Result<(), Problem> {
        let load = |bridge: &Self| State::load(&bridge.setup.state_file).unwrap_or_default();
        cli::close_offers(self.cli())?;
        let mut state = load(self);
        for _ in 0..5 {
            if state.mode() == mode {
                if let Some(session) = &mut self.session {
                    session.state = state;
                }
                return Ok(());
            }
            if screen::composer(&self.cli().screen()).is_none() {
                return Err(Problem::Asks);
            }
            self.cli().press(b"\x1b[Z");
            let before = state.mode().to_owned();
            let until = Instant::now() + CHANGES_IN;
            loop {
                std::thread::sleep(Duration::from_millis(40));
                state = load(self);
                if state.mode() != before {
                    break;
                }
                if Instant::now() >= until {
                    return Err(Problem::NotChanged);
                }
            }
        }
        Err(Problem::NotChanged)
    }

    /// Changes to the model that was chosen.
    fn set_model(&mut self) -> Result<(), Problem> {
        let Some(model) = self
            .session
            .as_mut()
            .and_then(|session| session.wanted.take())
        else {
            return Ok(());
        };
        if self
            .session
            .as_ref()
            .and_then(|session| session.model.as_ref())
            == Some(&model)
        {
            return Ok(());
        }
        cli::send(self.cli(), &format!("/model {}", model.id), &[])?;
        let until = Instant::now() + CHANGES_IN * 2;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(state) = State::load(&self.setup.state_file)
                && self.setup.models.named(&state.model.display_name).as_ref() == Some(&model)
            {
                if let Some(session) = &mut self.session {
                    session.model = Some(model);
                    session.state = state;
                }
                return Ok(());
            }
        }
        Err(Problem::NotChanged)
    }

    fn go_back(&mut self, target: &Target) -> Result<Value, Problem> {
        if self.session.as_ref().ok_or(Problem::Unknown)?.works() {
            return Err(Problem::Busy);
        }
        self.take_draft();
        let session = self.session.as_mut().ok_or(Problem::Unknown)?;
        let cli = &*self.setup.cli;
        cli::clear(cli)?;
        let before = session.database.len();
        let result = rewind::choose(cli, target);
        if result.is_ok() {
            // The list closes at once; the messages are removed a little later.
            let until = Instant::now() + REMOVES_IN;
            while before.is_some() && session.database.len() >= before {
                if Instant::now() >= until {
                    return Err(Problem::NotRemoved);
                }
                std::thread::sleep(WATCHES);
            }
            if let Some(count) = session.database.len() {
                session.translator.next = count;
            }
            session.shorter = None;
        }
        // agy puts the message into its composer, and the chat has it in its own.
        let _ = cli::clear(cli);
        result.map(|_| json!({}))
    }

    // ----- What agy asks ----------------------------------------------------------------

    fn ask(&mut self, question: Question) {
        self.withdraw();
        let request = self.next_request;
        self.next_request += 1;
        let Some(session) = &mut self.session else {
            return;
        };
        let (tool_call, options) = put(&question, &session.translator, request);
        let message = json!({
            "jsonrpc": "2.0", "id": request, "method": "session/request_permission",
            "params": {"sessionId": session.id, "toolCall": tool_call, "options": options}
        });
        session.asked = Some((question, request));
        self.write(&message);
    }

    /// Tells the chat that its question is answered already.
    fn withdraw(&mut self) {
        if let Some(session) = &mut self.session
            && let Some((_, request)) = session.asked.take()
        {
            let message = json!({
                "jsonrpc": "2.0", "method": "$/cancel_request",
                "params": {"sessionId": session.id, "requestId": request}
            });
            self.write(&message);
        }
    }

    /// The user answered in the chat.
    fn answered(&mut self, message: &Value) {
        let Some(session) = &mut self.session else {
            return;
        };
        let question = match session.asked.take() {
            Some((question, request)) if message["id"] == request => question,
            // An answer to one that was withdrawn meanwhile.
            other => {
                session.asked = other;
                return;
            }
        };
        session.seen = None;
        let option = message
            .pointer("/result/outcome/optionId")
            .and_then(Value::as_str);
        let cli = &*self.setup.cli;
        match (&question, option) {
            // The user looks at the interface; the question stays until it is answered.
            (_, Some(SHOW_CLI)) => {}
            (Question::Dialog(dialog), option) => answer_dialog(cli, dialog, option),
            (Question::Approval(approval), Some(APPROVE)) => {
                if screen::approval(&cli.screen()).as_ref() == Some(approval) {
                    cli.press(b"\x0b");
                    wait(cli, CLOSES_IN, |rows| {
                        (screen::approval(rows).as_ref() != Some(approval)).then_some(())
                    });
                }
            }
            (Question::Approval(approval), _) => refuse(cli, approval),
            (Question::Unclear, _) => {}
        }
    }

    // ----- What is new ------------------------------------------------------------------

    fn look(&mut self) {
        // In this order: when the screen and the state say that agy is done, the record,
        // read after them, has all of the turn.
        let rows = self.setup.cli.screen();
        let state = State::load(&self.setup.state_file);
        let Some(session) = &mut self.session else {
            return;
        };
        let mut began = None;
        if let Some(state) = state {
            let id = &state.conversation_id;
            if !id.is_empty() && *id != session.conversation {
                // The chat's first message began it. Otherwise the user opened it.
                let is_new = session.conversation.is_empty() && session.prompt.is_some();
                let place = Place::new(&self.setup.data, id).filter(|_| is_new);
                let Some(place) = place else {
                    return self.changed();
                };
                session.conversation.clone_from(id);
                session.transcript = Transcript::new(place.clone());
                session.database = Database::new(place.clone());
                session.place = place;
                began = Some(json!({"sessionUpdate": "conversation_began", "id": id}));
            }
            session.state = state;
        }
        let Some(updates) = session.news() else {
            return self.changed();
        };
        for update in began.iter().chain(&updates) {
            self.notify_session(update);
        }
        self.look_for_questions(&rows);
        self.tell();
        self.follow_turn(&rows);
    }

    fn notify_session(&self, update: &Value) {
        if let Some(session) = &self.session {
            self.notify(&session.id, update);
        }
    }

    /// The user went back, or opened another conversation, in agy's own interface: what the
    /// chat shows is not what agy has. The chat opens it again.
    fn changed(&mut self) {
        self.withdraw();
        if let Some(session) = self.session.take() {
            // First, so that the chat does not go on to its next message.
            self.notify(&session.id, &json!({"sessionUpdate": "history_changed"}));
            if let Some(prompt) = &session.prompt {
                self.respond(&prompt.request, json!({"stopReason": "end_turn"}));
            }
        }
    }

    fn look_for_questions(&mut self, rows: &[String]) {
        let Some(session) = &mut self.session else {
            return;
        };
        let question = if let Some(dialog) = screen::dialog(rows) {
            Some(Question::Dialog(dialog))
        } else if let Some(approval) = screen::approval(rows) {
            Some(Question::Approval(approval))
        } else if (session.state.tool_confirmation_pending || screen::write_in_rows(rows).is_some())
            && screen::composer(rows).is_none()
        {
            Some(Question::Unclear)
        } else {
            None
        };
        let since = match (&session.seen, &question) {
            (Some((seen, since)), Some(now)) if seen == now => *since,
            _ => Instant::now(),
        };
        let settled = since.elapsed()
            >= match &question {
                Some(Question::Unclear) => UNCLEAR_FOR,
                // The screen may have been read while it was being drawn.
                _ => WATCHES / 2,
            };
        session.seen = question.clone().map(|question| (question, since));
        let asked = session.asked.as_ref().map(|(question, _)| question);
        match question {
            Some(question) if asked != Some(&question) => {
                if settled {
                    self.ask(question);
                }
            }
            Some(_) => {}
            None => self.withdraw(),
        }
    }

    /// Follows when agy begins and ends to work.
    fn follow_turn(&mut self, rows: &[String]) {
        let Some(session) = &mut self.session else {
            return;
        };
        let state = session.state.agent_state.as_str();
        let busy = session.seen.is_some()
            || screen::is_busy(rows)
            // The state may be a little behind the screen.
            || (!matches!(state, "" | "idle" | "error") && !screen::is_ready(rows));
        if busy {
            session.quiet = None;
            if session.prompt.is_none() && !session.own_turn {
                session.own_turn = true;
                self.notify_session(&json!({"sessionUpdate": "own_turn", "running": true}));
            }
            return;
        }
        let quiet = session.quiet.get_or_insert_with(Instant::now).elapsed();
        let page = screen::composer(rows).is_none();
        let ended = match &session.prompt {
            Some(prompt) if prompt.command => {
                quiet >= COMMAND_ENDS_AFTER && prompt.sent.elapsed() >= COMMAND_ENDS_AFTER
            }
            Some(_) if !session.sent.is_empty() => quiet >= GIVES_UP_AFTER,
            _ => quiet >= ENDS_AFTER,
        };
        if !ended {
            return;
        }
        let mut updates = Vec::new();
        let mut limited = false;
        let mut was_known = false;
        if session.prompt.is_some() || session.own_turn {
            session.sent.clear();
            updates = session.translator.end_turn();
            limited = screen::limit_reached(rows);
            was_known = std::mem::replace(&mut session.old_limit, limited);
        }
        if std::mem::take(&mut session.own_turn) {
            let mut update = json!({"sessionUpdate": "own_turn", "running": false});
            if limited && !was_known {
                update["usageLimit"] = json!({});
            }
            updates.push(update);
        }
        let prompt = session.prompt.take();
        for update in &updates {
            self.notify_session(update);
        }
        if let Some(prompt) = prompt {
            if limited && !prompt.cancelled {
                self.fail(&prompt.request, Problem::Limit);
            } else if prompt.command && page {
                self.fail(&prompt.request, Problem::Page);
            } else {
                let reason = if prompt.cancelled {
                    "cancelled"
                } else {
                    "end_turn"
                };
                self.respond(&prompt.request, json!({"stopReason": reason}));
            }
        }
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.wanted.is_some())
            && let Err(problem) = self.set_model()
        {
            log::warn!("agy model: {problem:?}");
        }
    }

    /// Tells the chat how things are, where that has changed.
    fn tell(&mut self) {
        let models = self.setup.models.clone();
        let Some(session) = &mut self.session else {
            return;
        };
        let mut updates = Vec::new();
        if let Some(model) = models.named(&session.state.model.display_name) {
            session.model = Some(model);
        }
        let settings = session.settings(&models);
        if settings != session.told.settings {
            updates.push(json!({
                "sessionUpdate": "config_option_update", "configOptions": settings
            }));
            session.told.settings = settings;
        }
        let window = session.state.context_window;
        if window.total_input_tokens > 0 && window.context_window_size > 0 {
            let usage = json!({
                "sessionUpdate": "usage_update",
                "used": window.total_input_tokens, "size": window.context_window_size,
                "_meta": session.translator.usage()
            });
            if usage != session.told.usage {
                updates.push(usage.clone());
                session.told.usage = usage;
            }
        }
        let title = &session.state.conversation_title;
        if !title.is_empty() && *title != session.told.title {
            updates.push(json!({"sessionUpdate": "session_info_update", "title": title}));
            session.told.title = title.clone();
        }
        // A task that just began may not be counted yet.
        if session.state.task_count > 0 {
            session.idle_since = None;
        } else if session
            .idle_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            >= NO_TASKS_AFTER
        {
            session.translator.no_tasks();
        }
        let tasks = session.tasks();
        if tasks != session.told.tasks {
            updates.push(json!({"sessionUpdate": "background_tasks", "tasks": tasks}));
            session.told.tasks = tasks;
        }
        for update in &updates {
            self.notify_session(update);
        }
    }
}

impl Session {
    fn works(&self) -> bool {
        self.prompt.is_some() || self.own_turn
    }
    fn settings(&self, models: &Models) -> Vec<Value> {
        models.settings(self.wanted.as_ref().or(self.model.as_ref()), &self.state)
    }

    /// What agy has recorded or is writing since the last time; `None` when the
    /// conversation went back.
    fn news(&mut self) -> Option<Vec<Value>> {
        let mut updates = Vec::new();
        for step in self.transcript.read() {
            if step.index < self.translator.next && !matches!(step.what, What::Result { .. }) {
                return None;
            }
            let shown = self.translator.step(&step);
            if self.was_sent(&step) {
                // The answer to the chat's message begins here.
                if std::mem::take(&mut self.own_turn) {
                    updates.push(json!({"sessionUpdate": "own_turn", "running": false}));
                }
            } else {
                updates.extend(shown);
            }
        }
        if self.quiet.is_none() {
            self.shorter = None;
            if let Some(partial) = self.database.partial(self.translator.next) {
                updates.extend(self.translator.partial(&partial));
            }
        } else if self
            .database
            .len()
            .is_some_and(|count| count < self.translator.next)
        {
            if self.shorter.get_or_insert_with(Instant::now).elapsed() >= SHORTER_FOR {
                return None;
            }
        } else {
            self.shorter = None;
        }
        Some(updates)
    }

    /// Whether a step is a message that came from the chat, which shows it already.
    fn was_sent(&mut self, step: &Step) -> bool {
        let What::User { text, .. } = &step.what else {
            return false;
        };
        let written = |text: &str| letters(without_mode(text));
        let is_it = |sent: &String| written(sent) == written(text);
        let Some(place) = self.sent.iter().position(is_it) else {
            return false;
        };
        self.sent.remove(place);
        true
    }

    fn tasks(&self) -> Vec<Value> {
        let commands = self.translator.tasks.iter().map(|task| task.update());
        let agents = self.state.subagents.iter().enumerate();
        commands
            .chain(agents.map(|(number, agent)| {
                let title = match agent.role.as_str() {
                    "" => &agent.name,
                    role => role,
                };
                let status = match agent.status.as_str() {
                    "completed" => "completed",
                    "running" | "waiting" => "running",
                    _ => "stopped",
                };
                json!({
                    "id": format!("agent-{number}"), "kind": "agent",
                    "title": title, "status": status
                })
            }))
            .collect()
    }
}

/// Whether a message is one of agy's commands rather than text that begins with a path.
fn is_command(blocks: &Value) -> bool {
    blocks[0]["text"]
        .as_str()
        .and_then(|text| text.trim_start().strip_prefix('/'))
        .and_then(|text| text.split(char::is_whitespace).next())
        .is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c))
        })
}

fn save_picture(dir: &Path, block: &Value) -> Option<PathBuf> {
    use base64::Engine as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    let kind = match block["mimeType"].as_str()? {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(block["data"].as_str()?)
        .ok()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .ok()?;
    let path = dir.join(format!("{}.{kind}", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    file.write_all(&bytes).ok()?;
    Some(path)
}

/// A question as the chat shows it: the tool call it is about, and the answers.
fn put(question: &Question, translator: &Translator, request: u64) -> (Value, Vec<Value>) {
    let id = format!("question-{request}");
    let show = json!({"optionId": SHOW_CLI, "name": "Show the command line", "kind": "cli"});
    match question {
        Question::Dialog(dialog) if dialog.is_question() => {
            let call = json!({"toolCallId": id, "title": dialog.question(), "kind": "question"});
            let mut options: Vec<Value> = Vec::new();
            let write_in = dialog.write_in();
            if dialog.multiple {
                for choice in &dialog.choices {
                    if let Some(checked) = choice.checked {
                        options.push(json!({
                            "optionId": choice.key.to_string(), "name": choice.label,
                            "kind": if checked { "checked" } else { "unchecked" }
                        }));
                    }
                }
            } else {
                options.extend(
                    dialog
                        .choices
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| Some(*i) != write_in)
                        .map(|(_, choice)| {
                            json!({
                                "optionId": choice.key.to_string(),
                                "name": choice.label, "kind": "answer"
                            })
                        }),
                );
            }
            if dialog.multiple || write_in.is_some() {
                options.push(json!({
                    "optionId": if write_in.is_some() { "write-in" } else { "multi:" },
                    "name": if dialog.next { "Next" } else { "Submit" },
                    "kind": if dialog.next { "next" } else { "submit" }
                }));
            }
            options.push(show);
            options.push(json!({"optionId": SKIP, "name": "Skip", "kind": "reject_once"}));
            (call, options)
        }
        Question::Dialog(dialog) => {
            let command = asked_for(&dialog.text);
            let call = match translator.waiting(&command) {
                Some(call) => json!({"toolCallId": call}),
                None if dialog.text.contains("Run this command?") => json!({
                    "toolCallId": id, "title": command, "kind": "execute",
                    "rawInput": {"command": command}
                }),
                None => json!({"toolCallId": id, "title": dialog.text, "kind": "other"}),
            };
            let mut options: Vec<Value> = dialog
                .choices
                .iter()
                .map(|choice| {
                    let kind = match choice.label.as_str() {
                        label if label.starts_with("Yes") && label.contains("always") => {
                            "allow_always"
                        }
                        label if label.starts_with("Yes") => "allow_once",
                        label if label.starts_with("No") => "reject_once",
                        _ => "answer",
                    };
                    json!({
                        "optionId": choice.key.to_string(), "name": choice.label, "kind": kind
                    })
                })
                .collect();
            options.push(show);
            (call, options)
        }
        Question::Approval(approval) => {
            let (kind, input) = match approval
                .call
                .strip_prefix("Bash(")
                .and_then(|call| call.strip_suffix(')'))
            {
                Some(command) => (
                    "execute",
                    json!({
                        "command": command, "description": approval.agent
                    }),
                ),
                None => ("other", json!({"description": approval.agent})),
            };
            let call = json!({
                "toolCallId": id, "title": approval.call, "kind": kind, "rawInput": input
            });
            let options = vec![
                json!({"optionId": APPROVE, "name": "Allow", "kind": "allow_once"}),
                json!({"optionId": REFUSE, "name": "Deny", "kind": "reject_once"}),
                show,
            ];
            (call, options)
        }
        Question::Unclear => (json!({"toolCallId": id, "kind": "unclear"}), vec![show]),
    }
}

/// What a dialog asks permission for: what it says between its first and its last row.
fn asked_for(text: &str) -> String {
    let rows: Vec<&str> = text.lines().map(str::trim).collect();
    match rows.as_slice() {
        [first, between @ .., last] if first.ends_with(':') && last.ends_with('?') => {
            between.join("\n").trim().to_owned()
        }
        _ => text.to_owned(),
    }
}

fn move_to_choice(cli: &dyn Cli, expected: &Dialog, index: usize) -> bool {
    let matches = |rows: &[String], page: &Dialog, cursor: char| {
        screen::selected(rows) == Some(cursor) && screen::dialog(rows).as_ref() == Some(page)
    };
    let rows = cli.screen();
    let Some(mut pos) =
        screen::selected(&rows).and_then(|key| expected.choices.iter().position(|c| c.key == key))
    else {
        return false;
    };
    while pos != index {
        if !matches(&cli.screen(), expected, expected.choices[pos].key) {
            return false;
        }
        if pos < index {
            cli.press(b"\x1b[B");
            pos += 1;
        } else {
            cli.press(b"\x1b[A");
            pos -= 1;
        }
        if wait(cli, CHANGES_IN, |rows| {
            matches(rows, expected, expected.choices[pos].key).then_some(())
        })
        .is_none()
        {
            return false;
        }
    }
    matches(&cli.screen(), expected, expected.choices[index].key)
}

fn answer_write_in(cli: &dyn Cli, expected: &Dialog, index: usize, text: &str) {
    if !move_to_choice(cli, expected, index) {
        return;
    }
    cli.press(b"\r");
    let echoed = |text: &str| {
        wait(cli, CHANGES_IN, |rows| {
            screen::shows_write_in(rows, expected, text).then_some(())
        })
        .is_some()
    };
    // Enter in the editor advances the question, including checked answers.
    if echoed("") && cli.paste(text) && echoed(text) {
        cli.press(b"\r");
        wait(cli, CLOSES_IN, |rows| {
            (!screen::shows_write_in(rows, expected, text)).then_some(())
        });
    }
}

/// The chat sends the final set, optionally followed by a colon and a write-in.
/// Verify every screen transition before sending another key.
fn answer_multiple(cli: &dyn Cli, dialog: &Dialog, answer: &str) {
    let (keys, text) = answer.split_once(':').unwrap_or((answer, ""));
    let write_in = if text.is_empty() {
        if keys.is_empty() {
            return;
        }
        None
    } else {
        if text.trim().is_empty() || text.chars().any(char::is_control) {
            return;
        }
        let Some(index) = dialog.write_in() else {
            return;
        };
        Some(index)
    };
    if !keys.chars().all(|key| {
        dialog
            .choices
            .iter()
            .any(|c| c.key == key && c.checked.is_some())
    }) {
        return;
    }
    let mut expected = dialog.clone();
    for (index, choice) in dialog.choices.iter().enumerate() {
        let Some(checked) = choice.checked else {
            continue;
        };
        let wanted = keys.contains(choice.key);
        if checked == wanted {
            continue;
        }
        if !move_to_choice(cli, &expected, index) {
            return;
        }
        cli.press(b" ");
        expected.choices[index].checked = Some(wanted);
        if wait(cli, CHANGES_IN, |rows| {
            (screen::selected(rows) == Some(choice.key)
                && screen::dialog(rows).as_ref() == Some(&expected))
            .then_some(())
        })
        .is_none()
        {
            return;
        }
    }
    if let Some(index) = write_in {
        return answer_write_in(cli, &expected, index, text);
    }
    // Enter on the write-in row would open its editor instead of submitting.
    if !dialog.next
        && let Some(index) = dialog.write_in()
        && screen::selected(&cli.screen()) == Some(dialog.choices[index].key)
    {
        let Some(chosen) = expected
            .choices
            .iter()
            .position(|c| c.checked == Some(true))
        else {
            return;
        };
        if !move_to_choice(cli, &expected, chosen) {
            return;
        }
    }
    if screen::dialog(&cli.screen()).as_ref() == Some(&expected) {
        cli.press(if dialog.next { b"\x1b[C" } else { b"\r" });
        wait(cli, CLOSES_IN, |rows| {
            (screen::dialog(rows).as_ref() != Some(&expected)).then_some(())
        });
    }
}

/// Presses the key of an answer, if the same question is still on the screen.
fn answer_dialog(cli: &dyn Cli, dialog: &Dialog, option: Option<&str>) {
    let is_same = |rows: &[String]| screen::dialog(rows).as_ref() == Some(dialog);
    if !is_same(&cli.screen()) {
        return;
    }
    if dialog.is_question()
        && let Some(answer) = option.filter(|&id| id != SKIP)
    {
        if let Some(payload) = answer.strip_prefix("multi:") {
            return answer_multiple(cli, dialog, payload);
        }
        if dialog.multiple {
            return;
        }
    }
    let refusal = || {
        dialog
            .choices
            .iter()
            .find(|choice| choice.label.starts_with("No"))
            .map(|choice| choice.key)
    };
    let key = match option {
        Some(SKIP) => None,
        Some(option) => dialog
            .choices
            .iter()
            .map(|choice| choice.key)
            .find(|key| option == key.to_string()),
        None if dialog.is_question() => None,
        None => match refusal() {
            Some(key) => Some(key),
            None => return,
        },
    };
    let gone = |time: Duration| wait(cli, time, |rows| (!is_same(rows)).then_some(())).is_some();
    let Some(key) = key else {
        if dialog.is_question() {
            cli.press(b"\x1b");
            gone(CLOSES_IN);
        }
        return;
    };
    cli.press(key.to_string().as_bytes());
    if gone(Duration::from_millis(500)) {
        return;
    }
    // Some only move the selection.
    let rows = cli.screen();
    if is_same(&rows) && screen::selected(&rows) == Some(key) {
        cli.press(b"\r");
        gone(CLOSES_IN);
    }
}

/// Refuses what a subagent asks for, on the page about it. The composer only takes a yes.
fn refuse(cli: &dyn Cli, approval: &Approval) {
    if screen::approval(&cli.screen()).as_ref() != Some(approval) {
        return;
    }
    cli.press(b"\x1bj");
    let offered = |rows: &[String]| screen::offers_refusal(rows).then_some(());
    if wait(cli, CLOSES_IN, |rows| {
        screen::shows_subagent(rows).then_some(())
    })
    .is_some()
    {
        if wait(cli, Duration::from_millis(300), offered).is_none() {
            cli.press(b"a");
        }
        if wait(cli, CLOSES_IN, offered).is_some() {
            cli.press(b"2");
            wait(cli, CLOSES_IN, |rows| {
                (!screen::offers_refusal(rows)).then_some(())
            });
        }
    }
    for _ in 0..3 {
        if wait(cli, Duration::from_millis(400), screen::composer).is_some() {
            return;
        }
        cli.press(b"\x1b");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::tests::Fake;

    /// A chat at the other end, and an agy whose record and state the test writes.
    struct Table {
        cli: Arc<Fake>,
        root: PathBuf,
        chat: UnixStream,
        lines: std::io::Lines<BufReader<UnixStream>>,
        /// Messages read while looking for another one.
        passed: Vec<Value>,
    }

    impl Table {
        fn set(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("mansio-bridge-{name}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("antigravity-cli/brain/c1/.system_generated/logs"))
                .unwrap();
            let (chat, socket) = UnixStream::pair().unwrap();
            chat.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let cli = Arc::new(Fake::default());
            let table = Self {
                lines: BufReader::new(chat.try_clone().unwrap()).lines(),
                cli: cli.clone(),
                chat,
                passed: Vec::new(),
                root: root.clone(),
            };
            table.state("idle");
            let setup = Setup {
                cli,
                state_file: root.join("state.json"),
                resumes: false,
                data: root.clone(),
                pictures: root.join("pictures"),
                models: Arc::default(),
            };
            serve(setup, socket).unwrap();
            table
        }

        fn state(&self, agent_state: &str) {
            self.state_of("c1", agent_state);
        }

        fn state_of(&self, conversation: &str, agent_state: &str) {
            let state = json!({"conversation_id": conversation, "agent_state": agent_state});
            // In one step, as agy's command does it.
            let partial = self.root.join("partial");
            std::fs::write(&partial, state.to_string()).unwrap();
            std::fs::rename(partial, self.root.join("state.json")).unwrap();
        }

        fn record(&self, steps: &[Value]) {
            let mut file =
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.root.join(
                        "antigravity-cli/brain/c1/.system_generated/logs/transcript_full.jsonl",
                    ))
                    .unwrap();
            for step in steps {
                writeln!(file, "{step}").unwrap();
            }
        }

        fn write(&mut self, message: Value) {
            writeln!(self.chat, "{message}").unwrap();
        }

        /// Reads on to the first message for which `is` holds.
        fn read(&mut self, is: impl Fn(&Value) -> bool) -> Value {
            loop {
                let line = self.lines.next().unwrap().expect("a message in time");
                let message: Value = serde_json::from_str(&line).unwrap();
                if is(&message) {
                    return message;
                }
                self.passed.push(message);
            }
        }

        fn update(&mut self, kind: &str) -> Value {
            let kind = kind.to_owned();
            self.read(move |message| message["params"]["update"]["sessionUpdate"] == *kind)["params"]
                ["update"]
                .clone()
        }

        fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
            self.write(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
            self.answer(id)
        }

        fn answer(&mut self, id: u64) -> Value {
            self.read(move |message| message["id"] == id && message.get("method").is_none())
        }
    }

    impl Drop for Table {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn user(index: u64, text: &str) -> Value {
        json!({"step_index": index, "type": "USER_INPUT",
            "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>")})
    }

    fn answer(index: u64, text: &str) -> Value {
        json!({"step_index": index, "type": "PLANNER_RESPONSE", "content": text})
    }

    fn prompt(text: &str) -> Value {
        json!({"sessionId": "c1", "prompt": [{"type": "text", "text": text}]})
    }

    #[test]
    fn a_message_goes_through_the_command_line() {
        let mut table = Table::set("message");
        table.record(&[user(0, "earlier"), answer(1, "yes")]);
        let opened = table.call(1, "session/new", json!({"cwd": "/"}));
        assert_eq!(opened["result"]["sessionId"], "c1");
        let history = &opened["result"]["_meta"]["mansio"]["history"];
        assert_eq!(history.as_array().unwrap().len(), 2);

        table.write(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": prompt("hello")}));
        while table.cli.state.lock().unwrap().sent.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        table.cli.state.lock().unwrap().busy = true;
        table.state("working");
        // In plan mode, agy notes the command for it as well.
        table.record(&[user(2, "/plan hello"), answer(3, "Hi")]);
        let said = table.update("agent_message_chunk");
        assert_eq!(said["content"]["text"], "Hi");
        // agy is asked to go on, in its own interface.
        table.record(&[user(4, "and more")]);
        assert_eq!(
            table.update("user_message_chunk")["content"]["text"],
            "and more"
        );
        table.cli.state.lock().unwrap().busy = false;
        table.state("idle");
        assert_eq!(table.answer(2)["result"]["stopReason"], "end_turn");
        let repeated = table
            .passed
            .iter()
            .any(|message| message["params"]["update"]["sessionUpdate"] == "user_message_chunk");
        assert!(!repeated, "the chat shows its own message already");
    }

    #[test]
    fn a_new_conversation_gets_its_id_with_the_first_message() {
        let mut table = Table::set("new");
        table.state_of("", "idle");
        let opened = table.call(1, "session/new", json!({"cwd": "/"}));
        assert_eq!(opened["result"]["_meta"]["mansio"]["begins"], true);
        let id = opened["result"]["sessionId"].clone();
        assert!(id.as_str().is_some_and(|id| !id.is_empty() && id != "c1"));

        table.write(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": prompt("hello")}));
        while table.cli.state.lock().unwrap().sent.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        table.cli.state.lock().unwrap().busy = true;
        table.record(&[user(0, "hello"), answer(1, "Hi")]);
        table.state("working");
        let began = table.read(|message| message["params"]["update"]["id"] == "c1");
        assert_eq!(began["params"]["sessionId"], id);
        assert_eq!(
            began["params"]["update"]["sessionUpdate"],
            "conversation_began"
        );
        assert_eq!(table.update("agent_message_chunk")["content"]["text"], "Hi");
        table.cli.state.lock().unwrap().busy = false;
        table.state("idle");
        assert_eq!(table.answer(2)["result"]["stopReason"], "end_turn");

        // Another one, opened in agy's own interface.
        table.state_of("c2", "idle");
        table.update("history_changed");
    }

    #[test]
    fn a_limit_is_told_once() {
        const REACHED: &str = "⚠ Individual quota reached. Resets in 2h.";
        let mut table = Table::set("limit");
        table.cli.state.lock().unwrap().said = REACHED;
        table.call(1, "session/new", json!({"cwd": "/"}));
        let turn = |table: &mut Table, said: &'static str| {
            table.cli.state.lock().unwrap().busy = true;
            assert_eq!(table.update("own_turn")["running"], true);
            let mut state = table.cli.state.lock().unwrap();
            (state.busy, state.said) = (false, said);
            drop(state);
            table.update("own_turn").get("usageLimit").is_some()
        };
        // agy shows an old conversation, and is busy with that for a moment.
        assert!(!turn(&mut table, REACHED));
        assert!(!turn(&mut table, "done"));
        assert!(turn(&mut table, REACHED));
        assert!(!turn(&mut table, REACHED));
    }

    #[test]
    fn what_the_user_writes_in_agy_is_not_lost() {
        let mut table = Table::set("draft");
        table.record(&[user(0, "earlier"), answer(1, "yes")]);
        table.call(1, "session/new", json!({"cwd": "/"}));
        table.cli.state.lock().unwrap().composer = "half a message".into();
        table.write(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": prompt("hello")}));
        let written = |table: &Table, text: &str| {
            let until = Instant::now() + Duration::from_secs(5);
            while table.cli.state.lock().unwrap().composer != text {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        while table.cli.state.lock().unwrap().sent.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(table.cli.state.lock().unwrap().sent, ["hello"]);
        written(&table, "half a message");
        table.write(json!({"jsonrpc": "2.0", "method": "_mansio/take_draft", "params": {}}));
        assert_eq!(table.update("draft")["text"], "half a message");
        written(&table, "");
    }

    const QUESTION: &str = "Requesting permission for:\n   rm -r build\nRun this command?\n> 1. Yes, run command\n  2. Yes, and always allow in this conversation\n  3. No, cancel\n  ↑/↓ Navigate · tab Amend";

    const MULTI: &str = "Question 2/4: 哪些内容？\n  1. [ ] 地图\n> 2. [x] 图表\n  3. [ ] 路线\n  4. Write-in...\n  ↑/↓ Navigate · space Toggle · → Next · enter Submit All";

    #[test]
    fn multiple_answers_preserve_checks_and_advance_only_after_verification() {
        let cli = Fake::default();
        cli.state.lock().unwrap().asks = Some(MULTI.into());
        let page = screen::dialog(&cli.screen()).unwrap();
        let (_, options) = put(&Question::Dialog(page.clone()), &Translator::default(), 1);
        assert_eq!(
            options
                .iter()
                .map(|v| v["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "unchecked",
                "checked",
                "unchecked",
                "next",
                "cli",
                "reject_once"
            ]
        );
        assert_eq!(options[0]["name"], "地图");
        assert_eq!(options[3]["optionId"], "write-in");
        for bad in ["multi:", "multi:14", "1"] {
            answer_dialog(&cli, &page, Some(bad));
        }
        assert!(cli.state.lock().unwrap().keys.is_empty());
        let final_page = MULTI.replace("2/4", "4/4").replace("→ Next · ", "");
        cli.state.lock().unwrap().asks = Some(final_page);
        answer_dialog(&cli, &page, Some("multi:13"));
        assert!(cli.state.lock().unwrap().keys.is_empty());
        let last = screen::dialog(&cli.screen()).unwrap();
        answer_dialog(&cli, &last, Some("multi:2"));
        assert_eq!(cli.state.lock().unwrap().keys, [b"\r".to_vec()]);
    }

    #[test]
    fn multiple_answers_navigate_toggle_and_move_to_next_question() {
        let cli = Fake::default();
        {
            let mut state = cli.state.lock().unwrap();
            state.asks = Some(MULTI.into());
            // Frames returned after each key, including a deselection.
            let first = MULTI.replace("> 2.", "  2.").replace("  1.", "> 1.");
            let checked = first.replace("[ ] 地图", "[✓] 地图");
            let second = MULTI.replace("[ ] 地图", "[x] 地图");
            let unchecked = second.replace("[x] 图表", "[ ] 图表");
            let third = unchecked.replace("> 2.", "  2.").replace("  3.", "> 3.");
            let both = third.replace("[ ] 路线", "[x] 路线");
            state.frames = [first, checked, second, unchecked, third, both].into();
        }
        let page = screen::dialog(&cli.screen()).unwrap();
        answer_dialog(&cli, &page, Some("multi:13"));
        let state = cli.state.lock().unwrap();
        let keys: Vec<_> = state.keys.iter().map(Vec::as_slice).collect();
        assert_eq!(
            keys,
            [
                b"\x1b[A".as_slice(),
                b" ",
                b"\x1b[B",
                b" ",
                b"\x1b[B",
                b" ",
                b"\x1b[C"
            ]
        );
    }

    #[test]
    fn a_changed_question_stops_a_partial_answer_before_submit() {
        let cli = Fake::default();
        {
            let mut state = cli.state.lock().unwrap();
            state.asks = Some(MULTI.into());
            state.frames.push_back(MULTI.replace("2/4", "3/4"));
        }
        let page = screen::dialog(&cli.screen()).unwrap();
        answer_dialog(&cli, &page, Some("multi:3"));
        assert_eq!(cli.state.lock().unwrap().keys, [b" ".to_vec()]);
    }

    #[test]
    fn write_in_keeps_checks_and_verifies_the_echo_before_enter() {
        let cli = Fake::default();
        let start = "Question 1/2: Colors?\n> 1. [ ] Red\n  2. Write-in...\n  ↑/↓ Navigate · → Next · space Toggle · enter Submit · esc Skip";
        let checked = start.replace("[ ]", "[x]");
        let moved = checked
            .replace("> 1.", "  1.")
            .replace("  2.", "> 2.")
            .replace("enter Submit", "enter Write-in");
        let editor = "Question 1/2: Colors?\n  1. [x] Red\n> 2. Write-in...\n  Your answer:\n  enter Submit · esc Back";
        {
            let mut state = cli.state.lock().unwrap();
            state.asks = Some(start.into());
            state.frames = [checked, moved, editor.into()].into();
        }
        let page = screen::dialog(&cli.screen()).unwrap();
        answer_dialog(&cli, &page, Some("multi:1:其他: 紫色"));
        let state = cli.state.lock().unwrap();
        assert_eq!(state.pasted, ["其他: 紫色"]);
        let keys: Vec<_> = state.keys.iter().map(Vec::as_slice).collect();
        assert_eq!(keys, [b" ".as_slice(), b"\x1b[B", b"\r", b"\r"]);
    }

    #[test]
    fn write_in_alone_on_a_single_choice_and_no_submit_after_an_incorrect_echo() {
        let start = "Question 2/2: Fruit?\n  1. Apple\n> 2. Write-in...\n  ↑/↓ Navigate · enter Write-in · esc Skip";
        let editor = "Question 2/2: Fruit?\n  1. Apple\n> 2. Write-in...\n  Your answer:\n  enter Submit All · esc Back";
        for loses in [0, 1] {
            let cli = Fake::default();
            {
                let mut state = cli.state.lock().unwrap();
                state.asks = Some(start.into());
                state.frames.push_back(editor.into());
                state.loses = loses;
            }
            let page = screen::dialog(&cli.screen()).unwrap();
            let (_, options) = put(&Question::Dialog(page.clone()), &Translator::default(), 1);
            assert_eq!(options[0]["name"], "Apple");
            assert_eq!(options[1]["optionId"], "write-in");
            for bad in ["multi::", "multi::\r", "multi:1:bad", "multi::bad\x1b"] {
                answer_dialog(&cli, &page, Some(bad));
            }
            assert!(cli.state.lock().unwrap().keys.is_empty());
            answer_dialog(&cli, &page, Some("multi::Mango"));
            let state = cli.state.lock().unwrap();
            assert_eq!(state.pasted, ["Mango"]);
            assert_eq!(state.keys, vec![b"\r".to_vec(); 2 - loses]);
        }
    }

    #[test]
    fn questions_are_asked_answered_and_withdrawn() {
        let mut table = Table::set("question");
        table.record(&[
            user(0, "clean"),
            json!({"step_index": 1, "type": "PLANNER_RESPONSE",
            "tool_calls": [{"name": "run_command", "args": {"CommandLine": "rm -r build"}}]}),
        ]);
        table.call(1, "session/new", json!({}));
        table.cli.state.lock().unwrap().asks = Some(QUESTION.into());
        let is_question = |message: &Value| message["method"] == "session/request_permission";
        let asked = table.read(is_question);
        assert_eq!(asked["params"]["toolCall"]["toolCallId"], "step-1-0");
        let options = asked["params"]["options"].as_array().unwrap();
        let kinds: Vec<_> = options
            .iter()
            .map(|o| o["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["allow_once", "allow_always", "reject_once", "cli"]);

        // Nothing is typed into it.
        let refused = table.call(2, "session/prompt", prompt("hello"));
        assert_eq!(refused["error"]["message"], Problem::Asks.code());
        assert!(table.cli.state.lock().unwrap().keys.is_empty());

        table.write(json!({"jsonrpc": "2.0", "id": asked["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "3"}}}));
        while table.cli.state.lock().unwrap().asks.is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(table.cli.state.lock().unwrap().keys, [b"3".to_vec()]);

        // The next one is answered in the command line.
        table.cli.state.lock().unwrap().asks = Some(QUESTION.replace("build", "dist"));
        let asked = table.read(is_question);
        assert_eq!(
            asked["params"]["toolCall"]["rawInput"]["command"],
            "rm -r dist"
        );
        table.cli.state.lock().unwrap().asks = None;
        let withdrawn = table.read(|message| message["method"] == "$/cancel_request");
        assert_eq!(withdrawn["params"]["requestId"], asked["id"]);
        // An answer that comes too late presses no key.
        table.write(json!({"jsonrpc": "2.0", "id": asked["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "1"}}}));
        table.call(3, "initialize", json!({}));
        assert_eq!(table.cli.state.lock().unwrap().keys.len(), 1);
    }

    #[test]
    fn going_back_in_the_command_line_is_noticed() {
        let mut table = Table::set("back");
        table.record(&[
            user(0, "one"),
            answer(1, "1"),
            user(2, "two"),
            answer(3, "2"),
        ]);
        table.call(1, "session/new", json!({}));
        table.record(&[user(2, "three")]);
        table.update("history_changed");
        let opened = table.call(2, "session/new", json!({}));
        let history = opened["result"]["_meta"]["mansio"]["history"].to_string();
        assert!(history.contains("three") && !history.contains("two"));
    }

    #[test]
    fn commands_are_told_from_paths() {
        let is = |text: &str| is_command(&json!([{"type": "text", "text": text}]));
        assert!(is("/compact") && is("/grill-me now") && is("/plugin:skill"));
        assert!(!is("/tmp/a is full") && !is("compact") && !is("/ x"));
    }

    #[test]
    fn a_dialog_says_what_it_is_about() {
        assert_eq!(
            asked_for("Requesting permission for:\n   a &&\n   b\nRun this command?"),
            "a &&\nb"
        );
        assert_eq!(asked_for("Allow this?"), "Allow this?");
    }
}
