//! The chat view: an agent's conversation drawn as messages, through the Agent Client
//! Protocol. Mansio serves the agents to it: Claude Code and Codex from a process of its own,
//! and Antigravity from the command line interface that runs in the same tab.

mod background;
mod limit_wait;
mod message_actions;
mod permission;
mod side_chat;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{
    Escape, IndentInline, InputEvent, MoveDown, MoveUp, Paste, Textarea, TextareaState,
};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::{
    AvailableCommand, Client, ConfigChoice, ConfigOption, ContentBlock, Event, Hub, Launch,
    PermissionOption, PermissionRequest, PlanEntry, Route, SessionSetup, SessionUpdate, StopReason,
    ToolCallContent, ToolCallUpdate, ToolStatus,
};
use mansio_term::{Found, Step};
use serde_json::Value;

use crate::agy_cli;
use crate::chat_cache;
use crate::chat_context::{
    self, Category, ContextInfo, ContextMenu, Detail, Details, Estimate, TurnUsage,
};
use crate::highlight;
use crate::l10n::t;
use crate::settings::{self, Offer};
use crate::side_panel::DraggedPath;
use crate::theme;
use mansio_agents::extensions;
use mansio_agents::{AgentKind, Prompt};

/// Widest the conversation column gets.
const COLUMN_WIDTH: f32 = 780.;
/// Lines of tool output shown before the rest is cut off.
const OUTPUT_LINES: usize = 40;
/// Files offered for an `@` mention at a time.
const MENTION_ROWS: usize = 8;
/// Largest file whose text goes along with a message that mentions it.
const EMBED_LIMIT: u64 = 256 * 1024;
/// Largest image the model takes.
const IMAGE_LIMIT: usize = 5 * 1024 * 1024;

/// What the chat view tells the workspace.
#[derive(Clone, Debug)]
pub enum ChatEvent {
    /// The session is known: new, or loaded.
    Session(String),
    Title(String),
    /// The user sent a message. It goes to the agent when `hold` is dropped, or after a
    /// few seconds, so that the code as it is before can be recorded.
    Submitted {
        hold: Hold,
    },
    /// The message being written changed.
    Drafted,
    /// Files were dropped on the chat, which takes the focus.
    FilesDropped,
    /// The agent started working on a message.
    Busy,
    /// Something arrived from the agent.
    Activity,
    /// The agent's turn ended.
    TurnEnded,
    /// The agent asks for permission.
    NeedsPermission,
    /// The agent's process ended.
    Exited,
    /// The user chose a setting, such as the model.
    Configured,
    /// The user forked the conversation: open the copy in a new tab.
    Fork(ForkFrom),
    /// The conversation was taken back to an earlier message.
    Rewound,
    /// The user wants to see what runs in the background.
    ShowTasks,
    /// The agent keeps a copy of the conversation, made for questions on the side.
    SideCopy(String),
    /// The tab begins a new conversation; the one it had stays in the list.
    StartedOver,
    /// The chat shows an agent's command line interface, and needs one with this
    /// conversation, or a new one.
    NeedsCli {
        resume: Option<String>,
    },
    /// The agent's command line interface has something the chat cannot show.
    ShowCli,
    /// Whether the chat waits for a usage limit to be reset, or how, changed.
    Waits,
    /// The limit was reset, and the agent went on by itself.
    WentOn,
}

/// A conversation to copy into a new session, as a new tab starts it.
#[derive(Clone, Debug)]
pub struct ForkFrom {
    /// `None` when there is nothing to copy: the fork is at the first message.
    pub session_id: Option<String>,
    /// Copy up to this cursor; all of it when `None`.
    pub cursor: Option<String>,
    /// Then go back to this message in the copy, for an agent that has no cursors.
    pub back_to: Option<mansio_agy::Target>,
    /// The updates to show until the agent sends its own copy of the history.
    pub history: Vec<Value>,
    /// Put in the composer: the message the fork starts from, to edit and send.
    pub text: String,
    pub images: Vec<Arc<Image>>,
}

/// How the agent's last turn went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnResult {
    #[default]
    Done,
    /// It was stopped, or something went wrong.
    Failed,
    /// A usage limit is used up.
    Limited,
}

#[derive(Clone, Debug, PartialEq)]
enum Status {
    Starting,
    Ready,
    Running,
    Failed(String),
}

/// A message the user sent.
struct UserMessage {
    text: String,
    images: Vec<Arc<Image>>,
    /// When it was sent, in seconds since the epoch, if that is known.
    sent_at: Option<i64>,
    /// The ID the message goes by, when the agent knows it by one.
    message_id: Option<String>,
    /// Where the conversation can be rewound to or forked from, just before this message.
    cursor: Option<Cursor>,
    /// Where the message starts in `history`, for cutting the local copy at it.
    history_at: usize,
}

/// Keeps a message from the agent until dropped; see [`ChatEvent::Submitted`].
#[derive(Clone, Debug)]
pub struct Hold(std::rc::Rc<std::cell::RefCell<Option<futures::channel::oneshot::Sender<()>>>>);

impl Hold {
    /// Takes over from the event.
    pub fn take(&self) -> Option<futures::channel::oneshot::Sender<()>> {
        self.0.borrow_mut().take()
    }
}

/// The longest a message waits for its checkpoint.
const HOLD_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// A message waiting to be sent.
#[derive(Default)]
struct Draft {
    text: String,
    images: Vec<Arc<Image>>,
}

/// A message that is in the conversation already, as the agent gets it.
struct Said {
    text: String,
    prompt: Vec<Value>,
    message_id: String,
}

impl Draft {
    /// Both messages as one.
    fn then(mut self, later: Self) -> Self {
        if self.text.trim().is_empty() {
            self.text = later.text;
        } else if !later.text.trim().is_empty() {
            self.text = format!("{}\n\n{}", self.text.trim_end(), later.text);
        }
        self.images.extend(later.images);
        self
    }

    fn text(text: String) -> Self {
        Self {
            text,
            images: Vec::new(),
        }
    }
}

/// The `@` mention being typed: where its `@` is, and what follows it.
struct Mention {
    start: usize,
    query: String,
    selected: usize,
}

/// What the agent takes besides text.
#[derive(Clone, Copy, Default)]
struct Abilities {
    fork: bool,
    images: bool,
    embedded: bool,
    /// Can be told that a session is not used any more.
    close: bool,
}

#[derive(Clone)]
struct Cursor {
    id: String,
    fork: bool,
    rewind: bool,
}

enum Item {
    User(UserMessage),
    Assistant {
        message_id: Option<String>,
        text: Entity<TextViewState>,
        /// The Markdown as the agent wrote it, for copying.
        source: String,
    },
    Thought {
        message_id: Option<String>,
        text: String,
        expanded: bool,
    },
    Tool {
        call: Box<ToolCallUpdate>,
        expanded: bool,
    },
    Plan(Vec<PlanEntry>),
    Notice {
        text: String,
        error: bool,
    },
}

impl Item {
    /// Whether the text this row shows, folded or not, contains `query`, given in lowercase.
    fn contains(&self, query: &str) -> bool {
        let has = |text: &str| text.to_lowercase().contains(query);
        match self {
            Item::User(message) => has(&message.text),
            Item::Assistant { source, .. } => has(source),
            Item::Thought { text, .. } | Item::Notice { text, .. } => has(text),
            Item::Plan(entries) => entries.iter().any(|entry| has(&entry.content)),
            Item::Tool { call, .. } => {
                call.title.as_deref().is_some_and(has)
                    || call.content.iter().flatten().any(|content| match content {
                        ToolCallContent::Content { content } => has(&content.text()),
                        ToolCallContent::Diff {
                            path,
                            old_text,
                            new_text,
                        } => has(path) || old_text.as_deref().is_some_and(has) || has(new_text),
                        _ => false,
                    })
            }
        }
    }
}

/// One tool call, as the Tasks page lists it.
pub struct TaskStep {
    pub title: String,
    pub icon: &'static str,
    pub status: Option<ToolStatus>,
}

/// The plan in agy's `update_steps` tool call: `rawInput.steps[{title, status}]`, with
/// `done` meaning completed.
fn steps_plan(call: &ToolCallUpdate) -> Option<Vec<PlanEntry>> {
    let steps = call.raw_input.as_ref()?.get("steps")?.as_array()?;
    let named = call
        .title
        .as_deref()
        .is_some_and(|title| title.contains("update_steps"));
    if !named {
        return None;
    }
    Some(
        steps
            .iter()
            .filter_map(|step| {
                let content = step.get("title")?.as_str()?.to_owned();
                let status = step
                    .get("status")
                    .and_then(|status| status.as_str())
                    .map(|status| match status {
                        "done" | "completed" => "completed".to_owned(),
                        other => other.to_owned(),
                    });
                Some(PlanEntry { content, status })
            })
            .collect(),
    )
}

/// What reaches the chat from the agent, in the order it was sent.
// Nearly every message is an update; boxing it would cost more than it saves.
#[allow(clippy::large_enum_variant)]
enum Message {
    Agent(Event),
    /// The session is open, or could not be opened; and whether the agent can fork
    /// sessions.
    Ready(Result<SessionSetup, mansio_acp::Error>, Abilities),
}

fn forward(sender: UnboundedSender<Message>) -> impl Fn(Event) + Send + Sync + 'static {
    move |event| {
        let _ = sender.unbounded_send(Message::Agent(event));
    }
}

pub struct ChatView {
    agent: Option<AgentKind>,
    launch: Launch,
    resume: Option<String>,
    client: Option<Arc<Client>>,
    hub: Option<Arc<Hub>>,
    /// The session whose events arrive here.
    route: Option<(String, Route)>,
    sender: Option<UnboundedSender<Message>>,
    /// The conversation's updates as the agent sent them, kept as the local copy.
    history: Vec<Value>,
    /// While the local copy is shown, the agent's replay of the real history is held
    /// here, to replace the copy in one step once the session is open.
    replay: Option<Vec<(SessionUpdate, Value)>>,
    session_id: Option<String>,
    /// The agent has no ID for the conversation yet: nothing was said.
    unnamed: bool,
    status: Status,
    items: Vec<Item>,
    scroller: Entity<MessageScrollerState>,
    composer: Entity<TextareaState>,
    commands: Vec<AvailableCommand>,
    config: Vec<ConfigOption>,
    /// Which setting's choices are open.
    picker: Option<String>,
    /// The second list open beside the Claude model menu.
    model_menu_side: Option<ModelMenuSide>,
    /// The press that closed the model menu, so that it does not open it again.
    model_menu_closed: Option<Point<Pixels>>,
    /// Questions waiting for an answer, the oldest first: tools can run side by side.
    permissions: std::collections::VecDeque<PermissionRequest>,
    permission_scroll: ScrollHandle,
    options_scroll: ScrollHandle,
    write_in: Option<permission::WriteIn>,
    usage: Option<(u64, u64)>,
    turn_usage: Option<TurnUsage>,
    /// The agent's own split of the context, when it reports one.
    categories: Option<Vec<Category>>,
    /// Tokens of the whole conversation, when the agent tells.
    total_usage: Option<TurnUsage>,
    context_menu: ContextMenu,
    /// Tool calls that carry agy's plan, shown as the plan instead of as tools.
    plan_tools: std::collections::HashSet<String>,
    /// Estimated tokens of instruction files and skills, and the MCP server count.
    estimate: Option<Estimate>,
    /// What the parts of the context are made of, when the agent says so.
    context_details: Option<Details>,
    /// Sent while the agent was busy; goes out when its turn ends.
    queued: Option<Draft>,
    last_turn: TurnResult,
    /// A message to send as soon as the turn it interrupted is over.
    interrupting: Option<Said>,
    /// What to do about a usage limit that is used up.
    waiting: limit_wait::Waiting,
    /// The earlier message brought back into the composer, counted from the last.
    recalled: Option<usize>,
    /// A message is waiting for its checkpoint.
    held: bool,
    /// The row the find bar is on.
    found: Option<usize>,
    /// The settings to choose again when the session is reopened. See `keeps_choice`.
    choices: BTreeMap<String, String>,
    /// Images to send with the next message.
    attachments: Vec<Arc<Image>>,
    mention: Option<Mention>,
    /// The project's files and folders, for `@` mentions, and when they were listed.
    files: Option<(Arc<Vec<String>>, Instant)>,
    listing: bool,
    abilities: Abilities,
    exited: bool,
    /// This tab starts as a copy of another conversation.
    fork: Option<ForkFrom>,
    /// The message being changed in place.
    editing: Option<message_actions::Editing>,
    /// The conversation is on its way back to an earlier message.
    going_back: bool,
    /// The agent waits for the user to say whether they trust the folder; see
    /// `render_trust`.
    trust: bool,
    /// What the user was writing in the command line interface is to be moved here, once the
    /// session is open.
    wants_draft: bool,
    /// The command line interface this chat shows, until it is connected.
    cli: Option<agy_cli::Attached>,
    /// A message of the user is being answered.
    prompting: bool,
    work: background::Background,
    side: side_chat::SideChat,
    /// The agent can copy a session into a new one.
    can_fork: bool,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

pub(crate) fn chat_env(agent: AgentKind, cx: &App) -> Vec<(String, String)> {
    let mut env = crate::settings::agent_env(agent, cx);
    env.extend(crate::locate::server_env(agent, cx));
    env
}

/// The Antigravity models in the model menu itself; the rest are under "More models".
const AGY_MODELS: [&str; 3] = ["Gemini Neon", "Gemini Carbon", "Gemini Helium"];

/// Whether a setting is how hard the model thinks: "effort" in Mansio's own servers,
/// "thought_level" in agy.
fn is_effort(option: &ConfigOption) -> bool {
    option.category.as_deref() == Some("thought_level")
}

/// A setting's label in the user's language. Mansio knows the values of the agents it was
/// made for; others name their own.
pub(crate) fn choice_label(
    agent: Option<AgentKind>,
    setting: &str,
    value: &str,
    name: &str,
    cx: &App,
) -> String {
    let key = match (agent, setting, value) {
        (Some(AgentKind::Antigravity), "mode", "default") => "chat-claude-mode-default",
        (Some(AgentKind::Antigravity), "mode", "accept-edits") => "chat-claude-mode-accept-edits",
        (Some(AgentKind::Antigravity), "mode", "auto") => "chat-claude-mode-auto",
        (Some(AgentKind::Antigravity), "mode", "plan") => "chat-claude-mode-plan",
        (Some(AgentKind::Claude), "mode", "default") => "chat-claude-mode-default",
        (Some(AgentKind::Claude), "mode", "acceptEdits") => "chat-claude-mode-accept-edits",
        (Some(AgentKind::Claude), "mode", "auto") => "chat-claude-mode-auto",
        (Some(AgentKind::Claude), "mode", "plan") => "chat-claude-mode-plan",
        (Some(AgentKind::Claude), "mode", "bypassPermissions") => "chat-claude-mode-bypass",
        (_, "effort" | "thought_level", "low") => "chat-claude-effort-low",
        (_, "effort" | "thought_level", "medium") => "chat-claude-effort-medium",
        (_, "effort" | "thought_level", "high") => "chat-claude-effort-high",
        (_, "effort" | "thought_level", "xhigh") => "chat-claude-effort-xhigh",
        (_, "effort" | "thought_level", "max") => "chat-claude-effort-max",
        (Some(AgentKind::Codex), "mode", "read-only") => "chat-codex-mode-read-only",
        (Some(AgentKind::Codex), "mode", "auto") => "chat-codex-mode-auto",
        (Some(AgentKind::Codex), "mode", "full-access") => "chat-codex-mode-full-access",
        (Some(AgentKind::Codex), "mode", "configured") => "chat-codex-mode-configured",
        _ => return name.to_owned(),
    };
    t!(cx, key)
}

impl EventEmitter<ChatEvent> for ChatView {}

/// Other chats may share the agent's process: end this one's part of it.
impl Drop for ChatView {
    fn drop(&mut self) {
        let (Some(client), Some(session_id)) = (&self.client, &self.session_id) else {
            return;
        };
        // The command line interface goes on without the chat.
        if self.shows_cli() {
            return;
        }
        if self.status == Status::Running {
            client.cancel(session_id);
        }
        if self.agent.is_some_and(AgentKind::served_by_mansio) {
            client.close_session(session_id);
        } else if self.abilities.close {
            client.request_close(session_id);
        }
    }
}

impl ChatView {
    /// Starts the agent's ACP server in `cwd`, resuming `resume` if given. A chat that shows
    /// a command line interface waits for [`Self::show_cli`] instead, unless it has to make a
    /// copy of a conversation first.
    pub fn new(
        program: &str,
        cwd: PathBuf,
        resume: Option<String>,
        fork: Option<ForkFrom>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .placeholder(t!(cx, "chat-placeholder"))
        });
        composer.update(cx, |state, cx| state.set_submit_on_enter(true, cx));
        let subscriptions = vec![cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary,
                } => {
                    if !this.pick_mention(window, cx) {
                        this.submit(window, cx);
                        if *secondary {
                            this.send_queued_now(cx);
                        }
                    }
                }
                InputEvent::Change => {
                    this.update_mention(cx);
                    cx.emit(ChatEvent::Drafted);
                    cx.notify()
                }
                _ => {}
            },
        )];
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        let agent = AgentKind::ALL
            .into_iter()
            .find(|agent| agent.acp_program() == Some(program));
        // Claude Code and Codex have no ACP server of their own; Mansio serves them, running
        // `claude` the way the desktop app does and `codex` the way its extension does.
        let (program, args) = match agent {
            Some(agent) if agent.served_by_mansio() => (
                std::env::current_exe()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "mansio".to_owned()),
                vec![
                    match agent {
                        AgentKind::Codex => crate::CODEX_ACP_ARG,
                        _ => crate::CLAUDE_ACP_ARG,
                    }
                    .to_owned(),
                ],
            ),
            _ => (
                agent
                    .and_then(|agent| crate::locate::program(agent, cx))
                    .unwrap_or_else(|| program.to_owned()),
                vec!["acp".to_owned()],
            ),
        };
        let side = side_chat::SideChat::new(window, cx);
        let mut view = Self {
            agent,
            launch: Launch {
                program,
                args,
                working_directory: cwd,
                through_login_shell: true,
                env: agent.map(|agent| chat_env(agent, cx)).unwrap_or_default(),
            },
            resume: None,
            client: None,
            hub: None,
            route: None,
            sender: None,
            history: Vec::new(),
            replay: None,
            session_id: None,
            unnamed: false,
            status: Status::Starting,
            items: Vec::new(),
            scroller,
            composer,
            commands: Vec::new(),
            config: Vec::new(),
            picker: None,
            model_menu_side: None,
            model_menu_closed: None,
            permissions: Default::default(),
            permission_scroll: ScrollHandle::new(),
            options_scroll: ScrollHandle::new(),
            write_in: None,
            usage: None,
            turn_usage: None,
            categories: None,
            total_usage: None,
            context_menu: ContextMenu::default(),
            plan_tools: Default::default(),
            estimate: None,
            context_details: None,
            queued: None,
            last_turn: TurnResult::default(),
            interrupting: None,
            waiting: Default::default(),
            recalled: None,
            held: false,
            found: None,
            choices: BTreeMap::new(),
            attachments: Vec::new(),
            mention: None,
            files: None,
            listing: false,
            abilities: Abilities::default(),
            exited: false,
            fork: None,
            editing: None,
            going_back: false,
            trust: false,
            wants_draft: false,
            cli: None,
            prompting: false,
            work: Default::default(),
            side,
            can_fork: false,
            _tasks: Vec::new(),
            _subscriptions: subscriptions,
        };
        if let Some(updates) = resume.as_deref().and_then(chat_cache::load) {
            for raw in updates {
                if let Ok(update) = serde_json::from_value(raw.clone()) {
                    view.history.push(raw);
                    view.apply(update, cx);
                }
            }
            // The command line interface's comes with the answer, if it has one at all.
            view.replay = (!view.shows_cli()).then(Vec::new);
            view.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        }
        if let Some(fork) = fork {
            for raw in &fork.history {
                if let Ok(update) = serde_json::from_value(raw.clone()) {
                    view.history.push(raw.clone());
                    view.apply(update, cx);
                }
            }
            if !fork.text.is_empty() {
                view.composer.update(cx, |state, cx| {
                    state.set_value(fork.text.clone(), window, cx)
                });
            }
            view.attachments = fork.images.clone();
            view.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
            view.fork = Some(fork);
        }
        view.resume = resume;
        if !view.shows_cli() {
            view.start(window, cx);
        } else {
            view.commands = agy_cli::commands([]);
            if view.makes_copy() {
                view.copy_conversation(cx);
            }
        }
        view.load_times(cx);
        view.estimate_context(cx);
        view
    }

    /// Whether the chat shows the command line interface that runs in the same tab, which
    /// goes on whatever happens to the chat.
    fn shows_cli(&self) -> bool {
        self.agent == Some(AgentKind::Antigravity)
    }

    /// Whether the chat first copies another conversation, and asks for the command line
    /// interface after that.
    pub fn makes_copy(&self) -> bool {
        self.shows_cli()
            && self.resume.is_none()
            && self
                .fork
                .as_ref()
                .is_some_and(|fork| fork.session_id.is_some())
    }

    /// Shows a running command line interface.
    pub fn show_cli(
        &mut self,
        cli: agy_cli::Attached,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cli = Some(cli);
        self.trust = false;
        self.permissions.clear();
        self.start(window, cx);
        cx.notify();
    }

    /// Why there is no command line interface to show.
    pub fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.status = Status::Failed(why);
        cx.notify();
    }

    /// Copies the conversation this tab forks, with agy's own server, since its command line
    /// interface cannot. The server ends when that is done.
    fn copy_conversation(&mut self, cx: &mut Context<Self>) {
        let Some(from) = self.fork.as_ref().and_then(|fork| fork.session_id.clone()) else {
            return;
        };
        self.status = Status::Starting;
        let hub = Hub::spawn(&self.launch);
        let cwd = self.launch.working_directory.clone();
        let task = cx.spawn(async move |this, cx| {
            let result: Result<String, mansio_acp::Error> = async {
                let hub = hub.map_err(|error| mansio_acp::Error::new(&error.to_string()))?;
                hub.initialize().await?;
                let copy = hub.client().fork_session(&from, None, &cwd).await?;
                copy.session_id
                    .ok_or_else(|| mansio_acp::Error::new("the agent did not name the copy"))
            }
            .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(id) => {
                    view.resume = Some(id.clone());
                    cx.emit(ChatEvent::NeedsCli { resume: Some(id) });
                }
                Err(error) => view.failed(error.message, cx),
            });
        });
        self._tasks.push(task);
    }

    /// Estimates what the agent's instruction files and skill list take up, from their size.
    fn estimate_context(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.agent else {
            return;
        };
        let (Some(home), cwd) = (
            mansio_agents::home_dir(),
            self.launch.working_directory.clone(),
        ) else {
            return;
        };
        let task = cx.background_spawn(async move {
            let found = extensions::discover(agent, &home, &cwd);
            // About four bytes a token.
            let mut instructions: Vec<Detail> = found
                .instructions
                .iter()
                .filter_map(|(_, path)| {
                    Some(Detail {
                        name: crate::ui::display_path(path),
                        note: None,
                        tokens: Some(std::fs::metadata(path).ok()?.len() / 4),
                    })
                })
                .collect();
            let mut skills: Vec<Detail> = found
                .skills
                .iter()
                .map(|skill| Detail {
                    name: skill.name.clone(),
                    note: None,
                    tokens: Some((skill.name.len() + skill.description.len() + 24) as u64 / 4),
                })
                .collect();
            let servers = found
                .mcp_servers
                .iter()
                .filter(|server| server.enabled)
                .map(|server| Detail {
                    name: server.name.clone(),
                    note: Some(server.transport.clone()),
                    tokens: None,
                })
                .collect();
            let named = found
                .skills
                .iter()
                .map(|skill| (skill.name.clone(), skill.description.clone()))
                .collect::<Vec<_>>();
            let sum = |list: &[Detail]| list.iter().filter_map(|detail| detail.tokens).sum();
            for list in [&mut instructions, &mut skills] {
                list.sort_by_key(|detail| std::cmp::Reverse(detail.tokens));
            }
            let estimate = Estimate {
                instructions: sum(&instructions),
                skills: sum(&skills),
                details: vec![
                    ("mcp_servers", servers),
                    ("memory_files", instructions),
                    ("skills", skills),
                ],
            };
            (estimate, named)
        });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let (estimate, skills) = task.await;
            let _ = this.update(cx, |view, cx| {
                view.estimate = Some(estimate);
                if view.shows_cli() {
                    view.commands = agy_cli::commands(skills);
                }
                cx.notify();
            });
        }));
    }

    /// The auto-compaction threshold this agent was started with, if Mansio set one.
    fn compact_threshold(&self, capacity: u64) -> Option<u64> {
        self.launch
            .env
            .iter()
            .find(|(key, _)| key == crate::settings::AGY_AUTO_COMPACT_VAR)
            .and_then(|(_, value)| crate::settings::parse_token_limit(value, capacity))
    }

    /// A setting's label in the user's language. Mansio knows the values of the agents it
    /// was made for; others name their own.
    fn choice_label(&self, setting: &str, value: &str, name: &str, cx: &App) -> String {
        choice_label(self.agent, setting, value, name, cx)
    }

    /// The label of an answer to a permission request. Its kind says what it does; an
    /// answer that says more than that, such as which command it is about, keeps its name.
    fn answer_label(&self, option: &PermissionOption, cx: &App) -> String {
        let plain = option.name.split_whitespace().count() <= 2;
        let key = match (self.agent, &*option.kind) {
            (_, "cli") => "chat-show-cli",
            (Some(AgentKind::Antigravity), _) if option.option_id == "skip" => "chat-skip-question",
            (Some(AgentKind::Codex), "allow_always") => "chat-codex-allow-session",
            (_, "allow_once") if plain => "chat-claude-allow",
            (_, "allow_always") if plain => "chat-claude-allow-always",
            (_, "reject_once") if plain => "chat-claude-deny",
            (_, "reject_always") if plain => "chat-deny-always",
            _ => return option.name.clone(),
        };
        t!(cx, key)
    }

    /// Opens or closes the context popover.
    fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.context_menu.open = !self.context_menu.open;
        cx.notify();
    }

    /// Lists or folds what a part of the context is made of.
    pub(crate) fn toggle_context_part(&mut self, id: String, cx: &mut Context<Self>) {
        let expanded = &mut self.context_menu.expanded;
        if !expanded.remove(&id) {
            expanded.insert(id);
        }
        cx.notify();
    }

    pub(crate) fn toggle_threshold_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu.threshold_open = !self.context_menu.threshold_open;
        cx.notify();
    }

    /// Asks the agent to compact the conversation now.
    pub(crate) fn compact(&mut self, cx: &mut Context<Self>) {
        self.context_menu.open = false;
        self.send_text("/compact".to_owned(), cx);
        cx.notify();
    }

    /// Where the user chose this agent to compact on its own, for agents that take it.
    fn auto_compact<'a>(&self, cx: &'a App) -> Option<Option<&'a str>> {
        let settings = crate::settings::get(cx);
        match self.agent? {
            AgentKind::Claude => Some(settings.claude_auto_compact.as_deref()),
            AgentKind::Antigravity => Some(settings.agy_auto_compact.as_deref()),
            _ => None,
        }
    }

    /// Chooses where the agent compacts on its own. It reads that when it starts, so it is
    /// started again with the same conversation.
    pub(crate) fn set_auto_compact(
        &mut self,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu.threshold_open = false;
        cx.notify();
        let Some(agent) = self.agent else {
            return;
        };
        if self.auto_compact(cx) == Some(value.as_deref()) {
            return;
        }
        crate::settings::update(cx, |settings| match agent {
            AgentKind::Claude => settings.claude_auto_compact = value,
            _ => settings.agy_auto_compact = value,
        });
        // It holds from the next start; one now would end what runs in the background.
        if self.status != Status::Ready || self.work.running() > 0 {
            return;
        }
        self.launch.env = chat_env(agent, cx);
        self.resume = self.session_id.clone().filter(|_| !self.items.is_empty());
        if self.resume.is_none() {
            self.session_id = None;
        }
        if let (Some(client), Some(id)) = (&self.client, &self.resume)
            && agent.served_by_mansio()
        {
            client.close_session(id);
        }
        self.restart(window, cx);
    }

    /// The files the agent created in this conversation, the latest first.
    pub fn created_files(&self) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for item in self.items.iter().rev() {
            let Item::Tool { call, .. } = item else {
                continue;
            };
            if call.status != Some(ToolStatus::Completed) {
                continue;
            }
            for content in call.content.iter().flatten() {
                if let ToolCallContent::Diff {
                    path,
                    old_text: None,
                    ..
                } = content
                {
                    let path = self.launch.working_directory.join(path);
                    if !found.contains(&path) {
                        found.push(path);
                    }
                }
            }
        }
        found
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref().filter(|_| !self.unnamed)
    }

    /// The user's messages, oldest first, for the timeline.
    pub fn prompts(&self) -> Vec<Prompt> {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::User(message) => Some(Prompt {
                    text: message.text.clone(),
                    timestamp: message.sent_at,
                }),
                _ => None,
            })
            .collect()
    }

    /// The latest plan, and the tool calls of the latest turn, for the Tasks page.
    pub fn tasks(&self, cx: &App) -> (Option<Vec<PlanEntry>>, Vec<TaskStep>) {
        let plan = self.items.iter().rev().find_map(|item| match item {
            Item::Plan(entries) => Some(entries.clone()),
            _ => None,
        });
        let turn_start = self
            .items
            .iter()
            .rposition(|item| matches!(item, Item::User(_)))
            .unwrap_or(0);
        let steps = self.items[turn_start..]
            .iter()
            .filter_map(|item| match item {
                Item::Tool { call, .. } => Some(TaskStep {
                    title: permission::tool_title(call, cx),
                    icon: tool_icon(call.kind.as_deref().unwrap_or("other")),
                    status: call.status,
                }),
                _ => None,
            })
            .collect();
        (plan, steps)
    }

    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.read(cx).focus_handle(cx)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = match self.cli.take() {
            Some(cli) => cli.connect(),
            None => chat_cache::hub(&self.launch),
        };
        let hub = match hub {
            Ok(hub) => hub,
            Err(error) => {
                self.status = Status::Failed(error.to_string());
                return;
            }
        };
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        self.client = Some(hub.client().clone());
        self.hub = Some(hub.clone());
        self.route = None;
        self.sender = Some(sender.clone());
        self.status = Status::Starting;
        self.exited = false;

        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = receiver.next().await {
                let mut messages = vec![first];
                while let Ok(message) = receiver.try_recv() {
                    messages.push(message);
                }
                let alive = this.update_in(cx, |view, window, cx| {
                    for message in messages {
                        match message {
                            Message::Agent(Event::Update {
                                update: SessionUpdate::Draft { text },
                                ..
                            }) => view.add_to_draft(&text, window, cx),
                            Message::Agent(event) => view.handle_event(event, cx),
                            Message::Ready(result, abilities) => {
                                view.can_fork = abilities.fork;
                                view.abilities = abilities;
                                view.opened(result, window, cx)
                            }
                        }
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        // A loaded session's history arrives before `session/load` answers, so listen
        // first. A new session's ID is known only from the answer.
        // A command line interface has its conversation open already.
        let resume = self.resume.clone().filter(|_| !self.shows_cli());
        if let Some(id) = &resume {
            self.route = Some((id.clone(), hub.subscribe(id, forward(sender.clone()))));
        }
        // A fork happens once, kept until it did; after that the tab resumes its own
        // session.
        let fork = self
            .fork
            .as_ref()
            .filter(|_| resume.is_none() && !self.shows_cli())
            .and_then(|fork| Some((fork.session_id.clone()?, fork.cursor.clone())));
        let cwd = self.launch.working_directory.clone();
        let meta = (self.agent == Some(AgentKind::Claude)).then(|| {
            let settings = settings::get(cx);
            serde_json::json!({"claude": {
                "model": settings.claude_model,
                "effort": settings.claude_effort
            }})
        });
        let setup = cx.spawn(async move |_, _| {
            let mut abilities = Abilities::default();
            let result: Result<SessionSetup, mansio_acp::Error> = async {
                let init = hub.initialize().await?;
                let has = |pointer: &str| {
                    init.pointer(pointer)
                        .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
                };
                abilities = Abilities {
                    fork: has("/agentCapabilities/sessionCapabilities/fork"),
                    images: has("/agentCapabilities/promptCapabilities/image"),
                    embedded: has("/agentCapabilities/promptCapabilities/embeddedContext"),
                    close: has("/agentCapabilities/sessionCapabilities/close"),
                };
                match (&resume, &fork) {
                    (Some(id), _) => {
                        let mut setup = hub.client().load_session(id, &cwd, meta).await?;
                        setup.session_id.get_or_insert_with(|| id.clone());
                        Ok(setup)
                    }
                    (None, Some((from, cursor))) => {
                        hub.client()
                            .fork_session(from, cursor.as_deref(), &cwd)
                            .await
                    }
                    (None, None) => hub.client().new_session(&cwd, meta).await,
                }
            }
            .await;
            // Through the same channel as the updates, so it comes after the history.
            let _ = sender.unbounded_send(Message::Ready(result, abilities));
        });
        self._tasks = vec![events, setup];
    }

    /// The session is open, or failed to open.
    fn opened(
        &mut self,
        result: Result<SessionSetup, mansio_acp::Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(setup) => {
                let back_to = self.fork.take().and_then(|fork| fork.back_to);
                self.config = setup.config_options;
                if let Some(id) = setup.session_id {
                    if self.route.as_ref().is_none_or(|(routed, _)| *routed != id)
                        && let (Some(hub), Some(sender)) = (&self.hub, &self.sender)
                    {
                        let route = hub.subscribe(&id, forward(sender.clone()));
                        self.route = Some((id.clone(), route));
                    }
                    let meta = setup.meta.as_ref();
                    self.unnamed = meta
                        .and_then(|meta| meta.pointer("/mansio/begins"))
                        .is_some_and(|begins| begins == true);
                    self.session_id = Some(id.clone());
                    if !self.unnamed {
                        self.named(id, cx);
                    }
                }
                if let Some(target) = back_to {
                    return self.go_back_in_copy(target, window, cx);
                }
                // A fork's history, when the agent sends it (Mansio's own servers do),
                // replaces the copy the tab started with.
                let forked = setup
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.pointer("/mansio/history"))
                    .and_then(Value::as_array)
                    .map(|history| {
                        history
                            .iter()
                            .filter_map(|raw| {
                                Some((serde_json::from_value(raw.clone()).ok()?, raw.clone()))
                            })
                            .collect::<Vec<_>>()
                    });
                if let Some(replay) = self.replay.take().or(forked) {
                    // Replace the local copy with the agent's own history.
                    self.items.clear();
                    self.editing = None;
                    self.plan_tools.clear();
                    self.history.clear();
                    self.scroller
                        .update(cx, |scroller, cx| scroller.reset(0, cx));
                    for (update, raw) in replay {
                        self.history.push(raw);
                        self.apply(update, cx);
                    }
                    self.scroller
                        .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
                }
                self.save_copy();
                self.load_times(cx);
                self.choose_again(cx);
                self.take_draft();
            }
            Err(error) if error.message == mansio_agy::Problem::NotTrusted.code() => {
                self.trust = true;
            }
            Err(error) => {
                // Keep showing the local copy, if there is one.
                self.replay = None;
                let error = self.explain(error, cx);
                if !matches!(self.status, Status::Failed(_)) {
                    self.status = Status::Failed(error.message);
                }
            }
        }
        cx.notify();
    }

    /// The conversation has an ID by which the agent can open it again.
    fn named(&mut self, id: String, cx: &mut Context<Self>) {
        self.unnamed = false;
        self.session_id = Some(id.clone());
        self.resume = Some(id.clone());
        cx.emit(ChatEvent::Session(id));
    }

    /// Asks the command line interface again for all it has.
    fn open_again(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(sender)) = (self.client.clone(), self.sender.clone()) else {
            return;
        };
        self.status = Status::Starting;
        self.trust = false;
        self.permissions.clear();
        self.stop_editing(cx);
        let abilities = self.abilities;
        let cwd = self.launch.working_directory.clone();
        self._tasks.push(cx.spawn(async move |_, _| {
            let result = client.new_session(&cwd, None).await;
            let _ = sender.unbounded_send(Message::Ready(result, abilities));
        }));
        cx.notify();
    }

    /// The chat is on screen again after the command line interface was, where the user may
    /// have answered whether they trust the folder.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.wants_draft = true;
        if self.trust {
            self.open_again(cx);
        } else if self.session_id.is_some() && !matches!(self.status, Status::Starting) {
            self.take_draft();
        }
    }

    /// The command line interface is on screen, and keeps what is written there.
    pub fn hidden(&mut self) {
        self.wants_draft = false;
    }

    /// Has the command line interface hand over what the user was writing there.
    fn take_draft(&mut self) {
        if let Some(client) = self.client.as_ref().filter(|_| self.wants_draft) {
            client.take_draft();
            self.wants_draft = false;
        }
    }

    /// An error in the user's language, where Mansio knows it.
    fn explain(&self, mut error: mansio_acp::Error, cx: &App) -> mansio_acp::Error {
        use mansio_agy::Problem;
        let known = Problem::ALL
            .into_iter()
            .find(|problem| problem.code() == error.message);
        if let Some(problem) = known {
            error.message = match problem {
                Problem::Asks => t!(cx, "agy-problem-asks"),
                Problem::NotTyped => t!(cx, "agy-problem-not-typed"),
                Problem::NotTaken => t!(cx, "agy-problem-not-taken"),
                Problem::Page => t!(cx, "agy-problem-page"),
                Problem::NotChanged => t!(cx, "agy-problem-not-changed"),
                Problem::NoList => t!(cx, "agy-problem-no-list"),
                Problem::NotFound => t!(cx, "agy-problem-not-found"),
                Problem::NotRemoved => t!(cx, "agy-problem-not-removed"),
                Problem::Busy => t!(cx, "agy-problem-busy"),
                Problem::NotTrusted => t!(cx, "agy-problem-not-trusted"),
                Problem::NoOutput => t!(cx, "agy-problem-no-output"),
                Problem::Limit => t!(cx, "chat-limit-title"),
                Problem::Unknown => t!(cx, "agy-problem-unknown"),
            };
        }
        error
    }

    /// Says what went wrong with something the user asked for.
    fn complain(&mut self, error: mansio_acp::Error, cx: &mut Context<Self>) {
        if error.message == mansio_agy::Problem::Page.code() {
            cx.emit(ChatEvent::ShowCli);
        }
        let text = self.explain(error, cx).message;
        self.push(Item::Notice { text, error: true }, cx);
    }

    /// The user's choices, to save with the tab.
    pub fn choices(&self) -> &BTreeMap<String, String> {
        &self.choices
    }

    /// Finds the messages that contain `query`, whatever its case, and shows the one `step`
    /// leads to. An empty query ends the search.
    pub fn find(&mut self, query: &str, step: Step, cx: &mut Context<Self>) -> Found {
        let query = query.to_lowercase();
        let matches: Vec<usize> = if query.is_empty() {
            Vec::new()
        } else {
            (0..self.items.len())
                .filter(|&index| self.items[index].contains(&query))
                .collect()
        };
        let current = crate::find::step_through(&matches, self.found, step);
        self.found = current.map(|current| matches[current]);
        if let Some(index) = self.found {
            // The match may be in the folded part.
            if let Some(Item::Thought { expanded, .. } | Item::Tool { expanded, .. }) =
                self.items.get_mut(index)
                && !*expanded
            {
                *expanded = true;
                self.changed(index, cx);
            }
            self.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_item(index, cx));
        }
        cx.notify();
        Found {
            current: current.map_or(0, |current| current + 1),
            total: matches.len(),
        }
    }

    /// The message being written.
    pub fn draft(&self, cx: &App) -> String {
        self.composer.read(cx).value().to_string()
    }

    pub fn restore_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Sends a message as soon as the agent can take it.
    pub fn send_when_ready(&mut self, text: String) {
        self.queued = Some(Draft::text(text));
    }

    pub(crate) fn last_turn(&self) -> TurnResult {
        self.last_turn
    }

    /// Whether the agent did not start, or stopped.
    pub fn is_broken(&self) -> bool {
        matches!(self.status, Status::Failed(_))
    }

    /// What the agent offers in the pickers, but for the mode and the models under "More
    /// models".
    pub fn offers(&self) -> Vec<Offer> {
        let choices = |option: &ConfigOption| {
            let choices = option.options.iter();
            choices
                .filter(|choice| option.id != "model" || !self.is_extra_model(choice))
                .map(|choice| (choice.value.clone(), choice.name.clone()))
                .collect()
        };
        self.config
            .iter()
            .filter(|option| option.id == "model" || is_effort(option))
            .map(|option| Offer {
                setting: option.id.clone(),
                choices: choices(option),
            })
            .collect()
    }

    /// Hands over the choices saved with the tab, before the session is open.
    pub fn restore_choices(&mut self, choices: BTreeMap<String, String>) {
        self.choices = choices;
    }

    /// Whether a choice outlives the agent's process. A mode that asks for nothing does
    /// not: the user has to choose it again. Only the modes Mansio serves are known.
    fn keeps_choice(agent: Option<AgentKind>, setting: &str, value: &str) -> bool {
        setting != "mode"
            || match agent {
                Some(AgentKind::Claude) => value != "bypassPermissions",
                Some(AgentKind::Codex) => value != "full-access",
                // Every mode of agy asks before what may do harm. One added later may not.
                Some(AgentKind::Antigravity) => {
                    ["default", "accept-edits", "auto", "plan"].contains(&value)
                }
                _ => false,
            }
    }

    /// Makes the choices saved with the tab again, since agents reopen a session with their
    /// defaults, then lets messages through.
    fn choose_again(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(String, String)> = self
            .choices
            .iter()
            .filter(|(setting, value)| {
                Self::keeps_choice(self.agent, setting, value)
                    && self.config.iter().any(|option| {
                        option.id == **setting
                            && option.current() != Some(value.as_str())
                            && option.options.iter().any(|choice| choice.value == **value)
                    })
            })
            .map(|(setting, value)| (setting.clone(), value.clone()))
            .collect();
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return self.ready(cx);
        };
        // A command line interface was started with them.
        if wanted.is_empty() || self.shows_cli() {
            return self.ready(cx);
        }
        let task = cx.spawn(async move |this, cx| {
            for (setting, value) in wanted {
                let result = client
                    .set_config_option(&session_id, &setting, &value)
                    .await;
                let _ = this.update(cx, |view, cx| match result {
                    Ok(options) if !options.is_empty() => view.config = options,
                    Ok(_) => {}
                    Err(error) => view.push(
                        Item::Notice {
                            text: error.message,
                            error: true,
                        },
                        cx,
                    ),
                });
            }
            let _ = this.update(cx, |view, cx| {
                if view.status == Status::Starting {
                    view.ready(cx);
                }
            });
        });
        self._tasks.push(task);
    }

    fn ready(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Ready;
        self.interrupting = None;
        self.send_waiting(cx);
        cx.notify();
    }

    /// Writes the local copy of the conversation.
    fn save_copy(&self) {
        if let Some(id) = &self.session_id
            && !self.history.is_empty()
        {
            chat_cache::save(id, self.history.clone());
        }
    }

    /// Restarts the agent after it stopped or failed to start.
    pub fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.client = None;
        self.hub = None;
        self.route = None;
        self.sender = None;
        self.replay = None;
        self.editing = None;
        self.permissions.clear();
        self.work = Default::default();
        self.trust = false;
        self.exited = false;
        // What a command line interface has of the conversation comes with its answer.
        if !self.shows_cli() || self.resume.is_none() {
            self.history.clear();
            self.plan_tools.clear();
            self.items.clear();
            self.scroller
                .update(cx, |scroller, cx| scroller.reset(0, cx));
        }
        if !self.shows_cli() {
            self.side.forget_copy();
            self.start(window, cx);
        } else if self.makes_copy() {
            self.copy_conversation(cx);
        } else {
            self.status = Status::Starting;
            cx.emit(ChatEvent::NeedsCli {
                resume: self.resume.clone(),
            });
        }
        cx.notify();
    }

    /// The session's process ended; the user can start it again.
    fn ended(&mut self, output: &str, cx: &mut Context<Self>) {
        self.exited = true;
        self.permissions.clear();
        self.work = Default::default();
        let message = last_lines(output, 6);
        self.status = Status::Failed(if message.is_empty() {
            t!(cx, "chat-agent-stopped")
        } else {
            message
        });
        cx.emit(ChatEvent::Exited);
        cx.notify();
    }

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Update {
                session_id,
                update,
                raw,
            } => {
                if let Some((routed, _)) = &self.route
                    && *routed != session_id
                {
                    return;
                }
                if let SessionUpdate::SessionClosed { message } = &update {
                    self.ended(message, cx);
                    return;
                }
                // These say how things are now; they are not part of the history.
                match update {
                    SessionUpdate::OwnTurn {
                        running,
                        usage_limit,
                    } => {
                        return self.own_turn_changed(running, usage_limit, cx);
                    }
                    SessionUpdate::BackgroundTasks { tasks } => {
                        return self.tasks_changed(tasks, cx);
                    }
                    SessionUpdate::ConversationBegan { id } => return self.named(id, cx),
                    SessionUpdate::HistoryChanged => {
                        cx.emit(ChatEvent::Rewound);
                        return self.open_again(cx);
                    }
                    _ => {}
                }
                if let Some(replay) = &mut self.replay {
                    replay.push((update, raw));
                    return;
                }
                self.history.push(raw);
                self.apply(update, cx);
                cx.emit(ChatEvent::Activity);
            }
            Event::Permission(request) => {
                if self.permissions.is_empty() {
                    self.reset_permission_scroll();
                }
                self.permissions.push_back(request);
                cx.emit(ChatEvent::NeedsPermission);
            }
            // Answered where the agent asked it.
            Event::Withdrawn { request_id, .. } => {
                if self
                    .permissions
                    .front()
                    .is_some_and(|r| r.request_id == request_id)
                {
                    self.reset_permission_scroll();
                }
                self.permissions
                    .retain(|request| request.request_id != request_id);
                cx.emit(ChatEvent::Activity);
            }
            Event::Closed { stderr } => {
                self.client = None;
                self.ended(&stderr, cx);
            }
        }
        cx.notify();
    }

    fn apply(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::UserMessageChunk {
                content,
                message_id,
                meta,
            } => {
                let sent_at = meta
                    .as_ref()
                    .and_then(|meta| meta.pointer("/mansio/time"))
                    .and_then(Value::as_i64);
                let image = match &content {
                    ContentBlock::Image { mime_type, data } => decode_image(mime_type, data),
                    _ => None,
                };
                let text = if image.is_some() {
                    String::new()
                } else {
                    content.text()
                };
                match self.items.last_mut() {
                    // History replays a message as one or more chunks.
                    Some(Item::User(existing))
                        if if message_id.is_none() {
                            self.status == Status::Starting
                        } else {
                            existing.message_id == message_id
                        } =>
                    {
                        existing.text.push_str(&text);
                        existing.images.extend(image);
                        self.changed(self.items.len() - 1, cx);
                    }
                    _ => {
                        let history_at = self.history.len().saturating_sub(1);
                        self.push(
                            Item::User(UserMessage {
                                text,
                                images: image.into_iter().collect(),
                                sent_at,
                                message_id,
                                cursor: None,
                                history_at,
                            }),
                            cx,
                        )
                    }
                }
            }
            SessionUpdate::CursorUpdate {
                cursor_id,
                capabilities,
                anchor,
            } => {
                let Some(anchor) = anchor
                    .filter(|anchor| anchor.kind == "user_message" && anchor.position == "before")
                else {
                    return;
                };
                let can = |name: &str| {
                    capabilities
                        .as_ref()
                        .and_then(|capabilities| capabilities.get(name))
                        .is_some_and(|value| !value.is_null())
                };
                let cursor = Cursor {
                    id: cursor_id,
                    fork: can("fork"),
                    rewind: can("rewind"),
                };
                if let Some(index) = self.items.iter().rposition(|item| {
                    matches!(item, Item::User(message)
                        if message.message_id.is_some()
                            && message.message_id == anchor.message_id)
                }) && let Item::User(message) = &mut self.items[index]
                {
                    message.cursor = Some(cursor);
                    self.changed(index, cx);
                }
            }
            SessionUpdate::AgentMessageChunk {
                content,
                message_id,
            } => {
                let text = content.text();
                if let Some(Item::Assistant {
                    message_id: last_id,
                    text: state,
                    source,
                }) = self.items.last_mut()
                    && *last_id == message_id
                {
                    source.push_str(&text);
                    let state = state.clone();
                    state.update(cx, |state, cx| state.push_str(&text, cx));
                    self.changed(self.items.len() - 1, cx);
                } else if !text.trim().is_empty() {
                    let state = cx.new(|cx| TextViewState::markdown(text.trim_start(), cx));
                    self.push(
                        Item::Assistant {
                            message_id,
                            text: state,
                            source: text.trim_start().to_owned(),
                        },
                        cx,
                    );
                }
            }
            SessionUpdate::AgentThoughtChunk {
                content,
                message_id,
            } => {
                let text = content.text();
                if let Some(Item::Thought {
                    message_id: last_id,
                    text: existing,
                    ..
                }) = self.items.last_mut()
                    && *last_id == message_id
                {
                    existing.push_str(&text);
                    self.changed(self.items.len() - 1, cx);
                } else if !text.trim().is_empty() {
                    self.push(
                        Item::Thought {
                            message_id,
                            text,
                            expanded: false,
                        },
                        cx,
                    );
                }
            }
            SessionUpdate::ToolCall(call) | SessionUpdate::ToolCallUpdate(call)
                if steps_plan(&call).is_some() || self.plan_tools.contains(&call.tool_call_id) =>
            {
                // agy keeps its plan with a tool; show it as the plan.
                self.plan_tools.insert(call.tool_call_id.clone());
                if let Some(entries) = steps_plan(&call) {
                    self.apply(SessionUpdate::Plan { entries }, cx);
                }
            }
            SessionUpdate::ToolCall(call) | SessionUpdate::ToolCallUpdate(call) => {
                let found = self.items.iter().rposition(|item| {
                    matches!(item, Item::Tool { call: existing, .. }
                        if existing.tool_call_id == call.tool_call_id)
                });
                match found {
                    Some(index) => {
                        if let Item::Tool { call: existing, .. } = &mut self.items[index] {
                            merge(existing, call);
                        }
                        self.changed(index, cx);
                    }
                    None => self.push(
                        Item::Tool {
                            call: Box::new(call),
                            expanded: false,
                        },
                        cx,
                    ),
                }
            }
            SessionUpdate::Plan { entries } => {
                let since_user = self
                    .items
                    .iter()
                    .rposition(|item| matches!(item, Item::User(_)))
                    .map_or(0, |index| index + 1);
                let found = self.items[since_user..]
                    .iter()
                    .position(|item| matches!(item, Item::Plan(_)))
                    .map(|offset| since_user + offset);
                match found {
                    Some(index) => {
                        self.items[index] = Item::Plan(entries);
                        self.changed(index, cx);
                    }
                    None => self.push(Item::Plan(entries), cx),
                }
            }
            SessionUpdate::AvailableCommandsUpdate { available_commands } => {
                self.commands = available_commands;
            }
            SessionUpdate::CurrentModeUpdate { current_mode_id } => {
                if let Some(option) = self.config.iter_mut().find(|option| option.id == "mode") {
                    option.current_value = Some(current_mode_id.into());
                }
            }
            SessionUpdate::ConfigOptionUpdate { config_options } => {
                self.config = config_options;
                // The agent has moved on from the user's choice, as when a plan is approved.
                if self.status != Status::Starting {
                    let config = &self.config;
                    let before = self.choices.len();
                    let is_now = |setting: &str, value: &str| {
                        config
                            .iter()
                            .any(|option| option.id == setting && option.current() == Some(value))
                    };
                    // Claude Code plans with Sonnet where Haiku was chosen, and goes back
                    // to Haiku after that.
                    let plans = self.agent == Some(AgentKind::Claude) && is_now("mode", "plan");
                    self.choices.retain(|setting, value| {
                        (plans && setting == "model")
                            || is_now(setting, value)
                            || !config.iter().any(|option| option.id == *setting)
                    });
                    if self.choices.len() != before {
                        cx.emit(ChatEvent::Configured);
                    }
                }
            }
            SessionUpdate::SessionInfoUpdate { title } => {
                if let Some(title) = title.filter(|title| !title.trim().is_empty()) {
                    cx.emit(ChatEvent::Title(title));
                }
            }
            SessionUpdate::UsageUpdate { used, size, meta } => {
                self.usage = (size > 0).then_some((used, size));
                if let Some(turn) = meta.as_ref().and_then(TurnUsage::from_meta) {
                    self.turn_usage = Some(turn);
                }
                if let Some(total) = meta.as_ref().and_then(TurnUsage::total_from_meta) {
                    self.total_usage = Some(total);
                }
                if let Some(categories) = meta.as_ref().and_then(Category::from_meta) {
                    self.categories = Some(categories);
                }
                if let Some(details) = meta.as_ref().and_then(chat_context::details_from_meta) {
                    self.context_details = Some(details);
                }
                self.context_menu.updated_at = Some(crate::workspace::now_secs());
            }
            // All but the last are handled as they arrive.
            SessionUpdate::SessionClosed { .. }
            | SessionUpdate::OwnTurn { .. }
            | SessionUpdate::BackgroundTasks { .. }
            | SessionUpdate::HistoryChanged
            | SessionUpdate::ConversationBegan { .. }
            | SessionUpdate::Draft { .. }
            | SessionUpdate::Unknown => {}
        }
    }

    fn push(&mut self, item: Item, cx: &mut Context<Self>) {
        self.items.push(item);
        // An answer shows its copy button only while nothing of the same turn follows it.
        if let Some(previous) = self.items.len().checked_sub(2) {
            self.changed(previous, cx);
        }
        self.scroller
            .update(cx, |scroller, cx| scroller.append(1, cx));
    }

    fn changed(&mut self, index: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(index..index + 1, cx);
        });
    }

    // ----- Rewind and fork -----------------------------------------------------------

    /// Whether the agent can copy this conversation into a new session.
    pub fn can_fork(&self) -> bool {
        self.can_fork && self.session_id.is_some() && !self.unnamed
    }

    /// Copies the whole conversation into a new tab.
    pub fn fork_all(&self, cx: &mut Context<Self>) -> bool {
        let Some(session_id) = self.session_id.clone().filter(|_| self.can_fork()) else {
            return false;
        };
        cx.emit(ChatEvent::Fork(ForkFrom {
            session_id: Some(session_id),
            cursor: None,
            back_to: None,
            history: self.history.clone(),
            text: String::new(),
            images: Vec::new(),
        }));
        true
    }

    // ----- Sending -------------------------------------------------------------------

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.picker = None;
        self.mention = None;
        let draft = Draft {
            text,
            images: std::mem::take(&mut self.attachments),
        };
        match self.status {
            Status::Ready => self.send(draft, cx),
            Status::Starting | Status::Running => self.queue(draft),
            Status::Failed(_) => {
                self.queue(draft);
                self.restart(window, cx);
            }
        }
        cx.notify();
    }

    /// Adds `text` to the message being written, for the user to read and send.
    pub fn insert_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.add_to_draft(text, window, cx);
        self.composer
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn add_to_draft(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.composer.read(cx).value().to_string();
        let value = if current.trim().is_empty() {
            text.to_owned()
        } else {
            format!("{}\n\n{text}", current.trim_end())
        };
        self.composer
            .update(cx, |state, cx| state.set_value(value, window, cx));
        cx.emit(ChatEvent::Drafted);
        cx.notify();
    }

    /// Sends a message the way the user would type it, for quick actions.
    pub fn send_text(&mut self, text: String, cx: &mut Context<Self>) {
        match self.status {
            Status::Ready => self.send(Draft::text(text), cx),
            _ => self.queue(Draft::text(text)),
        }
        cx.notify();
    }

    /// Keeps a message until the agent can take it, together with those already waiting.
    fn queue(&mut self, draft: Draft) {
        self.queued = Some(match self.queued.take() {
            Some(earlier) => earlier.then(draft),
            None => draft,
        });
    }

    /// Sends what waits, now that the agent can take it.
    fn send_waiting(&mut self, cx: &mut Context<Self>) {
        if let Some(said) = self.interrupting.take() {
            self.deliver(said, cx);
        } else if let Some(draft) = self.queued.take() {
            self.send(draft, cx);
        }
    }

    /// Sends the waiting message without letting the agent finish first. Agents that take
    /// messages while they work get it that way, so that what runs in the background goes
    /// on; the others are stopped for it.
    fn send_queued_now(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return;
        };
        if self.status != Status::Running || self.held || self.interrupting.is_some() {
            return;
        }
        let Some(draft) = self.queued.take() else {
            return;
        };
        let said = self.say(draft, cx);
        // While it waited, it was kept as the draft.
        cx.emit(ChatEvent::Drafted);
        // Commands are the agent's own, and only work by themselves.
        if said.text.starts_with('/') {
            self.interrupt_for(said, cx);
            return;
        }
        self._tasks.push(cx.spawn(async move |this, cx| {
            let sent = client
                .send_now(&session_id, said.prompt.clone(), &said.message_id)
                .await;
            if sent.is_err() {
                let _ = this.update(cx, |view, cx| match view.status {
                    Status::Ready => view.deliver(said, cx),
                    Status::Running => view.interrupt_for(said, cx),
                    Status::Starting | Status::Failed(_) => {}
                });
            }
        }));
        cx.notify();
    }

    /// Stops the turn, and sends the message once it is over.
    fn interrupt_for(&mut self, said: Said, cx: &mut Context<Self>) {
        self.interrupting = Some(said);
        self.interrupt(cx);
    }

    /// Puts the waiting message back into the composer, before what is there.
    fn edit_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(queued) = self.queued.take() else {
            return;
        };
        self.put_back(queued, window, cx);
    }

    fn put_back(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let current = Draft {
            text: self.draft(cx),
            images: std::mem::take(&mut self.attachments),
        };
        let Draft { text, images } = draft.then(current);
        self.attachments = images;
        self.composer
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
    }

    /// The message that waits for the agent, with ways to change or drop it.
    fn render_queued(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let queued = self.queued.as_ref()?;
        let mut text = crate::ui::preview(&queued.text);
        if text.is_empty() {
            text = t!(cx, "chat-queued-images");
        }
        Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme::border())
                .text_size(theme::small())
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::faint())
                        .child(t!(cx, "chat-queued")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::muted())
                        .child(text),
                )
                .when(self.status == Status::Running, |row| {
                    row.child(
                        crate::ui::button("queued-now", t!(cx, "chat-queued-now"))
                            .tooltip(crate::ui::tip(t!(cx, "chat-queued-now-hint"), ""))
                            .on_click(cx.listener(|this, _, _, cx| this.send_queued_now(cx))),
                    )
                })
                .child(
                    crate::ui::button("queued-edit", t!(cx, "chat-queued-edit")).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.edit_queued(window, cx);
                            this.focus(window, cx);
                        }),
                    ),
                )
                .child(
                    crate::ui::button("queued-remove", t!(cx, "chat-queued-remove")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.queued = None;
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
        )
    }

    // ----- Mentions and attachments ---------------------------------------------------

    /// Follows the `@` mention being typed, listing the project's files when one starts.
    fn update_mention(&mut self, cx: &mut Context<Self>) {
        let state = self.composer.read(cx);
        let found = mention_at(&state.value(), state.cursor());
        self.mention = found.map(|(start, query)| {
            let selected = match &self.mention {
                Some(mention) if mention.start == start && mention.query == query => {
                    mention.selected
                }
                _ => 0,
            };
            Mention {
                start,
                query,
                selected,
            }
        });
        if self.mention.is_some() {
            self.list_files(cx);
        }
    }

    /// Lists the project's files in the background, unless a recent list is at hand.
    fn list_files(&mut self, cx: &mut Context<Self>) {
        let fresh = self
            .files
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed().as_secs() < 10);
        if fresh || self.listing {
            return;
        }
        self.listing = true;
        let cwd = self.launch.working_directory.clone();
        let task = cx.background_spawn(async move {
            let (files, _) = crate::side_panel::list_files(&cwd);
            with_folders(files)
        });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let files = task.await;
            let _ = this.update(cx, |view, cx| {
                view.listing = false;
                view.files = Some((Arc::new(files), Instant::now()));
                cx.notify();
            });
        }));
    }

    /// The files that match the mention being typed.
    fn mention_matches(&self) -> Vec<String> {
        match (&self.mention, &self.files) {
            (Some(mention), Some((files, _))) => match_files(files, &mention.query, MENTION_ROWS),
            _ => Vec::new(),
        }
    }

    /// Puts the chosen file in place of the mention being typed. Returns whether the
    /// popup was open to choose from.
    fn pick_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let matches = self.mention_matches();
        let Some(mention) = &self.mention else {
            return false;
        };
        let Some(path) = matches.get(mention.selected.min(matches.len().saturating_sub(1))) else {
            return false;
        };
        self.insert_mention(mention.start, path.clone(), window, cx);
        true
    }

    fn insert_mention(
        &mut self,
        start: usize,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = format!("{} ", mention_text(&path));
        self.composer.update(cx, |state, cx| {
            let cursor = state.cursor();
            state.set_selected_range(start..cursor, cx);
            state.replace(text, window, cx);
        });
        self.mention = None;
        cx.notify();
    }

    /// Moves the choice in the mention popup; `false` when it is not open.
    fn move_mention(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let count = self.mention_matches().len();
        let Some(mention) = self.mention.as_mut().filter(|_| count > 0) else {
            return false;
        };
        mention.selected = (mention.selected as isize + by).rem_euclid(count as isize) as usize;
        cx.notify();
        true
    }

    /// Brings an earlier message back into the composer, as shells do: ↑ goes back, ↓ comes
    /// forward again. Only while nothing else is written there.
    fn recall(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let sent: Vec<&str> = self
            .items
            .iter()
            .rev()
            .filter_map(|item| match item {
                Item::User(message) if !message.text.trim().is_empty() => {
                    Some(message.text.as_str())
                }
                _ => None,
            })
            .collect();
        let written = self.draft(cx);
        let current = self
            .recalled
            .filter(|index| sent.get(*index) == Some(&written.as_str()));
        let next = match recall_step(current, written.is_empty(), back, sent.len()) {
            Some(next) => next,
            None => return false,
        };
        let text = next.map(|index| sent[index].to_owned()).unwrap_or_default();
        self.recalled = next;
        self.composer
            .update(cx, |state, cx| state.set_value(text, window, cx));
        cx.notify();
        true
    }

    /// Adds files the user dropped or chose: images become attachments, other files
    /// and folders are mentioned in the text.
    pub fn add_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.launch.working_directory.clone();
        let mut mentions = String::new();
        for path in paths {
            if self.abilities.images
                && let Some(format) = image_format(&path)
            {
                match std::fs::read(&path) {
                    Ok(bytes) => self.attach(Image::from_bytes(format, bytes), cx),
                    Err(error) => self.push(
                        Item::Notice {
                            text: error.to_string(),
                            error: true,
                        },
                        cx,
                    ),
                }
                continue;
            }
            let shown = path
                .strip_prefix(&cwd)
                .ok()
                .filter(|relative| !relative.as_os_str().is_empty())
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let shown = if path.is_dir() {
                format!("{shown}/")
            } else {
                shown
            };
            mentions.push_str(&mention_text(&shown));
            mentions.push(' ');
        }
        if !mentions.is_empty() {
            self.composer.update(cx, |state, cx| {
                let before = state.value();
                let cursor = state.cursor();
                let needs_space = before[..cursor.min(before.len())]
                    .chars()
                    .next_back()
                    .is_some_and(|last| !last.is_whitespace());
                let text = if needs_space {
                    format!(" {mentions}")
                } else {
                    mentions
                };
                state.insert(text, window, cx);
            });
        }
        self.focus(window, cx);
        cx.notify();
    }

    /// Adds a picture of a page in the browser, and its address to the text.
    pub fn attach_page(
        &mut self,
        picture: Image,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.attach(picture, cx);
        self.composer.update(cx, |state, cx| {
            if !state.value().contains(url) {
                let space = if state.value().is_empty() { "" } else { " " };
                state.insert(format!("{space}{url} "), window, cx);
            }
        });
        self.focus(window, cx);
        cx.notify();
    }

    fn attach(&mut self, image: Image, cx: &mut Context<Self>) {
        let supported = matches!(
            image.format(),
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp
        );
        let problem = if !self.abilities.images {
            Some(t!(cx, "chat-images-unsupported"))
        } else if !supported {
            Some(t!(cx, "chat-image-format"))
        } else if image.bytes().len() > IMAGE_LIMIT {
            Some(t!(cx, "chat-image-too-large"))
        } else {
            None
        };
        match problem {
            Some(text) => self.push(Item::Notice { text, error: true }, cx),
            None => {
                let image = Arc::new(image);
                if !self
                    .attachments
                    .iter()
                    .any(|known| known.id() == image.id())
                {
                    self.attachments.push(image);
                }
            }
        }
        cx.notify();
    }

    /// Takes images and files from the clipboard. Returns whether there were any; text
    /// is left to the composer.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let mut images = Vec::new();
        let mut paths = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => images.push(image.clone()),
                ClipboardEntry::ExternalPaths(external) => {
                    paths.extend(external.paths().iter().cloned())
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if images.is_empty() && paths.is_empty() {
            return false;
        }
        for image in images {
            self.attach(image, cx);
        }
        if !paths.is_empty() {
            self.add_paths(paths, window, cx);
        }
        true
    }

    /// Opens the file chooser for files and folders to add.
    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: None,
        });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update_in(cx, |view, window, cx| view.add_paths(paths, window, cx));
            }
        }));
    }

    /// The message as ACP content: its text, the files it mentions (their text, where the
    /// agent takes it, so it need not read them), and its images.
    fn prompt_blocks(&self, text: &str, images: &[Arc<Image>]) -> Vec<Value> {
        let mut blocks = vec![text_block(text)];
        let cwd = &self.launch.working_directory;
        for mentioned in mentions(text) {
            let path = cwd.join(&mentioned);
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let uri = format!("file://{}", path.to_string_lossy());
            let embedded = (self.abilities.embedded && meta.is_file() && meta.len() <= EMBED_LIMIT)
                .then(|| std::fs::read_to_string(&path).ok())
                .flatten();
            blocks.push(match embedded {
                Some(body) => serde_json::json!({
                    "type": "resource",
                    "resource": {"uri": uri, "mimeType": "text/plain", "text": body}
                }),
                None => serde_json::json!({
                    "type": "resource_link", "uri": uri, "name": mentioned
                }),
            });
        }
        blocks.extend(images.iter().map(|image| image_block(image)));
        blocks
    }

    fn send(&mut self, draft: Draft, cx: &mut Context<Self>) {
        if self.client.is_none() || self.session_id.is_none() {
            self.queued = Some(draft);
            return;
        }
        let said = self.say(draft, cx);
        self.deliver(said, cx);
    }

    /// Adds the user's message to the conversation, for the agent to get next.
    fn say(&mut self, draft: Draft, cx: &mut Context<Self>) -> Said {
        let Draft { text, images } = draft;
        let message_id = uuid::Uuid::new_v4().to_string();
        let prompt = self.prompt_blocks(&text, &images);
        let now = crate::workspace::now_secs();
        let meta = serde_json::json!({"mansio": {"time": now}});
        self.push(
            Item::User(UserMessage {
                text: text.clone(),
                images: images.clone(),
                sent_at: Some(now),
                message_id: Some(message_id.clone()),
                cursor: None,
                history_at: self.history.len(),
            }),
            cx,
        );
        // The agent does not repeat the user's message; keep it as its replay would.
        if !text.is_empty() {
            self.history.push(serde_json::json!({
                "sessionUpdate": "user_message_chunk",
                "messageId": message_id,
                "_meta": meta,
                "content": text_block(&text)
            }));
        }
        for image in &images {
            self.history.push(serde_json::json!({
                "sessionUpdate": "user_message_chunk",
                "messageId": message_id,
                "_meta": meta,
                "content": image_block(image)
            }));
        }
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        Said {
            text: text.trim().to_owned(),
            prompt,
            message_id,
        }
    }

    /// Gives the agent a message, which begins a turn.
    fn deliver(&mut self, said: Said, cx: &mut Context<Self>) {
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return;
        };
        let Said {
            text,
            prompt,
            message_id,
        } = said;
        self.stop_waiting(cx);
        self.status = Status::Running;
        self.prompting = true;
        let (sender, released) = futures::channel::oneshot::channel();
        self.held = true;
        cx.emit(ChatEvent::Submitted {
            hold: Hold(std::rc::Rc::new(std::cell::RefCell::new(Some(sender)))),
        });
        cx.emit(ChatEvent::Busy);
        // agy compacts silently; remember the usage to report the result.
        let compact_from = (text == "/compact").then_some(self.usage).flatten();
        let task = cx.spawn(async move |this, cx| {
            let limit = cx.background_executor().timer(HOLD_FOR);
            futures::future::select(released, limit).await;
            // Stopped before the agent heard of it?
            let wanted = this.update(cx, |view, _| std::mem::take(&mut view.held));
            let result = if wanted.unwrap_or(false) {
                client.prompt(&session_id, prompt, Some(&message_id)).await
            } else {
                Ok(StopReason::Cancelled)
            };
            let _ = this.update(cx, |view, cx| {
                view.prompting = false;
                // The agent may have gone on to a turn of its own already.
                if view.status == Status::Running && !view.work.own_turn {
                    view.status = Status::Ready;
                }
                view.permissions.clear();
                let limited = result.as_ref().err().and_then(|error| error.usage_limit);
                if result.is_ok() {
                    view.got_through();
                }
                view.last_turn = match &result {
                    Ok(StopReason::EndTurn | StopReason::Other(_)) => TurnResult::Done,
                    Err(_) if limited.is_some() => TurnResult::Limited,
                    Ok(_) | Err(_) => TurnResult::Failed,
                };
                match result {
                    Ok(StopReason::EndTurn) => {
                        if let (Some((before, size)), Some((after, _))) = (compact_from, view.usage)
                        {
                            view.context_menu.compacted_at = Some(crate::workspace::now_secs());
                            let percent =
                                |used: u64| format!("{:.0}", used as f64 / size as f64 * 100.);
                            view.push(
                                Item::Notice {
                                    text: t!(
                                        cx,
                                        "chat-compacted",
                                        before = percent(before),
                                        after = percent(after)
                                    ),
                                    error: false,
                                },
                                cx,
                            );
                        }
                    }
                    Ok(StopReason::Cancelled) if view.interrupting.is_some() => {}
                    Ok(StopReason::Cancelled) => view.push(
                        Item::Notice {
                            text: t!(cx, "chat-stopped"),
                            error: false,
                        },
                        cx,
                    ),
                    Ok(StopReason::MaxTokens) => view.push(
                        Item::Notice {
                            text: t!(cx, "chat-max-tokens"),
                            error: true,
                        },
                        cx,
                    ),
                    Ok(StopReason::Refusal) => view.push(
                        Item::Notice {
                            text: t!(cx, "chat-refused"),
                            error: true,
                        },
                        cx,
                    ),
                    Ok(StopReason::Other(reason)) => view.push(
                        Item::Notice {
                            text: reason,
                            error: false,
                        },
                        cx,
                    ),
                    Err(_) if limited.is_some() => {}
                    Err(error) if !view.exited => view.complain(error, cx),
                    Err(_) => {}
                }
                cx.emit(ChatEvent::TurnEnded);
                view.save_copy();
                if let Some(limit) = limited {
                    // What waits would only be refused as well.
                    view.limit_reached(limit, cx);
                } else if view.status == Status::Ready {
                    view.send_waiting(cx);
                }
                cx.notify();
            });
        });
        self._tasks.push(task);
        cx.notify();
    }

    /// Stops the agent's current turn.
    pub fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.interrupt(cx) {
            self.edit_queued(window, cx);
        }
    }

    fn interrupt(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(client), Some(session_id)) = (&self.client, &self.session_id) else {
            return false;
        };
        for request in self.permissions.drain(..) {
            client.answer_permission(&request, None);
        }
        self.held = false;
        client.cancel(session_id);
        cx.emit(ChatEvent::Activity);
        cx.notify();
        true
    }

    fn reset_permission_scroll(&mut self) {
        self.write_in = None;
        self.permission_scroll.set_offset(Point::default());
        self.options_scroll.set_offset(Point::default());
    }

    fn answer(&mut self, option_id: Option<String>, cx: &mut Context<Self>) {
        // Its question stays open until it is answered there.
        let shows_cli = self.permissions.front().is_some_and(|request| {
            request
                .options
                .iter()
                .any(|option| option.kind == "cli" && Some(&option.option_id) == option_id.as_ref())
        });
        if shows_cli {
            cx.emit(ChatEvent::ShowCli);
            return;
        }
        if let (Some(client), Some(request)) = (&self.client, self.permissions.pop_front()) {
            client.answer_permission(&request, option_id.as_deref());
            self.reset_permission_scroll();
            cx.emit(ChatEvent::Activity);
        }
        cx.notify();
    }

    /// Whether a request for permission waits for the user.
    pub fn asks(&self) -> bool {
        !self.permissions.is_empty()
    }

    /// Whether a model goes under "More models" in the model menu.
    fn is_extra_model(&self, choice: &ConfigChoice) -> bool {
        choice.is_extra()
            || (self.agent == Some(AgentKind::Antigravity) && !AGY_MODELS.contains(&&*choice.name))
    }

    /// A model shown in the model menu itself, by its place there.
    fn main_model(&self, index: usize) -> Option<String> {
        self.config
            .iter()
            .filter(|option| option.id == "model")
            .flat_map(|option| &option.options)
            .filter(|choice| !self.is_extra_model(choice))
            .nth(index)
            .map(|choice| choice.value.clone())
    }

    /// How hard the model thinks, if that can be chosen.
    fn effort_option(&self) -> Option<&ConfigOption> {
        self.config
            .iter()
            .find(|option| is_effort(option) && !option.options.is_empty())
    }

    /// The model and effort, and the menu that changes them.
    fn render_model_button(&self, option: &ConfigOption, cx: &mut Context<Self>) -> AnyElement {
        let open = self.picker.as_deref() == Some("model");
        let effort = self.effort_option();
        let effort_name = effort.and_then(|effort| {
            let value = effort.current()?;
            let name = effort.current_name().unwrap_or(value);
            Some(self.choice_label("effort", value, name, cx))
        });
        let mut label = option.current_name().unwrap_or(&option.name).to_owned();
        if let Some(effort) = &effort_name {
            label = format!("{label} · {effort}");
        }
        let menu = open.then(|| {
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(0.), px(-6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(self.render_model_menu(option, effort.zip(effort_name), cx)),
            )
            .with_priority(1)
        });
        div()
            .relative()
            .min_w(px(36.))
            .flex_shrink_1()
            .child(div().absolute().top_0().left_0().children(menu))
            .child(
                div()
                    .id("config-model")
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .text_size(theme::small())
                    .text_color(if open { theme::text() } else { theme::muted() })
                    .when(open, |chip| chip.bg(theme::hover()))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .child(div().min_w_0().truncate().child(label))
                    .child(icon("icons/chevron-down.svg", 11., theme::faint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if this.model_menu_closed.take() != Some(event.position) {
                                this.picker = Some("model".to_owned());
                                this.model_menu_side = None;
                                cx.notify();
                            }
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_model_menu(
        &self,
        option: &ConfigOption,
        effort: Option<(&ConfigOption, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = |width: f32| {
            div()
                .w(px(width))
                .flex_none()
                .p(px(5.))
                .rounded(px(12.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::elevated())
                .shadow_lg()
                .flex()
                .flex_col()
        };
        let row = |id: SharedString, label: String| {
            div()
                .id(id)
                .h(theme::scaled(30.))
                .flex_none()
                .px(px(9.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(theme::body())
                .text_color(theme::text())
                .hover(|style| style.bg(theme::hover()))
                .child(div().flex_none().child(label))
        };
        let separator = || {
            div()
                .h(px(1.))
                .flex_none()
                .mx(px(9.))
                .my(px(5.))
                .bg(theme::border())
        };
        let check = || icon("icons/check.svg", 14., theme::accent());
        let choice_row = |setting: &str, label: String, value: &str, selected: bool| {
            let setting = setting.to_owned();
            let value = value.to_owned();
            row(SharedString::from(format!("{setting}-{value}")), label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.choose(setting.clone(), value.clone(), cx)
                }))
                .map(|row| (row, selected))
        };

        let current = option.current();
        let default =
            (self.agent == Some(AgentKind::Claude)).then(|| settings::get(cx).claude_model.clone());
        let mut main = card(230.);
        for (index, choice) in option
            .options
            .iter()
            .filter(|c| !self.is_extra_model(c))
            .enumerate()
        {
            let (row, selected) = choice_row(
                "model",
                choice.name.clone(),
                &choice.value,
                current == Some(choice.value.as_str()),
            );
            main = main.child(
                row.when(default.as_ref() == Some(&choice.value), |row| {
                    row.child(
                        div()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(theme::hover())
                            .text_size(theme::caption())
                            .text_color(theme::muted())
                            .child(t!(cx, "chat-model-default")),
                    )
                })
                .child(div().flex_1())
                .map(|row| {
                    if selected {
                        row.child(check())
                    } else {
                        row.child(
                            div()
                                .text_size(theme::small())
                                .text_color(theme::faint())
                                .child((index + 1).to_string()),
                        )
                    }
                }),
            );
        }
        let side_row = |side: ModelMenuSide, label: String, value: Option<String>| {
            row(SharedString::from(format!("model-menu-{side:?}")), label)
                .when(self.model_menu_side == Some(side), |row| {
                    row.bg(theme::hover())
                })
                .child(div().flex_1())
                .children(value.map(|value| {
                    div()
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .child(value)
                }))
                .child(icon("icons/chevron-right.svg", 12., theme::muted()))
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    if *over && this.model_menu_side != Some(side) {
                        this.model_menu_side = Some(side);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model_menu_side = Some(side);
                    cx.notify();
                }))
        };
        if let Some((_, name)) = &effort {
            main = main.child(separator()).child(side_row(
                ModelMenuSide::Effort,
                t!(cx, "chat-model-effort"),
                Some(name.clone()),
            ));
        }
        if option
            .options
            .iter()
            .any(|choice| self.is_extra_model(choice))
        {
            main = main.child(separator()).child(side_row(
                ModelMenuSide::More,
                t!(cx, "chat-model-more"),
                None,
            ));
        }

        let side = self.model_menu_side.and_then(|side| {
            let (option, more) = match side {
                ModelMenuSide::Effort => (effort.as_ref()?.0, false),
                ModelMenuSide::More => (option, true),
            };
            let setting = option.id.as_str();
            let mut list = card(170.);
            for choice in option
                .options
                .iter()
                .filter(|c| !more || self.is_extra_model(c))
            {
                let (row, selected) = choice_row(
                    setting,
                    self.choice_label(setting, &choice.value, &choice.name, cx),
                    &choice.value,
                    option.current() == Some(choice.value.as_str()),
                );
                list = list.child(
                    row.child(div().flex_1())
                        .when(selected, |row| row.child(check())),
                );
            }
            Some(list)
        });
        div()
            .id("model-menu")
            .occlude()
            .flex()
            .items_end()
            .gap(px(4.))
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.picker = None;
                this.model_menu_closed = Some(event.position);
                cx.notify();
            }))
            .child(main)
            .children(side)
            .into_any_element()
    }

    fn choose(&mut self, config_id: String, value: String, cx: &mut Context<Self>) {
        self.picker = None;
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return;
        };
        // Shown at once, and taken back if the agent refuses.
        let previous = self
            .config
            .iter_mut()
            .find(|option| option.id == config_id)
            .and_then(|option| option.current_value.replace(value.clone().into()));
        let task = cx.spawn(async move |this, cx| {
            let result = client
                .set_config_option(&session_id, &config_id, &value)
                .await;
            let _ = this.update(cx, |view, cx| {
                if result.is_ok() {
                    if Self::keeps_choice(view.agent, &config_id, &value) {
                        view.choices.insert(config_id.clone(), value.clone());
                    } else {
                        view.choices.remove(&config_id);
                    }
                    cx.emit(ChatEvent::Configured);
                }
                match result {
                    Ok(options) if !options.is_empty() => {
                        view.config = options;
                        // agy is started with a model and an effort together.
                        let model = view
                            .config
                            .iter()
                            .find(|option| option.id == "model")
                            .and_then(|option| option.current());
                        if view.shows_cli()
                            && config_id == "thought_level"
                            && let Some(model) = model
                        {
                            view.choices.insert("model".to_owned(), model.to_owned());
                            cx.emit(ChatEvent::Configured);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if let Some(option) =
                            view.config.iter_mut().find(|option| option.id == config_id)
                            && option.current() == Some(value.as_str())
                        {
                            option.current_value = previous;
                        }
                        view.push(
                            Item::Notice {
                                text: error.message,
                                error: true,
                            },
                            cx,
                        )
                    }
                }
                cx.notify();
            });
        });
        self._tasks.push(task);
        cx.notify();
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        match self.items.get_mut(index) {
            Some(Item::Tool { expanded, .. } | Item::Thought { expanded, .. }) => {
                *expanded = !*expanded
            }
            _ => return,
        }
        self.changed(index, cx);
        cx.notify();
    }

    // ----- Rendering -----------------------------------------------------------------

    fn render_item(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.items.get(index) else {
            return div().into_any_element();
        };
        let body = match item {
            Item::User(_) if self.is_editing(index) => div()
                .w_full()
                .children(self.render_edit(index, cx))
                .into_any_element(),
            Item::User(message) => {
                let group = SharedString::from(format!("user-{index}"));
                let actions = self.render_message_actions(index, message, group.clone(), cx);
                div()
                    .w_full()
                    .group(group)
                    .flex()
                    .flex_col()
                    .when(!message.images.is_empty(), |column| {
                        column.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap(px(6.))
                                .pb(px(6.))
                                .children(message.images.iter().map(|image| {
                                    img(image.clone())
                                        .h(px(160.))
                                        .max_w(px(320.))
                                        .rounded(px(10.))
                                        .object_fit(ObjectFit::Contain)
                                })),
                        )
                    })
                    .when(!message.text.is_empty(), |column| {
                        column.child(
                            div().w_full().flex().justify_end().child(
                                div()
                                    .max_w(relative(0.85))
                                    .px(px(14.))
                                    .py(px(9.))
                                    .rounded(px(14.))
                                    .bg(theme::bubble())
                                    .text_color(theme::text())
                                    .child(message.text.clone()),
                            ),
                        )
                    })
                    .child(actions)
                    .into_any_element()
            }
            Item::Assistant { text, source, .. } => {
                let ends_turn = matches!(self.items.get(index + 1), None | Some(Item::User(_)));
                div()
                    .w_full()
                    .text_color(theme::text())
                    .child(crate::markdown::view(text))
                    .when(ends_turn, |answer| {
                        answer.child(div().ml(px(-4.)).pt(px(6.)).flex().child(
                            crate::markdown::copy_button(
                                ("copy-answer", index),
                                source.clone().into(),
                                t!(cx, "copy-answer"),
                                cx,
                            ),
                        ))
                    })
                    .into_any_element()
            }
            Item::Thought { text, expanded, .. } => {
                let streaming = self.status == Status::Running && index + 1 == self.items.len();
                let label = if streaming {
                    t!(cx, "chat-thinking")
                } else {
                    t!(cx, "chat-thought")
                };
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .id(("thought", index))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(theme::body())
                            .text_color(theme::muted())
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme::text()))
                            .child(icon("icons/brain.svg", 13., theme::muted()))
                            .child(label)
                            .child(icon(
                                if *expanded {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                },
                                12.,
                                theme::faint(),
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx))),
                    )
                    .when(*expanded, |column| {
                        column.child(
                            div()
                                .pl(px(12.))
                                .border_l_2()
                                .border_color(theme::border())
                                .text_size(theme::body())
                                .text_color(theme::muted())
                                .child(text.trim().to_owned()),
                        )
                    })
                    .into_any_element()
            }
            Item::Tool { call, expanded } => self.render_tool(index, call, *expanded, cx),
            Item::Plan(entries) => render_plan(entries, cx),
            Item::Notice { text, error } => div()
                .w_full()
                .flex()
                .justify_center()
                .text_size(theme::body())
                .text_color(if *error {
                    theme::danger()
                } else {
                    theme::muted()
                })
                .child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .text_center()
                        .child(text.clone()),
                )
                .into_any_element(),
        };
        // User messages start a new exchange: leave more room above them.
        let top = if matches!(item, Item::User(_)) && index > 0 {
            22.
        } else {
            6.
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .px(px(24.))
            .pt(px(top))
            .pb(px(6.))
            .when(self.found == Some(index), |row| {
                row.bg(theme::accent().opacity(0.12))
            })
            .child(div().w_full().max_w(px(COLUMN_WIDTH)).child(body))
            .into_any_element()
    }

    fn render_tool(
        &self,
        index: usize,
        call: &ToolCallUpdate,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = call.kind.as_deref().unwrap_or("other");
        let title = permission::tool_title(call, cx);
        let status: AnyElement = match call.status {
            Some(ToolStatus::Completed) => {
                icon("icons/check.svg", 13., theme::success()).into_any_element()
            }
            Some(ToolStatus::Failed) => {
                icon("icons/x.svg", 13., theme::danger()).into_any_element()
            }
            _ if self.status == Status::Running => Spinner::new()
                .color(theme::muted())
                .with_size(px(13.))
                .into_any_element(),
            _ => div().into_any_element(),
        };
        let monospace = kind == "execute";
        let font = crate::settings::get(cx).font_family.clone();
        let header = div()
            .id(("tool", index))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(7.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .child(icon(tool_icon(kind), 14., theme::muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .when(monospace, |title| title.font_family(font.clone()))
                    .child(title),
            )
            .child(status)
            .child(icon(
                if expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                12.,
                theme::faint(),
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx)));

        let mut card = div()
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::base())
            .overflow_hidden()
            .child(header);
        if expanded {
            card = card.child(
                div()
                    .border_t_1()
                    .border_color(theme::border())
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .font_family(font)
                    .text_size(theme::small())
                    .children(tool_details(call, cx)),
            );
        }
        card.into_any_element()
    }

    fn render_composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The context popover opens above the toolbar.
        let max_height = (window.viewport_size().height - px(150.)).max(px(240.));
        let running = self.status == Status::Running;
        let mut column = div()
            .w_full()
            .max_w(px(COLUMN_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.));

        if let Some(request) = self.permissions.front() {
            column = column.child(self.render_permission(request, cx));
        }
        column = column.children(self.render_trust(cx));

        column = column
            .children(self.render_limit_wait(cx))
            .children(self.render_running_tasks(cx))
            .children(self.render_queued(cx));

        // Files for the `@` mention being typed.
        let matches = self.mention_matches();
        if let Some(mention) = self.mention.as_ref().filter(|_| !matches.is_empty()) {
            let selected = mention.selected.min(matches.len() - 1);
            let start = mention.start;
            let mut list = div()
                .rounded(px(10.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::elevated())
                .py(px(4.))
                .flex()
                .flex_col();
            for (number, path) in matches.into_iter().enumerate() {
                let folder = path.ends_with('/');
                let trimmed = path.trim_end_matches('/');
                let (parent, name) = match trimmed.rsplit_once('/') {
                    Some((parent, name)) => (parent.to_owned(), name.to_owned()),
                    None => (String::new(), trimmed.to_owned()),
                };
                list = list.child(
                    div()
                        .id(("mention", number))
                        .px(px(12.))
                        .py(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .when(number == selected, |row| row.bg(theme::hover()))
                        .hover(|style| style.bg(theme::hover()))
                        .child(icon(
                            if folder {
                                "icons/folder.svg"
                            } else {
                                "icons/file.svg"
                            },
                            13.,
                            theme::faint(),
                        ))
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme::body())
                                .text_color(theme::text())
                                .child(if folder { format!("{name}/") } else { name }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::body())
                                .text_color(theme::faint())
                                .child(parent),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.insert_mention(start, path.clone(), window, cx);
                            this.focus(window, cx);
                        })),
                );
            }
            column = column.child(list);
        }

        // Slash command suggestions.
        let typed = self.composer.read(cx).value().to_string();
        if let Some(prefix) = typed.strip_prefix('/').filter(|rest| !rest.contains(' ')) {
            let matches: Vec<&AvailableCommand> = self
                .commands
                .iter()
                .filter(|command| command.name.starts_with(prefix))
                .take(8)
                .collect();
            if !matches.is_empty() {
                let mut list = div()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::elevated())
                    .py(px(4.))
                    .flex()
                    .flex_col();
                for (number, command) in matches.into_iter().enumerate() {
                    let name = command.name.clone();
                    list = list.child(
                        div()
                            .id(("command", number))
                            .px(px(12.))
                            .py(px(5.))
                            .flex()
                            .gap(px(10.))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::hover()))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(theme::body())
                                    .text_color(theme::text())
                                    .child(format!("/{}", command.name)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(theme::body())
                                    .text_color(theme::muted())
                                    .child(command.description.clone()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let text = format!("/{name} ");
                                this.composer
                                    .update(cx, |state, cx| state.set_value(text, window, cx));
                                this.focus(window, cx);
                                cx.notify();
                            })),
                    );
                }
                column = column.child(list);
            }
        }

        // Choices of the open setting. The model has a menu of its own.
        if let Some(option) = self
            .picker
            .as_ref()
            .filter(|id| id.as_str() != "model")
            .and_then(|id| self.config.iter().find(|option| &option.id == id))
        {
            let mut list = div()
                .rounded(px(10.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::elevated())
                .py(px(4.))
                .flex()
                .flex_col();
            for (number, choice) in option.options.iter().enumerate() {
                let selected = option.current() == Some(choice.value.as_str());
                let config_id = option.id.clone();
                let value = choice.value.clone();
                list = list.child(
                    div()
                        .id(("choice", number))
                        .px(px(12.))
                        .py(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .text_size(theme::body())
                        .text_color(theme::text())
                        .hover(|style| style.bg(theme::hover()))
                        .child(div().w(px(14.)).when(selected, |mark| {
                            mark.child(icon("icons/check.svg", 13., theme::accent()))
                        }))
                        .child(self.choice_label(
                            &option.id,
                            &choice.value,
                            if choice.name.is_empty() {
                                &choice.value
                            } else {
                                &choice.name
                            },
                            cx,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose(config_id.clone(), value.clone(), cx)
                        })),
                );
            }
            column = column.child(list);
        }

        // Settings, usage and the send or stop button.
        let mut toolbar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .pb(px(6.))
            .child(
                div()
                    .id("chat-attach")
                    .size(px(26.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .tooltip({
                        let label = t!(cx, "chat-attach");
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                .build(window, cx)
                        }
                    })
                    .child(icon("icons/paperclip.svg", 14., theme::muted()))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_files(window, cx))),
            );
        let has_model = self.config.iter().any(|option| option.id == "model");
        for option in &self.config {
            if option.options.is_empty() || (is_effort(option) && has_model) {
                continue;
            }
            if option.id == "model" {
                toolbar = toolbar.child(self.render_model_button(option, cx));
                continue;
            }
            let id = option.id.clone();
            let open = self.picker.as_deref() == Some(id.as_str());
            toolbar = toolbar.child(
                div()
                    .id(SharedString::from(format!("config-{id}")))
                    // In a narrow pane the names give way, never the buttons after them.
                    .min_w(px(36.))
                    .flex_shrink_1()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .text_size(theme::small())
                    .text_color(if option.current() == Some("bypassPermissions") {
                        // Nothing is asked in this mode; keep that in sight.
                        theme::warning()
                    } else if open {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .when(open, |chip| chip.bg(theme::hover()))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                    .child(div().min_w_0().truncate().child(match option.current() {
                        Some(value) => self.choice_label(
                            &option.id,
                            value,
                            option.current_name().unwrap_or(value),
                            cx,
                        ),
                        None => option.name.clone(),
                    }))
                    .child(icon("icons/chevron-down.svg", 11., theme::faint()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picker = if this.picker.as_deref() == Some(id.as_str()) {
                            None
                        } else {
                            Some(id.clone())
                        };
                        cx.notify();
                    })),
            );
        }
        toolbar = toolbar.child(div().flex_1());
        if self.usage.is_some() || self.commands.iter().any(|each| each.name == "compact") {
            let choice = self.auto_compact(cx).map(|value| value.map(str::to_owned));
            let info = ContextInfo {
                categories: self.categories.as_deref(),
                usage: self.usage,
                turn: self.turn_usage,
                estimate: self.estimate.as_ref(),
                details: self.context_details.as_ref(),
                total: self.total_usage,
                threshold: self
                    .usage
                    .and_then(|(_, size)| self.compact_threshold(size)),
                choice: choice.as_ref().map(|value| value.as_deref()),
                fills_window: self.agent == Some(AgentKind::Claude),
                can_compact: self.commands.iter().any(|each| each.name == "compact"),
                running,
                menu: &self.context_menu,
            };
            let fraction = info.fraction();
            let popover = self.context_menu.open.then(|| {
                deferred(
                    div()
                        .id("context-popover")
                        .absolute()
                        .right_0()
                        .bottom(px(30.))
                        .occlude()
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.context_menu.open = false;
                            cx.notify();
                        }))
                        .child(chat_context::render(&info, max_height, cx)),
                )
                .with_priority(1)
            });
            toolbar = toolbar.child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        div()
                            .id("chat-context")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .text_size(theme::small())
                            .text_color(theme::faint())
                            .when(self.context_menu.open, |chip| chip.bg(theme::hover()))
                            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_context(cx)))
                            .child(chat_context::ring(fraction, 14.))
                            .child(format!("{:.0}%", fraction * 100.)),
                    )
                    .children(popover),
            );
        }
        let can_send = !typed.trim().is_empty() || !self.attachments.is_empty();
        let button = if running {
            div()
                .id("chat-stop")
                .flex_none()
                .size(px(28.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::text())
                .cursor_pointer()
                .child(div().size(px(10.)).rounded(px(2.)).bg(theme::base()))
                .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx)))
        } else {
            div()
                .id("chat-send")
                .flex_none()
                .size(px(28.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if can_send {
                    theme::accent()
                } else {
                    theme::hover()
                })
                .when(can_send, |button| button.cursor_pointer())
                .child(icon(
                    "icons/arrow-up.svg",
                    15.,
                    if can_send {
                        theme::base()
                    } else {
                        theme::faint()
                    },
                ))
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        };
        toolbar = toolbar.child(button);

        let attachments = (!self.attachments.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .px(px(10.))
                .pt(px(10.))
                .children(self.attachments.iter().enumerate().map(|(number, image)| {
                    div()
                        .relative()
                        .size(px(56.))
                        .group(SharedString::from(format!("attachment-{number}")))
                        .child(
                            // A picture that covers the square is larger than it.
                            div().size(px(56.)).rounded(px(8.)).overflow_hidden().child(
                                img(image.clone())
                                    .size_full()
                                    .rounded(px(8.))
                                    .object_fit(ObjectFit::Cover),
                            ),
                        )
                        .child(
                            div()
                                .id(("remove-attachment", number))
                                .absolute()
                                .top(px(-5.))
                                .right(px(-5.))
                                .size(px(18.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(theme::text())
                                .cursor_pointer()
                                .invisible()
                                .group_hover(
                                    SharedString::from(format!("attachment-{number}")),
                                    |style| style.visible(),
                                )
                                .child(icon("icons/x.svg", 10., theme::base()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if number < this.attachments.len() {
                                        this.attachments.remove(number);
                                    }
                                    cx.notify();
                                })),
                        )
                }))
        });
        column.child(
            div()
                .id("chat-composer")
                .w_full()
                .rounded(px(14.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::base())
                .flex()
                .flex_col()
                .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(theme::accent()))
                .drag_over::<DraggedPath>(|style, _, _, _| style.border_color(theme::accent()))
                // Images and files on the clipboard become attachments and mentions;
                // text pastes as usual.
                .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                    if this.paste(window, cx) {
                        cx.stop_propagation();
                    }
                }))
                // Digits choose in the model menu, while it is open.
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if this.picker.as_deref() == Some("model")
                        && !event.keystroke.modifiers.modified()
                        && let Ok(number @ 1..) = event.keystroke.key.parse::<usize>()
                        && let Some(value) = this.main_model(number - 1)
                    {
                        this.choose("model".to_owned(), value, cx);
                        cx.stop_propagation();
                    }
                }))
                // Keys that choose in the mention popup, while it is open.
                .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                    if this.move_mention(-1, cx) || this.recall(true, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                    if this.move_mention(1, cx) || this.recall(false, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                    if this.pick_mention(window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                    if this.mention.take().is_some() || this.picker.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .children(attachments)
                .child(
                    div()
                        .px(px(6.))
                        .pt(px(6.))
                        .child(Textarea::new(&self.composer).appearance(false)),
                )
                .child(toolbar),
        )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, error) = match &self.status {
            Status::Starting if self.trust => return None,
            Status::Starting if self.going_back => (t!(cx, "chat-rewinding"), None),
            Status::Starting => (t!(cx, "chat-starting"), None),
            Status::Running => {
                if !self.permissions.is_empty() {
                    return None;
                }
                (t!(cx, "chat-working"), None)
            }
            Status::Failed(message) => (t!(cx, "chat-failed"), Some(message.clone())),
            Status::Ready => return None,
        };
        let row = div()
            .w_full()
            .max_w(px(COLUMN_WIDTH))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(theme::body())
            .text_color(theme::muted());
        Some(match error {
            None => row
                .child(Spinner::new().color(theme::muted()).with_size(px(13.)))
                .child(label)
                .into_any_element(),
            Some(message) => div()
                .w_full()
                .max_w(px(COLUMN_WIDTH))
                .rounded(px(10.))
                .border_1()
                .border_color(theme::danger())
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(theme::heading())
                        .text_color(theme::danger())
                        .child(label),
                )
                .child(
                    div()
                        .text_size(theme::body())
                        .text_color(theme::muted())
                        .child(message),
                )
                .child(
                    div()
                        .id("chat-restart")
                        .w(px(96.))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border())
                        .text_size(theme::body())
                        .text_color(theme::text())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .child(t!(cx, "chat-restart"))
                        .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx))),
                )
                .into_any_element(),
        })
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The caret can move into or out of a mention without the text changing.
        self.update_mention(cx);
        self.prepare_write_in(window, cx);
        let view = cx.entity().downgrade();
        let list = MessageScroller::new(
            "chat-messages",
            self.scroller.clone(),
            move |index, _, cx| {
                view.upgrade()
                    .map(|view| view.update(cx, |view, cx| view.render_item(index, cx)))
                    .unwrap_or_else(|| div().into_any_element())
            },
        )
        // The rows space themselves; the default leaves 32px under each.
        .with_row_style(StyleRefinement::default().pb(px(0.)).px(px(0.)))
        .jump_button(true)
        .with_jump_button_label(t!(cx, "chat-jump"))
        .with_bottom_fade(theme::surface());

        let empty = self.items.is_empty() && self.status != Status::Starting;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::surface())
            // Files dropped anywhere on the chat go to the composer.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                cx.emit(ChatEvent::FilesDropped);
                this.add_paths(paths.paths().to_vec(), window, cx)
            }))
            .on_drop(cx.listener(|this, path: &DraggedPath, window, cx| {
                cx.emit(ChatEvent::FilesDropped);
                this.add_paths(vec![path.0.clone()], window, cx)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(list.size_full())
                    .when(empty, |area| {
                        area.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(theme::faint())
                                .child(t!(cx, "chat-empty")),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(6.))
                    .pb(px(14.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .children(self.render_status(cx))
                    .child(self.render_composer(window, cx)),
            )
    }
}

// ----- Helpers ----------------------------------------------------------------------

fn icon(path: &'static str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

fn tool_icon(kind: &str) -> &'static str {
    match kind {
        "read" => "icons/file-text.svg",
        "edit" => "icons/file-pen.svg",
        "delete" => "icons/x.svg",
        "move" => "icons/move.svg",
        "search" => "icons/search.svg",
        "execute" => "icons/square-terminal.svg",
        "think" => "icons/brain.svg",
        "fetch" => "icons/globe.svg",
        _ => "icons/wrench.svg",
    }
}

/// Merges a tool call update into what is known: missing fields keep their value.
fn merge(call: &mut ToolCallUpdate, update: ToolCallUpdate) {
    if update.title.is_some() {
        call.title = update.title;
    }
    if update.kind.is_some() {
        call.kind = update.kind;
    }
    if update.status.is_some() {
        call.status = update.status;
    }
    if update.content.is_some() {
        call.content = update.content;
    }
    if update.locations.is_some() {
        call.locations = update.locations;
    }
    if update.raw_input.is_some() {
        call.raw_input = update.raw_input;
    }
    if update.raw_output.is_some() {
        call.raw_output = update.raw_output;
    }
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// Cuts text to its first lines, noting how many were left out.
fn clip(text: &str, cx: &App) -> String {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.trim_end().lines().collect();
    if lines.len() <= OUTPUT_LINES {
        return lines.join("\n");
    }
    let mut shown = lines[..OUTPUT_LINES].join("\n");
    shown.push('\n');
    shown.push_str(&t!(
        cx,
        "chat-more-lines",
        count = (lines.len() - OUTPUT_LINES).to_string()
    ));
    shown
}

fn tool_details(call: &ToolCallUpdate, cx: &App) -> Vec<AnyElement> {
    let mut parts = Vec::new();
    for content in call.content.iter().flatten() {
        match content {
            ToolCallContent::Content { content } => {
                let text = match content {
                    ContentBlock::Text { text } => text.clone(),
                    other => other.text(),
                };
                if !text.trim().is_empty() {
                    parts.push(
                        div()
                            .text_color(theme::muted())
                            .child(clip(&text, cx))
                            .into_any_element(),
                    );
                }
            }
            ToolCallContent::Diff {
                path,
                old_text,
                new_text,
            } => parts.push(render_diff(path, old_text.as_deref(), new_text, cx)),
            ToolCallContent::Terminal { .. } | ToolCallContent::Other => {}
        }
    }
    if parts.is_empty()
        && let Some(input) = &call.raw_input
    {
        let text = serde_json::to_string_pretty(input).unwrap_or_default();
        parts.push(
            div()
                .text_color(theme::muted())
                .child(clip(&text, cx))
                .into_any_element(),
        );
    }
    if parts.is_empty() {
        parts.push(
            div()
                .text_color(theme::faint())
                .child(t!(cx, "chat-no-details"))
                .into_any_element(),
        );
    }
    parts
}

/// Syntax names for a diff's two sides, kept while the card is shown: cards are drawn
/// every frame, and parsing is the slow part.
type DiffNames = Option<Arc<(highlight::LineNames, highlight::LineNames)>>;

fn diff_names(path: &str, old: &str, new: &str) -> DiffNames {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<u64, DiffNames>> =
            Default::default();
    }
    let mut hasher = DefaultHasher::new();
    (path, old, new).hash(&mut hasher);
    let key = hasher.finish();
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 256 {
            cache.clear();
        }
        cache
            .entry(key)
            .or_insert_with(|| {
                Some(Arc::new((
                    highlight::names(path, old)?,
                    highlight::names(path, new)?,
                )))
            })
            .clone()
    })
}

fn render_diff(path: &str, old: Option<&str>, new: &str, cx: &App) -> AnyElement {
    let old = old.unwrap_or_default();
    let diff = similar::TextDiff::from_lines(old, new);
    let names = diff_names(path, old, new);
    let mut lines = div().flex().flex_col();
    for (shown, change) in diff.iter_all_changes().enumerate() {
        if shown >= OUTPUT_LINES * 2 {
            lines = lines.child(div().text_color(theme::faint()).child("…"));
            break;
        }
        let (sign, color, background) = match change.tag() {
            similar::ChangeTag::Delete => {
                ("-", theme::danger(), Some(theme::danger().opacity(0.12)))
            }
            similar::ChangeTag::Insert => {
                ("+", theme::success(), Some(theme::success().opacity(0.12)))
            }
            similar::ChangeTag::Equal => (" ", theme::muted(), None),
        };
        let text = change.value().trim_end_matches(['\n', '\r']).to_owned();
        // A removed line is colored as the old file parses, the rest as the new.
        let line_names = names.as_ref().and_then(|names| match change.tag() {
            similar::ChangeTag::Delete => names.0.get(change.old_index()?),
            _ => names.1.get(change.new_index()?),
        });
        let styles = line_names
            .map(|line| highlight::styles(line, cx))
            .unwrap_or_default();
        let code = if styles.is_empty() {
            div().child(text)
        } else {
            div()
                .text_color(theme::text())
                .child(StyledText::new(text).with_highlights(styles))
        };
        lines = lines.child(
            div()
                .flex()
                .gap(px(6.))
                .px(px(4.))
                .when_some(background, |line, color| line.bg(color))
                .text_color(color)
                .child(div().flex_none().w(px(8.)).child(sign))
                .child(code.flex_1().min_w_0()),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(div().text_color(theme::faint()).child(path.to_owned()))
        .child(lines)
        .into_any_element()
}

fn render_plan(entries: &[PlanEntry], cx: &App) -> AnyElement {
    let mut list = div()
        .w_full()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::base())
        .px(px(12.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::body())
                .text_color(theme::muted())
                .child(icon("icons/list-checks.svg", 13., theme::muted()))
                .child(t!(cx, "chat-plan")),
        );
    for entry in entries {
        let (path, color, done) = match entry.status.as_deref() {
            Some("completed") => ("icons/circle-check.svg", theme::success(), true),
            Some("in_progress") => ("icons/circle-dot.svg", theme::accent(), false),
            _ => ("icons/circle.svg", theme::faint(), false),
        };
        list = list.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .text_size(theme::body())
                .text_color(if done { theme::muted() } else { theme::text() })
                .child(div().pt(px(2.)).child(icon(path, 13., color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(done, |text| text.line_through())
                        .child(entry.content.clone()),
                ),
        );
    }
    list.into_any_element()
}

/// A small action shown under a message while the pointer is over it.
fn text_block(text: &str) -> Value {
    serde_json::json!({"type": "text", "text": text})
}

fn image_block(image: &Image) -> Value {
    serde_json::json!({
        "type": "image",
        "mimeType": image.format().mime_type(),
        "data": base64::engine::general_purpose::STANDARD.encode(image.bytes()),
    })
}

fn decode_image(mime_type: &str, data: &str) -> Option<Arc<Image>> {
    let format = match mime_type {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// The image format a file's name says it has, for the formats models take.
fn image_format(path: &Path) -> Option<ImageFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// How a path is mentioned: `@path`, quoted when it has spaces.
pub(crate) fn mention_text(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// The `@` mention being typed before `cursor`: where its `@` is, and what follows.
fn mention_at(text: &str, cursor: usize) -> Option<(usize, String)> {
    let before = text.get(..cursor)?;
    let start = before.rfind('@')?;
    let query = &before[start + 1..];
    let at_word_start = before[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    (at_word_start && !query.contains(char::is_whitespace) && !query.starts_with('"'))
        .then(|| (start, query.to_owned()))
}

/// The paths a message mentions: `@path` or `@"path with spaces"`, each at a word start.
fn mentions(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut previous = None;
    for (index, char) in text.char_indices() {
        let at_word_start = previous.is_none_or(char::is_whitespace);
        previous = Some(char);
        if char != '@' || !at_word_start {
            continue;
        }
        let rest = &text[index + 1..];
        let path = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default(),
            None => rest
                .split(char::is_whitespace)
                .next()
                .unwrap_or_default()
                .trim_end_matches([',', '.', ';', ':', '!', '?', ')']),
        };
        if !path.is_empty() && !found.iter().any(|known| known == path) {
            found.push(path.to_owned());
        }
    }
    found
}

/// The files, plus the folders they are in (ending in `/`).
fn with_folders(files: Vec<String>) -> Vec<String> {
    let mut folders = std::collections::BTreeSet::new();
    for file in &files {
        let mut end = 0;
        while let Some(slash) = file[end..].find('/') {
            end += slash + 1;
            folders.insert(file[..end].to_owned());
        }
    }
    let mut all: Vec<String> = folders.into_iter().collect();
    all.extend(files);
    all
}

/// The best `limit` matches for `query`: names that start with it, then names that
/// contain it, then paths that contain it; shorter paths first.
pub(crate) fn match_files(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let query = query.to_lowercase();
    let mut scored: Vec<(u8, usize, &String)> = files
        .iter()
        .filter_map(|path| {
            let lower = path.to_lowercase();
            let name = lower
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let rank = if query.is_empty() || name.starts_with(&query) {
                0
            } else if name.contains(&query) {
                1
            } else if lower.contains(&query) {
                2
            } else if in_order(&lower, &query) {
                3
            } else {
                return None;
            };
            Some((rank, path.matches('/').count() * 1000 + path.len(), path))
        })
        .collect();
    scored.sort();
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, path)| path.clone())
        .collect()
}

/// The lists the Claude model menu opens beside itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelMenuSide {
    Effort,
    More,
}

/// Which of `count` earlier messages ↑ (`back`) or ↓ leads to: `Some(None)` empties the
/// composer again, `None` leaves the key to it.
fn recall_step(
    current: Option<usize>,
    empty: bool,
    back: bool,
    count: usize,
) -> Option<Option<usize>> {
    match (current, back) {
        (Some(index), true) => (index + 1 < count).then_some(Some(index + 1)),
        (Some(index), false) => Some(index.checked_sub(1)),
        (None, true) if empty && count > 0 => Some(Some(0)),
        (None, _) => None,
    }
}

/// Whether the characters of `query` are in `text` in this order, as in `chvw` for
/// `chat_view`.
fn in_order(text: &str, query: &str) -> bool {
    let mut rest = text.chars();
    query
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .all(|wanted| rest.any(|ch| ch == wanted))
}

#[cfg(test)]
mod tests {
    use super::{last_lines, match_files, mention_at, mentions, merge, with_folders};
    use mansio_acp::{ToolCallUpdate, ToolStatus};

    #[test]
    fn arrows_walk_through_earlier_messages() {
        use super::recall_step;
        assert_eq!(recall_step(None, true, true, 2), Some(Some(0)));
        assert_eq!(recall_step(Some(0), false, true, 2), Some(Some(1)));
        assert_eq!(recall_step(Some(1), false, true, 2), None);
        assert_eq!(recall_step(Some(1), false, false, 2), Some(Some(0)));
        assert_eq!(recall_step(Some(0), false, false, 2), Some(None));
        // Text of the user's own keeps the arrows.
        assert_eq!(recall_step(None, false, true, 2), None);
        assert_eq!(recall_step(None, true, false, 2), None);
        assert_eq!(recall_step(None, true, true, 0), None);
    }

    #[test]
    fn never_reopens_a_chat_that_asks_for_nothing() {
        use super::{AgentKind, ChatView};
        let keeps = |agent, setting, value| ChatView::keeps_choice(Some(agent), setting, value);
        assert!(keeps(AgentKind::Claude, "model", "haiku"));
        assert!(keeps(AgentKind::Claude, "mode", "plan"));
        assert!(!keeps(AgentKind::Claude, "mode", "bypassPermissions"));
        assert!(keeps(AgentKind::Codex, "mode", "auto"));
        assert!(!keeps(AgentKind::Codex, "mode", "full-access"));
        assert!(keeps(AgentKind::Antigravity, "model", "any"));
        assert!(keeps(AgentKind::Antigravity, "mode", "plan"));
        assert!(!keeps(AgentKind::Antigravity, "mode", "any"));
    }

    #[test]
    fn finds_the_mention_being_typed() {
        assert_eq!(mention_at("see @src/ma", 11), Some((4, "src/ma".into())));
        assert_eq!(mention_at("@", 1), Some((0, String::new())));
        assert_eq!(mention_at("mail a@b", 8), None);
        assert_eq!(mention_at("@a.txt done", 11), None);
    }

    #[test]
    fn lists_what_a_message_mentions() {
        assert_eq!(
            mentions("look at @a.txt, @\"my file.md\" and x@y @a.txt"),
            vec!["a.txt", "my file.md"]
        );
    }

    #[test]
    fn matches_names_before_paths() {
        let files = with_folders(vec![
            "src/main.rs".into(),
            "docs/domain.md".into(),
            "main.rs".into(),
        ]);
        assert_eq!(files[0], "docs/");
        assert_eq!(
            match_files(&files, "main", 8),
            vec!["main.rs", "src/main.rs", "docs/domain.md"]
        );
        assert_eq!(match_files(&files, "src", 8), vec!["src/", "src/main.rs"]);
    }

    #[test]
    fn updates_keep_missing_fields() {
        let mut call = ToolCallUpdate {
            tool_call_id: "t1".into(),
            title: Some("ls -la".into()),
            kind: Some("execute".into()),
            status: Some(ToolStatus::InProgress),
            ..Default::default()
        };
        merge(
            &mut call,
            ToolCallUpdate {
                tool_call_id: "t1".into(),
                status: Some(ToolStatus::Completed),
                ..Default::default()
            },
        );
        assert_eq!(call.title.as_deref(), Some("ls -la"));
        assert_eq!(call.status, Some(ToolStatus::Completed));
    }

    #[test]
    fn keeps_the_last_lines() {
        assert_eq!(last_lines("a\n\nb\nc\n", 2), "b\nc");
    }
}
