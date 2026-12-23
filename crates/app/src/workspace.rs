//! The main window: session sidebar, terminal tabs, composer and timeline.
//!
//! This module holds the state and behaviour; `ui.rs` draws it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::channel::oneshot;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::*;
use mansio_agents::{AgentKind, NativeRewind, Prompt, SessionSummary};
use mansio_snapshot::{Checkpoint, Store};
use mansio_term::Command;

use crate::agy_cli::AgyCli;
use crate::chat_view::{ChatEvent, ChatView, ForkFrom};
use crate::l10n::t;
use crate::settings::{self, SavedTab};
use crate::terminal_view::{TerminalView, TerminalViewEvent};

actions!(
    workspace,
    [
        NewSession,
        CloseTab,
        NextTab,
        PreviousTab,
        ToggleSidebar,
        ToggleTimeline,
        OpenSideChat,
        OpenBrowser,
        ToggleComposer,
        FocusComposer,
        QuickSwitch,
        OpenFile,
        RenameSession,
        DeleteSession,
        TogglePin,
        ForkSession,
        RewindConversation,
        ToggleCli,
        RefreshSessions,
        OpenSettings,
        OpenTasks,
        OpenUsage,
        LargerText,
        SmallerText,
        UsualText,
        ShowShortcuts,
        ToggleSplit,
        ReopenTab,
        Find,
        FindNext,
        FindPrevious,
        NextWaiting,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
    ]
);

pub(crate) const KEY_CONTEXT: &str = "Workspace";

/// Output stops for this long before a working session counts as idle.
const IDLE_AFTER: Duration = Duration::from_millis(2500);
/// A session must have worked at least this long for its completion to be announced.
const NOTIFY_AFTER: Duration = Duration::from_secs(5);
/// Output this short (typing echo, a redraw) does not count as working.
const WORKING_AFTER: Duration = Duration::from_millis(1200);
/// How many closed tabs ⌘⇧T can bring back.
const MAX_CLOSED_TABS: usize = 20;
const TICK: Duration = Duration::from_millis(500);
const SCAN_EVERY: Duration = Duration::from_secs(5);
const TIMELINE_EVERY: Duration = Duration::from_secs(3);
const NOTICE_FOR: Duration = Duration::from_secs(6);

pub fn init(cx: &mut App) {
    crate::keymap::init(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-1", SelectTab1, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-2", SelectTab2, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-3", SelectTab3, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-4", SelectTab4, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-5", SelectTab5, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-6", SelectTab6, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-7", SelectTab7, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-8", SelectTab8, Some(KEY_CONTEXT)),
        KeyBinding::new("cmd-9", SelectTab9, Some(KEY_CONTEXT)),
    ]);
}

/// What to run when a new tab starts.
#[derive(Clone, Debug)]
pub struct LaunchRequest {
    pub agent: AgentKind,
    /// A program to run instead of the agent's own, with its arguments.
    pub program: Option<(String, Vec<String>)>,
    pub cwd: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    /// Restored from the last launch and not started yet.
    Dormant,
    Working,
    Idle,
    /// Finished or rang the bell while the user was elsewhere.
    Attention,
    Exited,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AttentionReason {
    #[default]
    Finished,
    /// The program rang the bell, usually to ask for approval or input.
    Bell,
}

/// A message waits for its checkpoint until this is dropped.
type Hold = Option<oneshot::Sender<()>>;

pub(crate) struct Tab {
    pub id: u64,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub program: Option<(String, Vec<String>)>,
    pub session_id: Option<String>,
    /// Shown until the session is known.
    pub fallback_title: String,
    pub terminal_title: Option<String>,
    pub view: Option<Entity<TerminalView>>,
    /// The conversation shown as a chat. Antigravity's shows what runs in `view`, and both
    /// are there; other agents have one or the other.
    pub chat: Option<Entity<ChatView>>,
    /// With both, which one is on screen.
    showing_chat: bool,
    /// Tells what the Antigravity in `view` is doing.
    agy: Option<AgyCli>,
    /// Whether the user switched this tab to the chat, or to the agent's own command line
    /// interface. `None` follows the settings.
    pub as_chat: Option<bool>,
    /// The chat starts as a copy of another conversation.
    pub fork: Option<ForkFrom>,
    /// A fork the agent has not saved yet; see [`settings::SavedFork`].
    pub pending_fork: Option<settings::SavedFork>,
    /// What the user chose in the chat's pickers, kept for the next launch.
    pub choices: std::collections::BTreeMap<String, String>,
    /// The message being written in the chat.
    pub draft: String,
    /// The chat waits for a usage limit to be reset.
    pub wait: Option<settings::SavedWait>,
    /// Sent by itself once the agent is ready.
    pub first_message: Option<String>,
    /// The run of a scheduled task this tab was opened for.
    pub run: Option<crate::scheduled::RunKey>,
    /// Seconds since the epoch, for matching the session the agent creates.
    pub started_at: i64,
    pub last_output: Option<Instant>,
    pub busy_since: Option<Instant>,
    pub attention: bool,
    /// Why and when the tab started waiting for the user.
    pub attention_reason: AttentionReason,
    pub attention_at: i64,
    /// A request for permission is open in the chat. The turn goes on meanwhile, but nothing
    /// happens until the user answers.
    pub asks: bool,
    pub exited: bool,
    pub store: Option<Store>,
    pub snapshotting: bool,
    /// The store is being opened.
    pub opening_store: bool,
    /// A prompt sent while the checkpoint before it could not be taken yet.
    pending_snapshot: Option<Hold>,
    /// The user was told that checkpoints fail here.
    snapshot_failed: bool,
    /// Return presses reported until then come from the composer, which has already
    /// recorded its own checkpoint.
    pub composer_sent_at: Option<Instant>,
    _view_events: Option<Subscription>,
    _chat_events: Option<Subscription>,
}

impl Tab {
    /// The agent runs, as a terminal or a chat.
    pub fn is_live(&self) -> bool {
        self.view.is_some() || self.chat.is_some()
    }

    /// Whether the tab shows its agent as a chat.
    pub fn wants_chat(&self, cx: &App) -> bool {
        self.program.is_none()
            && self.agent.acp_program().is_some()
            && self.as_chat.unwrap_or(settings::get(cx).chat_view)
    }

    /// The chat, if it is what the tab shows.
    pub fn shown_chat(&self) -> Option<&Entity<ChatView>> {
        self.chat
            .as_ref()
            .filter(|_| self.view.is_none() || self.showing_chat)
    }

    /// The terminal, if it is what the tab shows.
    pub fn shown_terminal(&self) -> Option<&Entity<TerminalView>> {
        self.view.as_ref().filter(|_| self.shown_chat().is_none())
    }

    /// Whether the chat and the command line interface show the same running agent, so that
    /// the user can go from one to the other at any time.
    fn shares_cli(&self) -> bool {
        self.program.is_none() && self.agent == AgentKind::Antigravity
    }

    /// Whether the agent is in the middle of a turn, also while it waits for a permission.
    pub fn is_in_turn(&self) -> bool {
        self.asks || self.status() == TabStatus::Working
    }

    pub fn status(&self) -> TabStatus {
        if !self.is_live() {
            TabStatus::Dormant
        } else if self.exited {
            TabStatus::Exited
        } else if self.asks {
            TabStatus::Attention
        } else if self
            .busy_since
            .is_some_and(|since| since.elapsed() >= WORKING_AFTER)
        {
            TabStatus::Working
        } else if self.attention {
            TabStatus::Attention
        } else {
            TabStatus::Idle
        }
    }
}

/// What the side panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SidePage {
    #[default]
    Overview,
    Timeline,
    Changes,
    Tasks,
    Files,
    Terminal,
    Browser,
    SideChat,
    Extensions,
}

impl SidePage {
    pub const ALL: [SidePage; 9] = [
        SidePage::Overview,
        SidePage::Timeline,
        SidePage::Changes,
        SidePage::Tasks,
        SidePage::Files,
        SidePage::Terminal,
        SidePage::Browser,
        SidePage::SideChat,
        SidePage::Extensions,
    ];

    /// The localization key of its tab label.
    pub fn label_key(self) -> &'static str {
        match self {
            SidePage::Overview => "side-overview",
            SidePage::Timeline => "timeline-title",
            SidePage::Changes => "side-changes",
            SidePage::Tasks => "side-tasks",
            SidePage::Files => "side-files",
            SidePage::Terminal => "side-terminal",
            SidePage::Browser => "side-browser",
            SidePage::SideChat => "side-chat",
            SidePage::Extensions => "side-extensions",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SidePage::Overview => "icons/layout-list.svg",
            SidePage::Timeline => "icons/clock.svg",
            SidePage::Changes => "icons/file-diff.svg",
            SidePage::Tasks => "icons/list-checks.svg",
            SidePage::Files => "icons/folder.svg",
            SidePage::Terminal => "icons/square-terminal.svg",
            SidePage::Browser => "icons/globe.svg",
            SidePage::SideChat => "icons/messages-square.svg",
            SidePage::Extensions => "icons/blocks.svg",
        }
    }
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub tab_id: Option<u64>,
    pub session: Option<(AgentKind, String)>,
    pub prompts: Vec<Prompt>,
    pub checkpoints: Vec<Checkpoint>,
    pub loading: bool,
    pub loaded_at: Option<Instant>,
    /// The state recorded before the last restore, so it can be undone.
    pub undo: Option<(PathBuf, Checkpoint)>,
    pub scroll: ScrollHandle,
}

pub(crate) enum Overlay {
    NewSession {
        agent: AgentKind,
        /// Another agent from [`crate::tools`], chosen instead of `agent`.
        tool: Option<crate::tools::Tool>,
        directory: PathBuf,
    },
    Switcher {
        input: Entity<InputState>,
        query: String,
        selected: usize,
    },
    Settings(crate::settings_view::SettingsPage),
    Shortcuts,
    Files(Box<crate::file_finder::FileFinder>),
    Rename(crate::session_marks::Rename),
    Delete(crate::delete_session::Request),
    RemoveProject(crate::projects::Removal),
    Changes(Box<crate::review::ChangesView>),
    Usage(Box<crate::usage_view::UsageView>),
    Tasks(Box<crate::tasks_view::TasksView>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwitchItem {
    Tab(usize),
    Session(usize),
}

pub(crate) struct Notice {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

/// Where a query was found in a session's messages.
pub(crate) struct FoundMessage {
    pub agent: AgentKind,
    pub session_id: String,
    pub role: mansio_agents::search::Role,
    pub snippet: SharedString,
    pub matched: std::ops::Range<usize>,
}

/// The search of message text that runs while the sidebar's search field has a query.
#[derive(Default)]
pub(crate) struct MessageSearch {
    /// The query the results are for.
    pub query: String,
    pub found: Vec<FoundMessage>,
    pub running: bool,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _task: Option<Task<()>>,
}

pub struct Workspace {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: Option<usize>,
    next_tab_id: u64,
    pub(crate) sessions: Vec<SessionSummary>,
    /// Whether they have been read since the launch.
    pub(crate) sessions_known: bool,
    scanning: bool,
    last_scan: Option<Instant>,
    /// When usage was last added to the ledger.
    pub(crate) usage_recorded: Option<Instant>,
    pub(crate) installed: Option<HashSet<AgentKind>>,
    pub(crate) updating: bool,
    pub(crate) cli_tools: crate::cli_updates::Tools,
    pub(crate) limits: crate::limits_view::LimitsState,
    pub(crate) tool_editor: crate::tools_view::Editor,
    pub(crate) tools: Vec<crate::tools::Tool>,
    pub(crate) tab_scroll: ScrollHandle,
    /// IDs of the tabs shown side by side, left then right. One of them is active.
    pub(crate) split: Option<(u64, u64)>,
    /// The next tab to open goes beside the active one.
    split_next: bool,
    pub(crate) search: Entity<InputState>,
    pub(crate) query: String,
    pub(crate) message_search: MessageSearch,
    pub(crate) composer: Entity<TextareaState>,
    pub(crate) timeline: Timeline,
    pub(crate) side_page: SidePage,
    pub(crate) extensions: crate::extensions_panel::ExtensionsState,
    pub(crate) changes: crate::side_panel::ChangesState,
    pub(crate) files: crate::side_panel::FilesState,
    /// Each tab's terminal in the side panel, by tab ID.
    pub(crate) side_terminals: std::collections::HashMap<u64, Entity<TerminalView>>,
    /// Each tab's browser in the side panel, by tab ID.
    pub(crate) browsers: std::collections::HashMap<u64, crate::browser::Browser>,
    /// How wide the window was when last drawn.
    pub(crate) window_width: f32,
    /// The side panel's edge is being dragged.
    pub(crate) side_resizing: bool,
    /// The width while dragging, saved when the drag ends.
    pub(crate) side_drag_width: Option<f32>,
    /// The session list's edge is being dragged, to this width.
    pub(crate) sidebar_resizing: bool,
    pub(crate) sidebar_drag_width: Option<f32>,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) notice: Option<Notice>,
    pub(crate) expanded_groups: HashSet<String>,
    /// Hidden sessions are listed as well.
    pub(crate) show_hidden: bool,
    pub(crate) custom_actions: crate::quick_actions::CustomActions,
    /// The find bar, when open.
    pub(crate) find: Option<crate::find::Find>,
    /// The number on the Dock icon.
    badge: usize,
    /// None until looked at.
    pub(crate) permissions: Option<crate::permissions::Permissions>,
    pub(crate) font_menus: Option<crate::fonts::FontMenus>,
    pub(crate) permissions_watch: Option<Task<()>>,
    /// Tabs closed since the launch, the last one at the end.
    pub(crate) closed_tabs: Vec<SavedTab>,
    /// Sessions being deleted, by their key in the settings.
    pub(crate) deleting: HashSet<String>,
    pub(crate) cleanup: crate::cleanup::Cleanup,
    pub(crate) scheduled: crate::scheduled::Scheduled,
    /// What the running scan finds is out of date already.
    stale_scan: bool,
    window_active: bool,
    tabs_dirty: bool,
    _subscriptions: Vec<Subscription>,
    _ticker: Task<()>,
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

fn same_directory(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub fn home() -> PathBuf {
    mansio_agents::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// The tab to show at launch. The saved one is missing when it ran a program, as those
/// are not reopened; without another in its place the restored tabs would stay hidden.
fn tab_after_launch(saved: Option<usize>, count: usize) -> Option<usize> {
    saved
        .filter(|index| *index < count)
        .or(count.checked_sub(1))
}

/// The panes after a tab becomes active. A tab already on screen only takes the focus;
/// another one replaces the pane that had it, or with `beside` goes to its right.
fn split_after_activation(
    split: Option<(u64, u64)>,
    previous: Option<u64>,
    next: u64,
    beside: bool,
) -> Option<(u64, u64)> {
    match (split, previous) {
        (Some((left, right)), _) if next == left || next == right => split,
        (_, Some(previous)) if beside && previous != next => Some((previous, next)),
        (Some((left, right)), Some(previous)) if previous == left => Some((next, right)),
        (Some((left, right)), Some(previous)) if previous == right => Some((left, next)),
        _ => None,
    }
}

impl Workspace {
    pub fn new(launch: Option<LaunchRequest>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!(cx, "session-search-placeholder"))
        });
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .placeholder(t!(cx, "composer-placeholder"))
        });
        composer.update(cx, |state, cx| state.set_submit_on_enter(true, cx));

        let mut subscriptions = vec![
            cx.subscribe_in(
                &search,
                window,
                |this, state, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.query = state.read(cx).value().to_string();
                        this.search_messages(cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        this.submit_composer(window, cx);
                    }
                },
            ),
            cx.observe_window_bounds(window, |this, _, _| this.save_tabs_later()),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active {
                    for index in 0..this.tabs.len() {
                        if this.is_shown(index) {
                            this.tabs[index].attention = false;
                        }
                    }
                    this.refresh_sessions(cx);
                    this.refresh_limits(crate::limits_view::RECENT, cx);
                }
                cx.notify();
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                crate::theme::apply(window, cx);
            }),
        ];
        subscriptions.shrink_to_fit();

        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut workspace = Self {
            focus_handle: cx.focus_handle(),
            tabs: Vec::new(),
            active: None,
            next_tab_id: 1,
            sessions: Vec::new(),
            sessions_known: false,
            scanning: false,
            last_scan: None,
            usage_recorded: None,
            installed: None,
            updating: false,
            cli_tools: Default::default(),
            limits: Default::default(),
            tool_editor: Default::default(),
            tools: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            split: None,
            split_next: false,
            search,
            query: String::new(),
            message_search: MessageSearch::default(),
            composer,
            timeline: Timeline::default(),
            side_page: SidePage::default(),
            extensions: Default::default(),
            changes: Default::default(),
            files: Default::default(),
            side_terminals: Default::default(),
            browsers: Default::default(),
            window_width: f32::from(window.viewport_size().width),
            side_resizing: false,
            side_drag_width: None,
            sidebar_resizing: false,
            sidebar_drag_width: None,
            overlay: None,
            notice: None,
            expanded_groups: HashSet::new(),
            show_hidden: false,
            custom_actions: Default::default(),
            window_active: true,
            find: None,
            badge: 0,
            closed_tabs: Vec::new(),
            deleting: HashSet::new(),
            cleanup: Default::default(),
            scheduled: crate::scheduled::Scheduled::load(),
            stale_scan: false,
            tabs_dirty: false,
            _subscriptions: subscriptions,
            _ticker: ticker,
            permissions: None,
            font_menus: None,
            permissions_watch: None,
        };
        workspace.detect_installed(cx);
        workspace.refresh_sessions(cx);
        workspace.restore_tabs(window, cx);
        workspace.take_up_runs(cx);
        if let Some(launch) = launch {
            workspace.open_new(launch, window, cx);
        }
        if workspace.tabs.is_empty() {
            window.focus(&workspace.focus_handle, cx);
        }
        workspace.introduce_permissions(cx);
        workspace
    }

    // ----- Sessions -------------------------------------------------------------------

    pub(crate) fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        if self.custom_actions.reload_if_changed() {
            cx.notify();
        }
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.last_scan = Some(Instant::now());
        let task = cx.background_spawn(async move { mansio_agents::scan_all() });
        cx.spawn(async move |this, cx| {
            let sessions = task.await;
            let _ = this.update(cx, |this, cx| {
                this.scanning = false;
                if std::mem::take(&mut this.stale_scan) {
                    // It may still list what was deleted meanwhile.
                    this.refresh_sessions(cx);
                    return;
                }
                this.take_sessions(sessions, cx);
                this.record_usage(cx);
            });
        })
        .detach();
    }

    /// Shows the sessions as they were just read.
    fn take_sessions(&mut self, mut sessions: Vec<SessionSummary>, cx: &mut Context<Self>) {
        sessions.retain(|session| {
            let key = crate::session_marks::key(session.agent, &session.id);
            !self.deleting.contains(&key)
        });
        self.scheduled.name_sessions(&mut sessions);
        crate::session_marks::apply_names(&mut sessions, cx);
        let sessions = steady_order(&self.sessions, sessions, now_secs());
        if !std::mem::replace(&mut self.sessions_known, true) {
            cx.notify();
        }
        if self.sessions != sessions {
            self.sessions = sessions;
            let settings = settings::get(cx);
            let mut order = settings.project_order.clone();
            let mut removed = settings.removed_projects.clone();
            let is_there = |key: &str| !key.is_empty() && Path::new(key).is_dir();
            if crate::projects::place(&mut order, &mut removed, &self.sessions, is_there) {
                settings::update(cx, |settings| {
                    settings.project_order = order;
                    settings.removed_projects = removed;
                });
            }
            self.associate_sessions();
            cx.notify();
        }
    }

    /// Reads the sessions again even if that is being done: they just changed.
    pub(crate) fn rescan_sessions(&mut self, cx: &mut Context<Self>) {
        self.stale_scan = self.scanning;
        self.refresh_sessions(cx);
    }

    /// Finds out which agent CLIs a terminal tab would find: the shell reads the same files.
    fn detect_installed(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let programs: Vec<&str> = AgentKind::ALL
                .iter()
                .filter_map(|kind| kind.program())
                .chain(crate::tools::KNOWN.iter().map(|(_, program)| *program))
                .collect();
            let located = crate::locate::look(&programs);
            let tools = crate::tools::list(&located.names());
            (located, tools)
        });
        cx.spawn(async move |this, cx| {
            let (located, (tools, error)) = task.await;
            let _ = this.update(cx, |this, cx| {
                if settings::get(cx).located != located {
                    settings::update(cx, |settings| settings.located = located);
                    settings::get(cx).apply_data_dirs();
                    this.refresh_sessions(cx);
                }
                this.know_installed(cx);
                this.tools = tools;
                if let Some(error) = error {
                    this.show_notice(error, true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn know_installed(&mut self, cx: &mut Context<Self>) {
        let settings = settings::get(cx);
        self.installed = Some(
            AgentKind::ALL
                .into_iter()
                .filter(|agent| {
                    agent.program().is_none() || settings.program_path(*agent).is_some()
                })
                .collect(),
        );
    }

    pub(crate) fn is_installed(&self, agent: AgentKind) -> bool {
        self.installed
            .as_ref()
            .is_none_or(|installed| installed.contains(&agent))
    }

    pub(crate) fn session_of(&self, tab: &Tab) -> Option<&SessionSummary> {
        let id = tab.session_id.as_deref()?;
        self.sessions
            .iter()
            .find(|session| session.agent == tab.agent && session.id == id)
    }

    pub(crate) fn tab_title(&self, tab: &Tab, cx: &App) -> String {
        self.session_of(tab)
            .map(|session| session.title.clone())
            .or_else(|| {
                tab.terminal_title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
            })
            .or_else(|| (!tab.fallback_title.is_empty()).then(|| tab.fallback_title.clone()))
            .unwrap_or_else(|| Self::default_title(tab.agent, &tab.cwd, cx))
    }

    /// Links tabs started without a known session ID to the session their agent created:
    /// the newest unclaimed session of the same agent in the same directory, updated after
    /// the tab started.
    fn associate_sessions(&mut self) {
        let mut changed = false;
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            if tab.session_id.is_some()
                || !tab.agent.has_sessions()
                || tab.view.is_none()
                || tab.chat.is_some()
                || tab.program.is_some()
            {
                continue;
            }
            let claimed: HashSet<&str> = self
                .tabs
                .iter()
                .filter_map(|tab| tab.session_id.as_deref())
                .collect();
            let found = self
                .sessions
                .iter()
                .filter(|session| {
                    session.agent == tab.agent && session.updated + 2 >= tab.started_at
                })
                .filter(|session| !claimed.contains(session.id.as_str()))
                .filter(|session| {
                    session
                        .cwd
                        .as_deref()
                        .is_some_and(|cwd| same_directory(cwd, &tab.cwd))
                })
                .max_by_key(|session| session.updated)
                .map(|session| session.id.clone());
            if let Some(id) = found {
                self.tabs[index].session_id = Some(id);
                changed = true;
            }
        }
        if changed {
            self.timeline.loaded_at = None;
            self.save_tabs_later();
        }
    }

    // ----- Tabs ---------------------------------------------------------------------

    pub(crate) fn push_tab(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        session_id: Option<String>,
        title: String,
    ) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            id,
            agent,
            cwd,
            program: None,
            session_id,
            fallback_title: title,
            terminal_title: None,
            view: None,
            chat: None,
            showing_chat: false,
            agy: None,
            as_chat: None,
            fork: None,
            pending_fork: None,
            choices: Default::default(),
            draft: String::new(),
            wait: None,
            first_message: None,
            run: None,
            started_at: now_secs(),
            last_output: None,
            busy_since: None,
            attention: false,
            attention_reason: AttentionReason::Finished,
            attention_at: 0,
            asks: false,
            exited: false,
            store: None,
            snapshotting: false,
            opening_store: false,
            pending_snapshot: None,
            snapshot_failed: false,
            composer_sent_at: None,
            _view_events: None,
            _chat_events: None,
        });
        self.tabs.len() - 1
    }

    fn default_title(agent: AgentKind, cwd: &Path, cx: &App) -> String {
        let name = if agent == AgentKind::Shell {
            t!(cx, "agent-shell")
        } else {
            agent.product_name().to_owned()
        };
        let directory = cwd.file_name().map_or_else(
            || cwd.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        format!("{name} · {directory}")
    }

    /// Starts a new session.
    pub(crate) fn open_new(
        &mut self,
        launch: LaunchRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LaunchRequest {
            agent,
            program,
            cwd,
        } = launch;
        let (args, session_id) = if program.is_some() {
            (Vec::new(), None)
        } else {
            agent.new_session()
        };
        // An empty title means "agent · directory", formatted in the current language.
        let title = program
            .as_ref()
            .and_then(|(program, args)| {
                self.tools.iter().find(|tool| {
                    tool.command.first() == Some(program) && tool.command[1..] == args[..]
                })
            })
            .map(|tool| tool.name.clone())
            .unwrap_or_default();
        settings::update(cx, |settings| settings.remember_directory(&cwd));
        let index = self.push_tab(agent, cwd, session_id, title);
        self.tabs[index].program = program;
        self.start_tab(index, args, window, cx);
        self.activate(index, window, cx);
    }

    /// Searches the text of every session's messages for the sidebar's query, after a
    /// pause in typing. A new query cancels the search before it.
    fn search_messages(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        const PAUSE: Duration = Duration::from_millis(250);
        const LIMIT: usize = 200;
        let query = self.query.trim().to_owned();
        if query == self.message_search.query {
            return;
        }
        self.message_search.cancel.store(true, Ordering::Relaxed);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        self.message_search = MessageSearch {
            query: query.clone(),
            cancel: cancel.clone(),
            ..MessageSearch::default()
        };
        // One character matches nearly everything; titles are searched for it already.
        let Some(compiled) = (query.chars().count() >= 2)
            .then(|| mansio_agents::search::Query::new(&query))
            .flatten()
        else {
            return;
        };
        self.message_search.running = true;
        let sessions = self.sessions.clone();
        self.message_search._task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let found = cx
                .background_spawn(async move {
                    let mut found = Vec::new();
                    let updates = |session: &SessionSummary| crate::chat_cache::file(&session.id);
                    mansio_agents::search::search(
                        &sessions,
                        &compiled,
                        LIMIT,
                        &cancel,
                        updates,
                        |hit| {
                            let session = &sessions[hit.session];
                            found.push(FoundMessage {
                                agent: session.agent,
                                session_id: session.id.clone(),
                                role: hit.role,
                                snippet: hit.snippet.into(),
                                matched: hit.matched,
                            });
                        },
                    );
                    found
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.message_search.query == query {
                    this.message_search.found = found;
                    this.message_search.running = false;
                    cx.notify();
                }
            });
        }));
    }

    /// Opens a past session: switches to its tab if it is open, else resumes it in a new one.
    pub(crate) fn open_session(
        &mut self,
        session: &SessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|tab| {
            tab.agent == session.agent && tab.session_id.as_deref() == Some(session.id.as_str())
        }) {
            self.activate(index, window, cx);
            return;
        }
        if session_in_use_elsewhere(session) {
            let message = t!(cx, "confirm-resume-in-use", title = session.title.clone());
            let detail = t!(cx, "confirm-resume-in-use-detail");
            let answers = [
                PromptButton::ok(t!(cx, "action-open-anyway")),
                PromptButton::cancel(t!(cx, "action-cancel")),
            ];
            let answer = window.prompt(PromptLevel::Warning, &message, Some(&detail), &answers, cx);
            let session = session.clone();
            cx.spawn_in(window, async move |this, cx| {
                if answer.await == Ok(0) {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.resume_session(&session, window, cx);
                    });
                }
            })
            .detach();
            return;
        }
        self.resume_session(session, window, cx);
    }

    fn resume_session(
        &mut self,
        session: &SessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = session
            .cwd
            .clone()
            .filter(|cwd| cwd.is_dir())
            .unwrap_or_else(home);
        let index = self.push_tab(
            session.agent,
            cwd,
            Some(session.id.clone()),
            session.title.clone(),
        );
        self.start_tab(index, session.agent.resume_args(&session.id), window, cx);
        self.activate(index, window, cx);
    }

    /// Opens a chat tab that starts as a copy of another conversation.
    fn open_fork(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        title: String,
        fork: ForkFrom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = t!(cx, "tab-fork-title", title = title);
        let index = self.push_tab(agent, cwd, None, title);
        if agent.served_by_mansio()
            && let Some(session_id) = fork.session_id.clone()
        {
            self.tabs[index].pending_fork = Some(settings::SavedFork {
                session_id,
                cursor: fork.cursor.clone(),
                text: fork.text.clone(),
            });
        }
        self.tabs[index].fork = Some(fork);
        // It is shown as the chat it comes from, whatever the settings say.
        self.tabs[index].as_chat = Some(true);
        self.start_tab(index, Vec::new(), window, cx);
        self.activate(index, window, cx);
        self.save_tabs_later();
    }

    /// Copies a session into a new one, in a new tab.
    pub(crate) fn fork_session(
        &mut self,
        session: &SessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = session
            .cwd
            .clone()
            .filter(|cwd| cwd.is_dir())
            .unwrap_or_else(home);
        // Agents shown as a chat fork through their ACP server, which opens the copy
        // at once (a fork made on the command line exists only after its first message).
        if session.agent.acp_program().is_some() && settings::get(cx).chat_view {
            let fork = ForkFrom {
                session_id: Some(session.id.clone()),
                cursor: None,
                back_to: None,
                history: crate::chat_cache::load(&session.id).unwrap_or_default(),
                text: String::new(),
                images: Vec::new(),
            };
            self.open_fork(session.agent, cwd, session.title.clone(), fork, window, cx);
            return;
        }
        let Some((args, new_id)) = session.agent.fork_args(&session.id) else {
            self.show_notice(
                t!(
                    cx,
                    "notice-fork-unsupported",
                    agent = session.agent.product_name()
                ),
                true,
                cx,
            );
            return;
        };
        let title = t!(cx, "tab-fork-title", title = session.title.clone());
        let index = self.push_tab(session.agent, cwd, new_id, title);
        self.start_tab(index, args, window, cx);
        self.activate(index, window, cx);
    }

    pub(crate) fn start_tab(
        &mut self,
        index: usize,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs[index].shares_cli() {
            self.start_agy(index, window, cx);
        } else if self.tabs[index].wants_chat(cx) {
            self.start_chat(index, window, cx);
        } else {
            let tab = &mut self.tabs[index];
            tab.chat = None;
            tab.asks = false;
            self.start_terminal(index, args, window, cx);
        }
    }

    /// Starts Antigravity's command line interface, and the chat that shows it if the tab
    /// wants one.
    fn start_agy(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        tab.showing_chat = tab.wants_chat(cx);
        if tab.showing_chat && tab.chat.is_none() {
            self.start_chat(index, window, cx);
        }
        // Otherwise the chat asks for it when the copy is there.
        let copies = |chat: &Entity<ChatView>| chat.read(cx).makes_copy();
        if !self.tabs[index].chat.as_ref().is_some_and(copies) {
            self.run_agy(index, window, cx);
        }
    }

    /// Runs Antigravity's command line interface in a tab, in place of the one that ran.
    fn run_agy(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        tab.view = None;
        tab.agy = None;
        match AgyCli::new(tab.session_id.as_deref(), &tab.choices, cx) {
            Ok((agy, args)) => {
                tab.agy = Some(agy);
                self.start_terminal(index, args, window, cx);
                self.attach_chat(index, window, cx);
            }
            Err(error) => {
                let text = t!(cx, "notice-open-failed", error = error.to_string());
                if let Some(chat) = &tab.chat {
                    chat.update(cx, |chat, cx| chat.failed(text.clone(), cx));
                }
                self.show_notice(text, true, cx);
            }
        }
    }

    /// Has the chat show the command line interface that runs in the same tab.
    fn attach_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        let (Some(chat), Some(view), Some(agy)) = (&tab.chat, &tab.view, &tab.agy) else {
            return;
        };
        let (cli, problem) = {
            let view = view.read(cx);
            (view.handle(), view.problem().map(str::to_owned))
        };
        chat.update(cx, |chat, cx| match cli {
            Some(cli) => chat.show_cli(agy.attach(cli), window, cx),
            None => chat.failed(problem.unwrap_or_default(), cx),
        });
    }

    fn start_terminal(
        &mut self,
        index: usize,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[index];
        let mut command = match (&tab.program, tab.agent.program()) {
            (Some((program, program_args)), _) => {
                Command::new(program.clone(), program_args.clone())
            }
            (None, Some(program)) => Command::new(
                crate::locate::program(tab.agent, cx).unwrap_or_else(|| program.to_owned()),
                args,
            ),
            (None, None) => Command::login_shell(),
        };
        command.working_directory = Some(tab.cwd.clone());
        command.env.extend(settings::agent_env(tab.agent, cx));
        let view = cx.new(|cx| {
            let mut view = TerminalView::new(command, window, cx);
            if tab.shares_cli() {
                view.watch_agy_usage();
            }
            view
        });
        let tab_id = tab.id;
        tab._view_events =
            Some(
                cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
                    this.on_terminal_event(tab_id, event, window, cx);
                }),
            );
        tab.exited = view.read(cx).has_exited();
        tab.view = Some(view);
        tab.started_at = now_secs();
        tab.last_output = None;
        tab.busy_since = None;
        tab.attention = false;
        if tab.store.is_none() && settings::get(cx).snapshots && Store::supports(&tab.cwd) {
            self.open_store(index, cx);
        }
    }

    fn start_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        let Some(program) = tab.agent.acp_program() else {
            return;
        };
        let resume = tab.session_id.clone();
        let cwd = tab.cwd.clone();
        let fork = tab.fork.take();
        let choices = tab.choices.clone();
        let chat = cx.new(|cx| ChatView::new(program, cwd, resume, fork, window, cx));
        let (draft, wait) = (tab.draft.clone(), tab.wait);
        let first_message = tab.first_message.take();
        chat.update(cx, |chat, cx| {
            chat.restore_choices(choices);
            if let Some(text) = first_message {
                chat.send_when_ready(text);
            }
            if let Some(wait) = wait {
                chat.restore_wait(wait, cx);
            }
            // A fork brings its own.
            if !draft.is_empty() {
                chat.restore_draft(draft, window, cx);
            }
        });
        let tab_id = tab.id;
        tab._chat_events =
            Some(
                cx.subscribe_in(&chat, window, move |this, _, event, window, cx| {
                    this.on_chat_event(tab_id, event, window, cx);
                }),
            );
        if !tab.shares_cli() {
            tab.view = None;
        }
        tab.chat = Some(chat);
        tab.exited = false;
        tab.started_at = now_secs();
        tab.last_output = None;
        tab.busy_since = None;
        tab.attention = false;
        if tab.store.is_none() && settings::get(cx).snapshots && Store::supports(&tab.cwd) {
            self.open_store(index, cx);
        }
    }

    /// Switches a tab between the chat and the agent's own command line interface, going on
    /// with the session.
    pub(crate) fn toggle_cli(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.program.is_some() || tab.agent.acp_program().is_none() {
            let agent = tab.agent.product_name();
            self.show_notice(t!(cx, "notice-no-chat", agent = agent), true, cx);
            return;
        }
        if tab.shares_cli() {
            self.show_other_side(index, window, cx);
            return;
        }
        if tab
            .chat
            .as_ref()
            .is_some_and(|chat| chat.read(cx).is_running())
            || tab.is_in_turn()
        {
            self.show_notice(t!(cx, "notice-switch-while-working"), true, cx);
            return;
        }
        // It would end them.
        if tab
            .chat
            .as_ref()
            .is_some_and(|chat| chat.read(cx).running_tasks() > 0)
        {
            self.show_notice(t!(cx, "notice-switch-with-tasks"), true, cx);
            return;
        }
        if tab.chat.is_some() && tab.pending_fork.is_some() {
            self.show_notice(t!(cx, "notice-switch-unsaved-fork"), true, cx);
            return;
        }
        if tab.view.is_none() || tab.session_id.is_some() {
            self.switch_mode(index, window, cx);
            return;
        }
        // The session the agent began on its own is known once the list has been read again.
        let tab_id = tab.id;
        let scan = cx.background_spawn(async move { mansio_agents::scan_all() });
        cx.spawn_in(window, async move |this, cx| {
            let sessions = scan.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.take_sessions(sessions, cx);
                this.associate_sessions();
                if let Some(index) = this.tabs.iter().position(|tab| tab.id == tab_id)
                    && this.tabs[index].view.is_some()
                {
                    this.switch_mode(index, window, cx);
                }
            });
        })
        .detach();
    }

    /// Shows the chat of a running command line interface, or that itself again. The agent
    /// does not notice.
    fn show_other_side(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.active == Some(index);
        let to_chat = self.tabs[index].shown_chat().is_none();
        // Before the find bar turns to the other one.
        let finds = self
            .find
            .as_ref()
            .is_some_and(|find| find.tab_id == self.tabs[index].id);
        if finds {
            self.find_in(self.tabs[index].id, "", mansio_term::Step::Stay, cx);
        }
        let tab = &mut self.tabs[index];
        tab.as_chat = Some(to_chat);
        let Some(view) = tab.view.clone() else {
            // It is not running yet.
            tab.showing_chat = to_chat;
            if tab.chat.is_none() {
                self.wake(index, window, cx);
            }
            cx.notify();
            return;
        };
        tab.showing_chat = to_chat;
        if to_chat {
            view.update(cx, |view, _| view.rest());
            match tab.chat.clone() {
                Some(chat) => chat.update(cx, |chat, cx| chat.shown(cx)),
                None => {
                    if tab.agy.is_some() && !tab.exited {
                        self.start_chat(index, window, cx);
                        self.attach_chat(index, window, cx);
                        if let Some(chat) = self.tabs[index].chat.clone() {
                            chat.update(cx, |chat, cx| chat.shown(cx));
                        }
                    } else {
                        self.start_agy(index, window, cx);
                    }
                }
            }
        } else if let Some(chat) = tab.chat.clone() {
            chat.update(cx, |chat, _| chat.hidden());
        }
        // What is being written goes along.
        if here {
            let chat = self.tabs[index].chat.clone();
            if to_chat {
                let written = self.composer.read(cx).value().to_string();
                if let Some(chat) = chat.filter(|_| !written.trim().is_empty()) {
                    self.composer
                        .update(cx, |state, cx| state.set_value("", window, cx));
                    chat.update(cx, |chat, cx| chat.insert_draft(&written, window, cx));
                }
            } else if let Some(chat) = chat {
                let written = chat.read(cx).draft(cx);
                if !written.trim().is_empty() {
                    chat.update(cx, |chat, cx| chat.restore_draft(String::new(), window, cx));
                    self.put_in_composer(written, window, cx);
                }
            }
            self.focus_terminal(window, cx);
        }
        if finds {
            self.find(mansio_term::Step::Stay, cx);
        }
        self.save_tabs(cx);
        cx.notify();
    }

    fn switch_mode(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let to_chat = !self.tabs[index].wants_chat(cx);
        let listed = self.session_of(&self.tabs[index]).is_some();
        // What is being written goes along. The command line interfaces share one composer.
        let here = self.active == Some(index);
        let written = match &self.tabs[index].chat {
            Some(chat) => chat.read(cx).draft(cx),
            None if here => self.composer.read(cx).value().to_string(),
            None => String::new(),
        };
        if here && to_chat {
            self.composer
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        let tab = &mut self.tabs[index];
        let mut nothing_said = false;
        if let Some(chat) = tab.chat.as_ref().map(|chat| chat.read(cx)) {
            nothing_said = chat.prompts().is_empty() && !listed;
            if let Some(id) = chat.session_id() {
                tab.session_id = Some(id.to_owned());
            }
        }
        tab.as_chat = Some(to_chat);
        tab.draft = written.clone();
        tab.view = None;
        tab.chat = None;
        tab.asks = false;
        tab._view_events = None;
        tab._chat_events = None;
        let args = if nothing_said && !to_chat {
            // Agents keep a session only once it has a message.
            let (args, id) = tab.agent.new_session();
            tab.session_id = id;
            args
        } else {
            tab.session_id
                .as_deref()
                .map(|id| tab.agent.resume_args(id))
                .unwrap_or_default()
        };
        self.start_tab(index, args, window, cx);
        if here && !to_chat && !written.trim().is_empty() {
            self.tabs[index].draft.clear();
            self.put_in_composer(written, window, cx);
        } else {
            self.focus_terminal(window, cx);
        }
        self.save_tabs(cx);
        cx.notify();
    }

    fn open_store(&mut self, index: usize, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.tabs[index].opening_store, true) {
            return;
        }
        let tab_id = self.tabs[index].id;
        let cwd = self.tabs[index].cwd.clone();
        let data = settings::data_dir().join("snapshots");
        let task = cx.background_spawn(async move { Store::open(&data, &cwd) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.opening_store = false;
                    match result {
                        Ok(store) => tab.store = Some(store),
                        Err(error) => log::warn!("snapshots unavailable: {error}"),
                    }
                }
                this.take_pending_snapshot(tab_id, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Restarts a tab that is dormant or has exited, resuming its session when known.
    pub(crate) fn wake(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let args = match (&tab.session_id, tab.program.is_some()) {
            (Some(id), false) if tab.agent.has_sessions() => tab.agent.resume_args(id),
            _ => Vec::new(),
        };
        self.start_tab(index, args, window, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(crate) fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let previous = self
            .active
            .and_then(|active| self.tabs.get(active))
            .map(|tab| tab.id);
        self.split = split_after_activation(
            self.split,
            previous,
            self.tabs[index].id,
            std::mem::take(&mut self.split_next),
        );
        self.active = Some(index);
        self.drop_stale_find(cx);
        self.tab_scroll.scroll_to_item(index);
        self.tabs[index].attention = false;
        if !self.tabs[index].is_live() {
            self.wake(index, window, cx);
        }
        self.overlay = None;
        self.focus_terminal(window, cx);
        self.timeline.loaded_at = None;
        self.refresh_timeline(cx);
        match self.side_page {
            SidePage::Terminal => self.ensure_side_terminal(window, cx),
            SidePage::Browser => self.ensure_browser(window, cx),
            _ => {}
        }
        self.save_tabs(cx);
        cx.notify();
    }

    /// Whether the tab is on screen: active, or beside the active one.
    pub(crate) fn is_shown(&self, index: usize) -> bool {
        self.active == Some(index)
            || self.tabs.get(index).is_some_and(|tab| {
                self.split
                    .is_some_and(|(left, right)| tab.id == left || tab.id == right)
            })
    }

    /// Shows a tab to the right of the active one and makes it active.
    pub(crate) fn open_beside(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_next = true;
        self.activate(index, window, cx);
    }

    /// Goes back to one pane, or shows the next tab beside this one. With a single tab,
    /// asks for a new session to put there.
    pub(crate) fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active else { return };
        if self.split.take().is_some() {
            self.save_tabs(cx);
            cx.notify();
        } else if self.tabs.len() > 1 {
            self.open_beside((active + 1) % self.tabs.len(), window, cx);
        } else {
            self.open_new_session_dialog(None, window, cx);
            self.split_next = true;
        }
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        settings::update(cx, |settings| {
            settings.show_sidebar = !settings.show_sidebar
        });
        cx.notify();
    }

    /// Collapses or expands a sidebar group, remembering the choice.
    pub(crate) fn toggle_group(&mut self, key: String, cx: &mut Context<Self>) {
        settings::update(cx, |settings| {
            if let Some(position) = settings.collapsed_groups.iter().position(|k| *k == key) {
                settings.collapsed_groups.remove(position);
            } else {
                settings.collapsed_groups.push(key);
            }
        });
        cx.notify();
    }

    /// Tabs waiting for the user, the longest-waiting first.
    pub(crate) fn waiting_tabs(&self) -> Vec<usize> {
        let mut waiting: Vec<usize> = (0..self.tabs.len())
            .filter(|&index| self.tabs[index].status() == TabStatus::Attention)
            // The user looks at a request on screen already.
            .filter(|&index| !self.is_shown(index) || self.tabs[index].attention)
            .collect();
        waiting.sort_by_key(|&index| self.tabs[index].attention_at);
        waiting
    }

    /// Switches to the tab that has waited longest.
    pub(crate) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.waiting_tabs().first() {
            Some(&index) => self.activate(index, window, cx),
            None => self.show_notice(t!(cx, "notice-nothing-waiting"), false, cx),
        }
    }

    /// Sends a quick action to the active tab's program.
    pub(crate) fn run_quick_action(
        &mut self,
        action: crate::quick_actions::QuickAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.shown_chat().cloned())
        {
            chat.update(cx, |chat, cx| match action.input {
                crate::quick_actions::Input::Keys(_) => chat.stop(window, cx),
                crate::quick_actions::Input::Text(text) => chat.send_text(text, cx),
            });
            self.focus_terminal(window, cx);
            return;
        }
        let Some(view) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .filter(|tab| !tab.exited)
            .and_then(|tab| tab.view.clone())
        else {
            self.show_notice(t!(cx, "notice-not-running"), true, cx);
            return;
        };
        view.update(cx, |view, cx| match action.input {
            crate::quick_actions::Input::Keys(keys) => view.send_sequence(keys, cx),
            // Slash commands are typed so the program's command menu sees them.
            crate::quick_actions::Input::Text(text) if text.starts_with('/') => {
                view.send_sequence(vec![text.into_bytes().into(), (&b"\r"[..]).into()], cx)
            }
            crate::quick_actions::Input::Text(text) => view.submit_text(&text, cx),
        });
        self.focus_terminal(window, cx);
    }

    /// Opens `prices.json` in the default text editor, creating it if needed.
    pub(crate) fn edit_prices(&mut self, cx: &mut Context<Self>) {
        self.edit_file(crate::prices::ensure_file(), cx);
    }

    /// Opens `shortcuts.json` in the default text editor, creating it if needed.
    pub(crate) fn edit_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.edit_file(crate::keymap::ensure_file(), cx);
    }

    /// Opens `quick-actions.json` in the default text editor, creating it if needed.
    pub(crate) fn edit_quick_actions(&mut self, cx: &mut Context<Self>) {
        self.edit_file(crate::quick_actions::ensure_file(), cx);
    }

    /// Opens `agents.json` in the default text editor, creating it if needed.
    pub(crate) fn edit_tools(&mut self, cx: &mut Context<Self>) {
        self.edit_file(crate::tools::ensure_file(), cx);
    }

    fn edit_file(&mut self, file: std::io::Result<PathBuf>, cx: &mut Context<Self>) {
        let result = file.and_then(|path| {
            std::process::Command::new("open")
                .arg("-t")
                .arg(path)
                .status()
                .map(|_| ())
        });
        if let Err(error) = result {
            self.show_notice(
                t!(cx, "notice-open-failed", error = error.to_string()),
                true,
                cx,
            );
        }
    }

    pub(crate) fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.shown_chat().cloned())
        {
            let handle = chat.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            return;
        }
        if let Some(view) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.view.clone())
        {
            let handle = view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.is_in_turn() {
            let message = t!(cx, "confirm-close-working", title = self.tab_title(tab, cx));
            let answers = [
                PromptButton::ok(t!(cx, "action-close")),
                PromptButton::cancel(t!(cx, "action-cancel")),
            ];
            let answer = window.prompt(PromptLevel::Warning, &message, None, &answers, cx);
            let tab_id = tab.id;
            cx.spawn_in(window, async move |this, cx| {
                if answer.await == Ok(0) {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if let Some(index) = this.tabs.iter().position(|tab| tab.id == tab_id) {
                            this.remove_tab(index, window, cx);
                        }
                    });
                }
            })
            .detach();
            return;
        }
        self.remove_tab(index, window, cx);
    }

    pub(crate) fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let removed = self.forget_tab(index, cx);
        let other = self
            .split
            .and_then(|(left, right)| match removed {
                id if id == left => Some(right),
                id if id == right => Some(left),
                _ => None,
            })
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id));
        if other.is_some() {
            self.split = None;
        }
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            // The tab beside it takes the whole width.
            _ if other.is_some() => other,
            Some(active) if active > index => Some(active - 1),
            Some(active) if active == index => Some(index.min(self.tabs.len() - 1)),
            other => other,
        };
        if let Some(active) = self.active {
            self.activate(active, window, cx);
        } else {
            window.focus(&self.focus_handle, cx);
            self.timeline = Timeline::default();
            self.save_tabs(cx);
        }
        cx.notify();
    }

    /// Takes a tab out of the list, which ends its agent. Returns its ID.
    pub(crate) fn forget_tab(&mut self, index: usize, cx: &mut Context<Self>) -> u64 {
        // Dropping the view drops the terminal, which shuts the program down.
        if self.tabs[index].program.is_none() {
            let saved = self.saved_tab(&self.tabs[index]);
            self.closed_tabs.push(saved);
            if self.closed_tabs.len() > MAX_CLOSED_TABS {
                self.closed_tabs.remove(0);
            }
        }
        let removed = self.tabs.remove(index);
        // So does this for its shell and its browser in the side panel.
        self.side_terminals.remove(&removed.id);
        self.browsers.remove(&removed.id);
        if let Some(key) = &removed.run {
            self.end_open_run(key, cx);
        }
        removed.id
    }

    fn select_relative(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let count = self.tabs.len() as isize;
        let current = self.active.unwrap_or(0) as isize;
        self.activate((current + delta).rem_euclid(count) as usize, window, cx);
    }

    /// Adds a tab as it was saved, without starting it. `None` for an unknown agent.
    fn open_saved(&mut self, saved: &SavedTab) -> Option<usize> {
        let agent = AgentKind::from_id(&saved.agent)?;
        let cwd = saved
            .cwd
            .clone()
            .filter(|cwd| cwd.is_dir())
            .unwrap_or_else(home);
        if let Some(fork) = &saved.fork_of {
            let index = self.push_tab(agent, cwd, None, saved.title.clone());
            self.tabs[index].fork = Some(ForkFrom {
                session_id: Some(fork.session_id.clone()),
                cursor: fork.cursor.clone(),
                back_to: None,
                history: if fork.cursor.is_none() {
                    crate::chat_cache::load(&fork.session_id).unwrap_or_default()
                } else {
                    Vec::new()
                },
                text: fork.text.clone(),
                images: Vec::new(),
            });
            self.tabs[index].pending_fork = Some(fork.clone());
            self.tabs[index].choices = saved.choices.clone();
            self.tabs[index].draft = saved.draft.clone();
            return Some(index);
        }
        let index = self.push_tab(agent, cwd, saved.session_id.clone(), saved.title.clone());
        self.tabs[index].as_chat = match (saved.terminal, saved.chat) {
            (true, _) => Some(false),
            (_, true) => Some(true),
            _ => None,
        };
        self.tabs[index].choices = saved.choices.clone();
        self.tabs[index].draft = saved.draft.clone();
        self.tabs[index].wait = saved.wait;
        self.tabs[index].run = saved.run.clone();
        Some(index)
    }

    /// Opens the tab closed last again.
    fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(saved) = self.closed_tabs.pop() {
            // The session may be open again already.
            let open = saved.session_id.as_deref().and_then(|id| {
                self.tabs.iter().position(|tab| {
                    tab.agent.id() == saved.agent && tab.session_id.as_deref() == Some(id)
                })
            });
            if open.is_some() {
                continue;
            }
            if let Some(index) = self.open_saved(&saved) {
                self.activate(index, window, cx);
                return;
            }
        }
    }

    fn restore_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = settings::get(cx).clone();
        if !settings.reopen_tabs {
            return;
        }
        for saved in &settings.open_tabs {
            self.open_saved(saved);
        }
        if let Some(active) = tab_after_launch(settings.active_tab, self.tabs.len()) {
            self.activate(active, window, cx);
        }
        if let Some((left, right)) = settings.split_tabs
            && left != right
            && let (Some(left_tab), Some(right_tab)) = (self.tabs.get(left), self.tabs.get(right))
            && self
                .active
                .is_some_and(|active| active == left || active == right)
        {
            self.split = Some((left_tab.id, right_tab.id));
            let beside = if self.active == Some(left) {
                right
            } else {
                left
            };
            if !self.tabs[beside].is_live() {
                self.wake(beside, window, cx);
            }
            self.save_tabs(cx);
        }
        // Start the other agy chats in the background: agy takes seconds to open a
        // conversation, and a chat that is ready by the time it is chosen shows no wait.
        // Claude Code starts in about a second, not worth a process per tab.
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            if tab.is_live() || !tab.wants_chat(cx) {
                continue;
            }
            if tab.shares_cli() {
                self.start_agy(index, window, cx);
            } else if tab.wait.is_some_and(|wait| wait.continues) {
                // It is to go on by itself.
                self.wake(index, window, cx);
            }
        }
        crate::chat_cache::prune();
    }

    /// What it takes to open `tab` again.
    fn saved_tab(&self, tab: &Tab) -> SavedTab {
        SavedTab {
            agent: tab.agent.id().to_owned(),
            session_id: tab.session_id.clone(),
            cwd: Some(tab.cwd.clone()),
            title: self.session_of(tab).map_or_else(
                || tab.fallback_title.clone(),
                |session| session.title.clone(),
            ),
            terminal: tab.as_chat == Some(false),
            chat: tab.as_chat == Some(true) && tab.pending_fork.is_none(),
            fork_of: tab.pending_fork.clone(),
            choices: tab.choices.clone(),
            draft: tab.draft.clone(),
            wait: tab.wait,
            run: tab.run.clone(),
        }
    }

    pub(crate) fn save_tabs(&mut self, cx: &mut Context<Self>) {
        let tabs: Vec<SavedTab> = self
            .tabs
            .iter()
            .filter(|tab| tab.program.is_none())
            .map(|tab| self.saved_tab(tab))
            .collect();
        // Positions among the saved tabs, which leave out those running a program.
        let position = |id: u64| {
            self.tabs
                .iter()
                .filter(|tab| tab.program.is_none())
                .position(|tab| tab.id == id)
        };
        let active = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| position(tab.id));
        let split = self
            .split
            .and_then(|(left, right)| Some((position(left)?, position(right)?)));
        settings::update(cx, |settings| {
            settings.open_tabs = tabs;
            settings.active_tab = active;
            settings.split_tabs = split;
        });
    }

    fn save_tabs_later(&mut self) {
        self.tabs_dirty = true;
    }

    // ----- Terminal events and status --------------------------------------------------

    fn on_terminal_event(
        &mut self,
        tab_id: u64,
        event: &TerminalViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if let TerminalViewEvent::AgyUsage(generation) = event {
            let tab = &self.tabs[index];
            if tab.shares_cli()
                && let Some(view) = &tab.view
            {
                self.read_usage_page(view.downgrade(), *generation, cx);
            }
            return;
        }
        if *event == TerminalViewEvent::FilesDropped {
            if self.active != Some(index) {
                self.activate(index, window, cx);
            }
            return;
        }
        let is_visible = self.is_shown(index) && self.window_active;
        let tab = &mut self.tabs[index];
        // A chat that shows the same agent knows better what it is doing.
        if tab.chat.is_some()
            && !matches!(
                event,
                TerminalViewEvent::Exited(_) | TerminalViewEvent::Submitted
            )
        {
            return;
        }
        match event {
            TerminalViewEvent::FilesDropped | TerminalViewEvent::AgyUsage(_) => {}
            TerminalViewEvent::Output => {
                let now = Instant::now();
                tab.last_output = Some(now);
                tab.busy_since.get_or_insert(now);
            }
            TerminalViewEvent::Bell => {
                if !is_visible {
                    tab.attention = true;
                    tab.attention_reason = AttentionReason::Bell;
                    tab.attention_at = now_secs();
                    let title = t!(
                        cx,
                        "notify-attention-title",
                        agent = tab.agent.product_name()
                    );
                    self.notify(index, title, cx);
                }
            }
            TerminalViewEvent::Title(title) => {
                tab.terminal_title = (!title.is_empty()).then(|| strip_spinner(title));
            }
            TerminalViewEvent::Exited(_) => {
                tab.exited = true;
                tab.busy_since = None;
                self.refresh_sessions(cx);
            }
            TerminalViewEvent::Submitted => {
                let from_composer = tab
                    .composer_sent_at
                    .take()
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
                if !from_composer {
                    self.take_snapshot(index, None, cx);
                }
            }
        }
        cx.notify();
    }

    fn on_chat_event(
        &mut self,
        tab_id: u64,
        event: &ChatEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if let ChatEvent::Fork(fork) = event {
            let title = self.tab_title(&self.tabs[index], cx);
            self.open_fork(
                self.tabs[index].agent,
                self.tabs[index].cwd.clone(),
                title,
                fork.clone(),
                window,
                cx,
            );
            return;
        }
        if let ChatEvent::NeedsCli { resume } = event {
            self.tabs[index].session_id = resume.clone();
            self.run_agy(index, window, cx);
            self.save_tabs_later();
            return;
        }
        if let ChatEvent::ShowCli = event {
            if self.tabs[index].shown_chat().is_some() {
                self.show_other_side(index, window, cx);
            }
            return;
        }
        if let ChatEvent::FilesDropped = event {
            if self.active != Some(index) {
                self.activate(index, window, cx);
            }
            return;
        }
        let is_visible = self.is_shown(index) && self.window_active;
        let tab = &mut self.tabs[index];
        let asks = tab.chat.as_ref().is_some_and(|chat| chat.read(cx).asks());
        if std::mem::replace(&mut tab.asks, asks) != asks {
            cx.notify();
        }
        match event {
            ChatEvent::Session(id) => {
                tab.exited = false;
                if tab.session_id.as_deref() != Some(id.as_str()) {
                    tab.session_id = Some(id.clone());
                    self.save_tabs_later();
                }
                self.run_has_session(index, id, cx);
                self.learn_offers(index, cx);
                self.refresh_sessions(cx);
                self.timeline.loaded_at = None;
                self.refresh_timeline(cx);
            }
            ChatEvent::Drafted => {
                if let Some(chat) = &tab.chat {
                    tab.draft = chat.read(cx).draft(cx);
                    self.save_tabs_later();
                }
                return;
            }
            ChatEvent::Configured => {
                if let Some(chat) = &tab.chat {
                    tab.choices = chat.read(cx).choices().clone();
                    self.save_tabs_later();
                }
            }
            ChatEvent::Title(title) => tab.terminal_title = Some(title.clone()),
            ChatEvent::Submitted { hold } => {
                // A message that waited goes out while the next is being written.
                tab.draft = tab
                    .chat
                    .as_ref()
                    .map(|chat| chat.read(cx).draft(cx))
                    .unwrap_or_default();
                self.save_tabs_later();
                self.run_was_continued(index);
                self.snapshot_before(index, hold.take(), cx);
            }
            ChatEvent::Busy => {
                let now = Instant::now();
                tab.busy_since = Some(now);
                tab.last_output = Some(now);
            }
            ChatEvent::Activity => {
                tab.last_output = Some(Instant::now());
                if is_visible && self.side_page == SidePage::Tasks {
                    cx.notify();
                }
            }
            ChatEvent::NeedsPermission => {
                tab.attention_reason = AttentionReason::Bell;
                tab.attention_at = now_secs();
                if !is_visible {
                    tab.attention = true;
                    let title = t!(
                        cx,
                        "notify-attention-title",
                        agent = tab.agent.product_name()
                    );
                    self.notify(index, title, cx);
                }
            }
            ChatEvent::TurnEnded => {
                // The fork has a message now, so its agent has saved it.
                if tab.pending_fork.take().is_some() {
                    self.save_tabs_later();
                }
                let tab = &mut self.tabs[index];
                let worked = tab
                    .busy_since
                    .take()
                    .is_some_and(|since| since.elapsed() >= NOTIFY_AFTER);
                if worked && !is_visible {
                    tab.attention = true;
                    tab.attention_reason = AttentionReason::Finished;
                    tab.attention_at = now_secs();
                    let title = t!(cx, "notify-done-title", agent = tab.agent.product_name());
                    self.notify(index, title, cx);
                }
                self.run_turn_ended(index, cx);
                self.learn_offers(index, cx);
                let agent = self.tabs[index].agent;
                self.refresh_limits_of(agent, crate::limits_view::RECENT, cx);
                self.refresh_sessions(cx);
                self.timeline.loaded_at = None;
                self.refresh_timeline(cx);
            }
            ChatEvent::Waits => {
                tab.wait = tab.chat.as_ref().and_then(|chat| chat.read(cx).waits());
                self.save_tabs_later();
            }
            ChatEvent::WentOn => {
                let title = t!(cx, "notify-went-on-title", agent = tab.agent.product_name());
                self.notify(index, title, cx);
            }
            ChatEvent::Exited => {
                tab.busy_since = None;
                tab.exited = true;
            }
            ChatEvent::StartedOver => {
                tab.session_id = None;
                tab.terminal_title = None;
                tab.fallback_title = String::new();
                tab.pending_fork = None;
                tab.started_at = now_secs();
                if let Some(key) = tab.run.take() {
                    self.end_open_run(&key, cx);
                }
                self.timeline.loaded_at = None;
                self.refresh_timeline(cx);
                self.rescan_sessions(cx);
                self.save_tabs_later();
            }
            ChatEvent::Rewound => {
                self.timeline.loaded_at = None;
                self.refresh_timeline(cx);
            }
            ChatEvent::ShowTasks => {
                if self.active != Some(index) {
                    self.activate(index, window, cx);
                }
                self.open_side_page(SidePage::Tasks, window, cx);
            }
            ChatEvent::SideCopy(id) => {
                // It is in the agent's list, where the user did not put it.
                let (agent, of) = (tab.agent, tab.session_id.clone());
                let mark = |mark: &mut crate::session_marks::SessionMark| {
                    mark.hidden = true;
                    mark.side_of = of;
                };
                self.change_mark(agent, id, mark, cx);
            }
            ChatEvent::Fork(_)
            | ChatEvent::FilesDropped
            | ChatEvent::NeedsCli { .. }
            | ChatEvent::ShowCli => {}
        }
        cx.notify();
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.updating && self.window_active && settings::get(cx).check_updates {
            self.check_updates(false, window, cx);
        }
        let mut changed = false;
        let now = Instant::now();
        for index in 0..self.tabs.len() {
            let visible = self.is_shown(index) && self.window_active;
            let tab = &mut self.tabs[index];
            // A chat reports when its turn ends.
            if tab.chat.is_some() {
                continue;
            }
            if let Some(id) = tab.agy.as_ref().and_then(AgyCli::conversation)
                && tab.session_id.as_ref() != Some(&id)
            {
                tab.session_id = Some(id);
                self.tabs_dirty = true;
                self.timeline.loaded_at = None;
            }
            let (Some(since), Some(last)) = (tab.busy_since, tab.last_output) else {
                continue;
            };
            if now.duration_since(last) < IDLE_AFTER {
                continue;
            }
            tab.busy_since = None;
            changed = true;
            if last.duration_since(since) >= NOTIFY_AFTER && !visible && !tab.exited {
                tab.attention = true;
                tab.attention_reason = AttentionReason::Finished;
                tab.attention_at = now_secs();
                let title = t!(cx, "notify-done-title", agent = tab.agent.product_name());
                self.notify(index, title, cx);
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.at.elapsed() > NOTICE_FOR)
        {
            self.notice = None;
            changed = true;
        }
        if self
            .last_scan
            .is_none_or(|last| last.elapsed() > SCAN_EVERY)
            && self.window_active
        {
            self.refresh_sessions(cx);
        }
        self.run_due_tasks(window, cx);
        // While the user is elsewhere they are read once, at launch.
        let wait = if self.window_active {
            crate::limits_view::EVERY
        } else {
            i64::MAX
        };
        self.refresh_limits(wait, cx);
        if self
            .timeline
            .loaded_at
            .is_none_or(|last| last.elapsed() > TIMELINE_EVERY)
            && settings::get(cx).show_timeline
        {
            self.refresh_timeline(cx);
        }
        if self.tabs_dirty {
            self.tabs_dirty = false;
            let place = settings::SavedWindow::of(window, cx);
            settings::update(cx, |settings| settings.window = Some(place));
            self.save_tabs(cx);
        }
        let waiting = if settings::get(cx).notifications {
            self.waiting_tabs().len()
        } else {
            0
        };
        if waiting != self.badge {
            self.badge = waiting;
            crate::dock::set_badge(waiting);
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn notify(&mut self, index: usize, title: String, cx: &mut Context<Self>) {
        if !settings::get(cx).notifications {
            return;
        }
        let tab = &self.tabs[index];
        let body = self.tab_title(tab, cx);
        cx.show_system_notification(SystemNotification {
            tag: format!("tab-{}", tab.id).into(),
            title: title.into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }

    /// Brings a tab forward when the user clicks its notification.
    pub fn handle_notification(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = tag
            .strip_prefix("tab-")
            .and_then(|id| id.parse::<u64>().ok());
        if let Some(index) = id.and_then(|id| self.tabs.iter().position(|tab| tab.id == id)) {
            window.activate_window();
            self.activate(index, window, cx);
        }
    }

    // ----- Snapshots and timeline -----------------------------------------------------

    /// Records the code before a chat's message reaches the agent, which waits for `hold`.
    fn snapshot_before(&mut self, index: usize, hold: Hold, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        if settings::get(cx).snapshots && (tab.snapshotting || tab.opening_store) {
            tab.pending_snapshot = Some(hold);
        } else {
            self.take_snapshot(index, hold, cx);
        }
    }

    fn take_pending_snapshot(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id)
            && let Some(hold) = self.tabs[index].pending_snapshot.take()
        {
            self.take_snapshot(index, hold, cx);
        }
    }

    /// Records the code of a tab's directory. Drops `hold` when done, or when there is
    /// nothing to do.
    fn take_snapshot(&mut self, index: usize, hold: Hold, cx: &mut Context<Self>) {
        if !settings::get(cx).snapshots {
            return;
        }
        let tab = &mut self.tabs[index];
        let Some(store) = tab.store.clone() else {
            return;
        };
        if tab.snapshotting {
            return;
        }
        tab.snapshotting = true;
        let tab_id = tab.id;
        // Without a message: a deleted conversation must not live on in the checkpoints.
        let task = cx.background_spawn(async move { store.snapshot("") });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            drop(hold);
            let _ = this.update(cx, |this, cx| {
                let mut first_failure = false;
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.snapshotting = false;
                    first_failure = result.is_err() && !tab.snapshot_failed;
                    tab.snapshot_failed = result.is_err();
                }
                if let Err(error) = result {
                    log::warn!("snapshot failed: {error}");
                    if first_failure {
                        let reason = error.to_string();
                        let text = t!(cx, "notice-snapshot-failed", reason = reason);
                        this.show_notice(text, true, cx);
                    }
                }
                this.take_pending_snapshot(tab_id, cx);
                this.timeline.loaded_at = None;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_timeline(&mut self, cx: &mut Context<Self>) {
        match self.side_page {
            SidePage::Overview => {
                self.refresh_extensions(false, cx);
                self.refresh_changes(false, cx);
            }
            SidePage::Extensions => self.refresh_extensions(false, cx),
            SidePage::Changes => self.refresh_changes(false, cx),
            SidePage::Files => self.refresh_files(false, cx),
            _ => {}
        }
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            self.timeline.tab_id = None;
            return;
        };
        if self.timeline.loading {
            return;
        }
        let session = self.session_of(tab).cloned();
        let store = tab.store.clone();
        let tab_id = tab.id;
        let key = session
            .as_ref()
            .map(|session| (session.agent, session.id.clone()));
        if self.timeline.tab_id != Some(tab_id) || self.timeline.session != key {
            self.timeline.prompts.clear();
            self.timeline.checkpoints.clear();
        }
        self.timeline.loading = true;
        self.timeline.loaded_at = Some(Instant::now());
        // ACP sessions are not in agy's search index; the chat knows its own messages.
        let chat_prompts: Option<Vec<Prompt>> =
            tab.chat.as_ref().map(|chat| chat.read(cx).prompts());
        let task = cx.background_spawn(async move {
            let prompts = chat_prompts
                .filter(|prompts| !prompts.is_empty())
                .or_else(|| session.as_ref().map(mansio_agents::prompts))
                .unwrap_or_default();
            let checkpoints = store
                .as_ref()
                .and_then(|store| store.list().ok())
                .unwrap_or_default();
            (prompts, checkpoints)
        });
        cx.spawn(async move |this, cx| {
            let (prompts, checkpoints) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.timeline.loading = false;
                let active = this.active.and_then(|index| this.tabs.get(index));
                if active.is_some_and(|tab| tab.id != tab_id) {
                    // Another tab was chosen meanwhile, and its own request turned away.
                    this.refresh_timeline(cx);
                    return;
                }
                let grew = prompts.len() > this.timeline.prompts.len();
                this.timeline.tab_id = Some(tab_id);
                this.timeline.session = key;
                if this.timeline.prompts != prompts || this.timeline.checkpoints != checkpoints {
                    this.timeline.prompts = prompts;
                    this.timeline.checkpoints = checkpoints;
                    if grew {
                        this.timeline.scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The checkpoint that holds the code as it was when `prompt` was sent.
    pub(crate) fn checkpoint_for(&self, prompt: &Prompt) -> Option<&Checkpoint> {
        let time = prompt.timestamp?;
        // Checkpoints are newest first and recorded the moment Return was pressed, just
        // before the agent wrote the prompt to its session file.
        self.timeline
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.time <= time + 1)
    }

    pub(crate) fn restore_checkpoint(
        &mut self,
        checkpoint: Checkpoint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        let Some(store) = tab.store.clone() else {
            return;
        };
        let message = t!(cx, "confirm-restore-title");
        let detail = t!(
            cx,
            "confirm-restore-detail",
            directory = store.work_tree().display().to_string()
        );
        let answers = [
            PromptButton::ok(t!(cx, "action-restore")),
            PromptButton::cancel(t!(cx, "action-cancel")),
        ];
        let answer = window.prompt(PromptLevel::Warning, &message, Some(&detail), &answers, cx);
        let safety_message = t!(cx, "checkpoint-before-restore");
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let work_tree = store.work_tree().to_owned();
            let result = cx
                .background_spawn(async move { store.restore(&checkpoint.id, &safety_message) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(safety) => {
                        this.timeline.undo = Some((work_tree, safety));
                        this.show_notice(t!(cx, "notice-restored"), false, cx);
                    }
                    Err(error) => this.show_notice(
                        t!(cx, "notice-restore-failed", error = error.to_string()),
                        true,
                        cx,
                    ),
                }
                this.timeline.loaded_at = None;
            });
        })
        .detach();
    }

    pub(crate) fn undo_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((work_tree, checkpoint)) = self.timeline.undo.take() else {
            return;
        };
        let Some(store) = self
            .tabs
            .iter()
            .filter_map(|tab| tab.store.clone())
            .find(|store| store.work_tree() == work_tree)
        else {
            return;
        };
        let safety_message = t!(cx, "checkpoint-before-restore");
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { store.restore(&checkpoint.id, &safety_message) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.show_notice(t!(cx, "notice-restore-undone"), false, cx),
                    Err(error) => this.show_notice(
                        t!(cx, "notice-restore-failed", error = error.to_string()),
                        true,
                        cx,
                    ),
                }
                this.timeline.loaded_at = None;
            });
        })
        .detach();
    }

    pub(crate) fn rewind_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active else { return };
        let tab = &self.tabs[index];
        if tab.shown_chat().is_some() {
            self.show_notice(t!(cx, "notice-rewind-in-chat"), true, cx);
            return;
        }
        let Some(view) = tab.view.clone().filter(|_| !tab.exited) else {
            self.show_notice(t!(cx, "notice-not-running"), true, cx);
            return;
        };
        match tab.agent.native_rewind() {
            NativeRewind::Keys(keys) => {
                let keys = keys.into_iter().map(std::borrow::Cow::Borrowed).collect();
                view.update(cx, |view, cx| view.send_sequence(keys, cx));
                self.focus_terminal(window, cx);
            }
            NativeRewind::Unsupported => {
                self.show_notice(
                    t!(
                        cx,
                        "notice-rewind-unsupported",
                        agent = tab.agent.product_name()
                    ),
                    true,
                    cx,
                );
            }
        }
    }

    pub(crate) fn fork_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        if let Some(chat) = tab.chat.clone()
            && chat.update(cx, |chat, cx| chat.fork_all(cx))
        {
            return;
        }
        match self.session_of(tab).cloned() {
            Some(session) => self.fork_session(&session, window, cx),
            None => self.show_notice(t!(cx, "notice-no-session"), true, cx),
        }
    }

    // ----- Composer -------------------------------------------------------------------

    /// Adds a project file or folder to the active tab's message: an attached image where the
    /// agent takes them, a mention otherwise.
    pub(crate) fn mention_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active.and_then(|index| self.tabs.get(index)) else {
            return;
        };
        if let Some(chat) = tab.shown_chat().cloned() {
            chat.update(cx, |chat, cx| {
                chat.add_paths(vec![path.to_owned()], window, cx)
            });
            return;
        }
        let shown = path.strip_prefix(&tab.cwd).unwrap_or(path).to_owned();
        if !settings::get(cx).show_composer {
            settings::update(cx, |settings| settings.show_composer = true);
        }
        let mention = crate::chat_view::mention_text(&shown.to_string_lossy());
        self.composer.update(cx, |state, cx| {
            state.insert(format!("{mention} "), window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Adds `text` to the active tab's message box and focuses it, so it can be read,
    /// changed and sent.
    pub(crate) fn put_in_composer(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chat = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| tab.shown_chat().cloned());
        if let Some(chat) = chat {
            chat.update(cx, |chat, cx| chat.insert_draft(&text, window, cx));
        } else {
            if !settings::get(cx).show_composer {
                settings::update(cx, |settings| settings.show_composer = true);
            }
            let current = self.composer.read(cx).value().to_string();
            let value = if current.trim().is_empty() {
                text
            } else {
                format!("{}\n\n{text}", current.trim_end())
            };
            self.composer.update(cx, |state, cx| {
                state.set_value(value, window, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn submit_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        let text = text.trim_end();
        if text.trim().is_empty() {
            return;
        }
        let Some(index) = self.active else {
            self.show_notice(t!(cx, "notice-no-tab"), true, cx);
            return;
        };
        let Some(view) = self.tabs[index]
            .view
            .clone()
            .filter(|_| !self.tabs[index].exited)
        else {
            self.show_notice(t!(cx, "notice-not-running"), true, cx);
            return;
        };
        let text = text.to_owned();
        self.take_snapshot(index, None, cx);
        // The view also reports `Submitted`; the snapshot above already covers it.
        self.tabs[index].composer_sent_at = Some(Instant::now());
        view.update(cx, |view, cx| view.submit_text(&text, cx));
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    pub(crate) fn show_notice(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.notice = Some(Notice {
            text,
            error,
            at: Instant::now(),
        });
        cx.notify();
    }

    // ----- Overlays -------------------------------------------------------------------

    pub(crate) fn open_new_session_dialog(
        &mut self,
        directory: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let settings = settings::get(cx);
        let directory = directory
            .or_else(|| {
                self.active
                    .and_then(|index| self.tabs.get(index))
                    .map(|tab| tab.cwd.clone())
            })
            .or_else(|| settings.recent_directories.first().cloned())
            .unwrap_or_else(home);
        let agent = settings.default_agent();
        self.overlay = Some(Overlay::NewSession {
            agent,
            tool: None,
            directory,
        });
        cx.notify();
    }

    pub(crate) fn choose_directory(&mut self, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!(cx, "new-session-choose").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(Overlay::NewSession { directory, .. }) = &mut this.overlay {
                    *directory = path;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn confirm_new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::NewSession {
            agent,
            tool,
            directory,
        }) = self.overlay.take()
        else {
            return;
        };
        if let Some(tool) = tool {
            let mut command = tool.command.into_iter();
            let Some(program) = command.next() else {
                return;
            };
            self.open_new(
                LaunchRequest {
                    agent: AgentKind::Shell,
                    program: Some((program, command.collect())),
                    cwd: directory,
                },
                window,
                cx,
            );
            return;
        }
        settings::update(cx, |settings| {
            settings.default_agent = agent.id().to_owned()
        });
        self.open_new(
            LaunchRequest {
                agent,
                program: None,
                cwd: directory,
            },
            window,
            cx,
        );
    }

    fn open_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!(cx, "switcher-placeholder")));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let value = state.read(cx).value().to_string();
                    if let Some(Overlay::Switcher {
                        query, selected, ..
                    }) = &mut this.overlay
                    {
                        *query = value;
                        *selected = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.confirm_switcher(window, cx),
                _ => {}
            },
        );
        self._subscriptions.push(subscription);
        input.update(cx, |state, cx| state.focus(window, cx));
        self.overlay = Some(Overlay::Switcher {
            input,
            query: String::new(),
            selected: 0,
        });
        cx.notify();
    }

    pub(crate) fn switcher_items(&self, query: &str, cx: &App) -> Vec<SwitchItem> {
        let query = query.trim().to_lowercase();
        let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
        let mut items: Vec<SwitchItem> = (0..self.tabs.len())
            .filter(|index| {
                let tab = &self.tabs[*index];
                matches(&self.tab_title(tab, cx))
                    || matches(&tab.cwd.to_string_lossy())
                    || matches(tab.agent.product_name())
            })
            .map(SwitchItem::Tab)
            .collect();
        let open: HashSet<(AgentKind, &str)> = self
            .tabs
            .iter()
            .filter_map(|tab| Some((tab.agent, tab.session_id.as_deref()?)))
            .collect();
        items.extend(
            self.sessions
                .iter()
                .enumerate()
                .filter(|(_, session)| !open.contains(&(session.agent, session.id.as_str())))
                .filter(|(_, session)| {
                    matches(&session.title)
                        || matches(session.agent.product_name())
                        || session
                            .cwd
                            .as_ref()
                            .is_some_and(|cwd| matches(&cwd.to_string_lossy()))
                })
                .take(60)
                .map(|(index, _)| SwitchItem::Session(index)),
        );
        items
    }

    pub(crate) fn move_switcher(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = match &self.overlay {
            Some(Overlay::Switcher { query, .. }) => self.switcher_items(query, cx).len(),
            _ => return,
        };
        if let Some(Overlay::Switcher { selected, .. }) = &mut self.overlay
            && count > 0
        {
            *selected = (*selected as isize + delta).rem_euclid(count as isize) as usize;
            cx.notify();
        }
    }

    pub(crate) fn confirm_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Switcher {
            query, selected, ..
        }) = &self.overlay
        else {
            return;
        };
        let item = self.switcher_items(query, cx).get(*selected).copied();
        self.overlay = None;
        match item {
            Some(SwitchItem::Tab(index)) => self.activate(index, window, cx),
            Some(SwitchItem::Session(index)) => {
                if let Some(session) = self.sessions.get(index).cloned() {
                    self.open_session(&session, window, cx);
                }
            }
            None => self.focus_terminal(window, cx),
        }
        cx.notify();
    }

    pub(crate) fn dismiss_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        self.split_next = false;
        if self.active.is_some() {
            self.focus_terminal(window, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_language(
        &mut self,
        tag: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        settings::update(cx, |settings| settings.language = tag.clone());
        crate::l10n::set_language(tag.as_deref(), cx);
        crate::menus::install(cx);
        let search = t!(cx, "session-search-placeholder");
        self.search
            .update(cx, |state, cx| state.set_placeholder(search, window, cx));
        let composer = t!(cx, "composer-placeholder");
        self.composer
            .update(cx, |state, cx| state.set_placeholder(composer, window, cx));
        cx.refresh_windows();
    }

    // ----- Action handlers ------------------------------------------------------------

    pub(crate) fn register_actions(&self, element: Div, cx: &mut Context<Self>) -> Div {
        element
            // A shortcut is dispatched while GPUI has the window borrowed.
            // Use that window directly instead of looking it up a second time.
            .on_action(cx.listener(|this, _: &crate::Quit, window, cx| {
                this.request_quit(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewSession, window, cx| {
                this.open_new_session_dialog(None, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.overlay.is_some() {
                    this.dismiss_overlay(window, cx);
                } else if let Some(index) = this.active {
                    this.close_tab(index, window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &NextTab, window, cx| this.select_relative(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousTab, window, cx| {
                    this.select_relative(-1, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleTimeline, _, cx| {
                settings::update(cx, |settings| {
                    settings.show_timeline = !settings.show_timeline
                });
                this.timeline.loaded_at = None;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenSideChat, window, cx| {
                this.open_side_page(SidePage::SideChat, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenBrowser, window, cx| {
                this.open_side_page(SidePage::Browser, window, cx)
            }))
            .on_action(
                cx.listener(|this, link: &crate::browser::Browse, window, cx| {
                    this.browse(&link.0, window, cx)
                }),
            )
            .on_action(cx.listener(|_, _: &ToggleComposer, _, cx| {
                settings::update(cx, |settings| {
                    settings.show_composer = !settings.show_composer
                });
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| {
                if !settings::get(cx).show_composer {
                    settings::update(cx, |settings| settings.show_composer = true);
                }
                this.composer
                    .update(cx, |state, cx| state.focus(window, cx));
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &NextWaiting, window, cx| this.next_waiting(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenFile, window, cx| this.toggle_file_finder(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &RenameSession, window, cx| this.rename_active(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &DeleteSession, window, cx| this.delete_active(window, cx)),
            )
            .on_action(cx.listener(|this, _: &TogglePin, _, cx| this.toggle_pin(cx)))
            .on_action(cx.listener(|this, _: &QuickSwitch, window, cx| {
                if matches!(this.overlay, Some(Overlay::Switcher { .. })) {
                    this.dismiss_overlay(window, cx);
                } else {
                    this.open_switcher(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &ForkSession, window, cx| this.fork_active(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleCli, window, cx| {
                if let Some(index) = this.active {
                    this.toggle_cli(index, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RewindConversation, window, cx| {
                this.rewind_conversation(window, cx)
            }))
            .on_action(cx.listener(|this, _: &RefreshSessions, _, cx| {
                this.detect_installed(cx);
                this.refresh_sessions(cx);
                this.timeline.loaded_at = None;
            }))
            .on_action(cx.listener(|this, _: &OpenTasks, window, cx| this.open_tasks(window, cx)))
            .on_action(cx.listener(|this, _: &OpenUsage, window, cx| this.open_usage(window, cx)))
            .on_action(
                cx.listener(|_, _: &LargerText, window, cx| crate::theme::step_text(1, window, cx)),
            )
            .on_action(
                cx.listener(|_, _: &SmallerText, window, cx| {
                    crate::theme::step_text(-1, window, cx)
                }),
            )
            .on_action(cx.listener(|_, _: &UsualText, window, cx| {
                crate::theme::set_text_percent(100, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ShowShortcuts, window, cx| {
                    this.toggle_shortcuts(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ToggleSplit, window, cx| this.toggle_split(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ReopenTab, window, cx| this.reopen_tab(window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(
                cx.listener(|this, _: &FindNext, _, cx| this.find(mansio_term::Step::Next, cx)),
            )
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| {
                this.find(mansio_term::Step::Previous, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.overlay = Some(Overlay::Settings(Default::default()));
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SelectTab1, window, cx| this.activate(0, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab2, window, cx| this.activate(1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab3, window, cx| this.activate(2, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab4, window, cx| this.activate(3, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab5, window, cx| this.activate(4, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab6, window, cx| this.activate(5, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab7, window, cx| this.activate(6, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab8, window, cx| this.activate(7, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab9, window, cx| {
                let last = this.tabs.len().saturating_sub(1);
                this.activate(last, window, cx)
            }))
    }

    /// Quits, after confirming when a session is in the middle of a turn. Tabs are saved
    /// first so they reopen at the next launch.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let place = settings::SavedWindow::of(window, cx);
        settings::update(cx, |settings| settings.window = Some(place));
        self.save_tabs(cx);
        if !self.has_working_tabs() {
            cx.quit();
            return;
        }
        let message = t!(cx, "confirm-quit-working");
        let detail = t!(cx, "confirm-quit-detail");
        let answers = [
            PromptButton::ok(t!(cx, "action-quit")),
            PromptButton::cancel(t!(cx, "action-cancel")),
        ];
        let answer = window.prompt(PromptLevel::Warning, &message, Some(&detail), &answers, cx);
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    }

    /// Whether any session is in the middle of a turn.
    pub fn has_working_tabs(&self) -> bool {
        self.tabs.iter().any(Tab::is_in_turn)
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Removes the spinner glyphs agents put at the start of the terminal title.
fn strip_spinner(title: &str) -> String {
    title
        .trim_start_matches(|c: char| {
            !c.is_alphanumeric() && !c.is_ascii_punctuation() || c.is_whitespace()
        })
        .trim()
        .to_owned()
}

/// The first line of a prompt, shortened, for checkpoint messages.
/// Seconds within which a session file that changed counts as still in use.
const IN_USE_WINDOW_SECS: i64 = 60;

/// How long a session keeps its place among the ones in use after its last change.
const IN_USE_ORDER_SECS: i64 = 600;

/// Keeps the sidebar from reshuffling while several sessions work at once: sessions already
/// in use keep their order, and one that has just come into use goes to the top. The rest
/// follow, newest first, as `sessions` lists them.
fn steady_order(
    previous: &[SessionSummary],
    sessions: Vec<SessionSummary>,
    now: i64,
) -> Vec<SessionSummary> {
    let in_use = |session: &SessionSummary| now - session.updated < IN_USE_ORDER_SECS;
    let places: std::collections::HashMap<(AgentKind, &str), usize> = previous
        .iter()
        .enumerate()
        .filter(|(_, session)| in_use(session))
        .map(|(place, session)| ((session.agent, session.id.as_str()), place + 1))
        .collect();
    let (mut current, rest): (Vec<_>, Vec<_>) = sessions.into_iter().partition(in_use);
    // A stable sort: newcomers share place 0 and stay newest first.
    current.sort_by_key(|session| {
        places
            .get(&(session.agent, session.id.as_str()))
            .copied()
            .unwrap_or(0)
    });
    current.extend(rest);
    current
}

/// Whether a session that is not open in Mansio may be open somewhere else (the agent's
/// desktop app or another terminal). Resuming it then would let two processes write to the
/// same session.
fn session_in_use_elsewhere(session: &SessionSummary) -> bool {
    if session.run_state == Some(mansio_agents::RunState::Running) {
        return true;
    }
    let Some(modified) = session
        .path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
    else {
        return false;
    };
    now_secs() - (modified.as_secs() as i64) < IN_USE_WINDOW_SECS
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the UI prelude brings in a `test` macro of its own.
    use super::{
        AgentKind, PathBuf, SessionSummary, session_in_use_elsewhere, steady_order,
        tab_after_launch,
    };

    fn summary(
        path: Option<PathBuf>,
        run_state: Option<mansio_agents::RunState>,
    ) -> SessionSummary {
        SessionSummary {
            agent: AgentKind::Claude,
            id: "id".into(),
            title: "title".into(),
            cwd: None,
            updated: 0,
            path,
            run_state,
            desktop_app: true,
        }
    }

    #[test]
    fn sessions_in_use_keep_their_order() {
        let list = |entries: &[(&str, i64)]| -> Vec<SessionSummary> {
            entries
                .iter()
                .map(|&(id, updated)| SessionSummary {
                    id: id.into(),
                    updated,
                    ..summary(None, None)
                })
                .collect()
        };
        let ids = |sessions: &[SessionSummary]| -> String {
            sessions.iter().map(|session| session.id.as_str()).collect()
        };
        let now = 10_000;
        let first = steady_order(&[], list(&[("a", 9_990), ("b", 9_980), ("c", 100)]), now);
        assert_eq!(ids(&first), "abc");
        // b writes after a: nothing moves.
        let second = steady_order(&first, list(&[("b", 9_999), ("a", 9_990), ("c", 100)]), now);
        assert_eq!(ids(&second), "abc");
        // c comes into use, and d is new: both go to the top.
        let third = steady_order(
            &second,
            list(&[("d", 10_000), ("c", 9_999), ("b", 9_999), ("a", 9_990)]),
            now,
        );
        assert_eq!(ids(&third), "dcab");
        // Later only b is still in use.
        let fourth = steady_order(
            &third,
            list(&[("b", 10_700), ("d", 10_000), ("c", 9_999), ("a", 9_990)]),
            10_700,
        );
        assert_eq!(ids(&fourth), "bdca");
    }

    #[test]
    fn recently_written_sessions_are_in_use() {
        let dir = std::env::temp_dir().join(format!("mansio-in-use-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.jsonl");
        std::fs::write(&file, "{}").unwrap();
        assert!(session_in_use_elsewhere(&summary(Some(file.clone()), None)));

        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(!session_in_use_elsewhere(&summary(Some(file), None)));
        assert!(!session_in_use_elsewhere(&summary(None, None)));
        assert!(session_in_use_elsewhere(&summary(
            None,
            Some(mansio_agents::RunState::Running)
        )));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shows_a_tab_after_launch() {
        assert_eq!(tab_after_launch(Some(1), 3), Some(1));
        assert_eq!(tab_after_launch(None, 3), Some(2));
        assert_eq!(tab_after_launch(Some(3), 3), Some(2));
        assert_eq!(tab_after_launch(None, 0), None);
    }

    #[test]
    fn keeps_two_panes() {
        use super::split_after_activation as after;
        assert_eq!(after(None, Some(1), 2, false), None);
        assert_eq!(after(None, Some(1), 2, true), Some((1, 2)));
        assert_eq!(after(None, Some(1), 1, true), None);
        // Focus moves; the panes stay.
        assert_eq!(after(Some((1, 2)), Some(2), 1, false), Some((1, 2)));
        // Another tab replaces the pane that was active.
        assert_eq!(after(Some((1, 2)), Some(1), 3, false), Some((3, 2)));
        assert_eq!(after(Some((1, 2)), Some(2), 3, false), Some((1, 3)));
    }
}
