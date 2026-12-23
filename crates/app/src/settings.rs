//! User settings, stored as JSON in `~/Library/Application Support/Mansio/settings.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gpui_kit::{App, Bounds, DisplayId, Global, Pixels, Window, WindowBounds, point, px, size};
use mansio_agents::AgentKind;
use serde::{Deserialize, Serialize};

use crate::permissions::Folder;

const MAX_RECENT_DIRECTORIES: usize = 12;

/// Light or dark chrome and terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    #[default]
    Dark,
    Light,
}

/// How the terminal cursor is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    /// Whatever the program asks for.
    #[default]
    Program,
    Block,
    Bar,
    Underline,
}

pub const MIN_FONT_SIZE: f32 = 9.0;
pub const MAX_FONT_SIZE: f32 = 28.0;
/// The sizes of the interface's text, in percent.
pub const TEXT_PERCENTS: std::ops::RangeInclusive<u16> = 80..=150;
pub const TEXT_PERCENT_STEP: u16 = 10;

/// A tab to reopen at the next launch.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SavedTab {
    pub agent: String,
    pub session_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub title: String,
    /// The user switched this tab to its terminal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// The user switched this tab to the chat, though agents open in terminals.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat: bool,
    /// The tab is a fork that has not been saved by its agent yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_of: Option<SavedFork>,
    /// What the user chose in the chat's pickers, such as the model, by setting.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub choices: BTreeMap<String, String>,
    /// The message being written in the chat.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// The chat waits for a usage limit to be reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<SavedWait>,
    /// The run of a scheduled task the tab was opened for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<crate::scheduled::RunKey>,
}

/// A setting an agent offers, such as the model, and the value and name of each choice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub setting: String,
    pub choices: Vec<(String, String)>,
}

/// A conversation that a used up limit has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWait {
    /// When the limit is reset, in seconds since the epoch, if that is known.
    #[serde(default)]
    pub resets_at: Option<i64>,
    /// Have the agent go on by itself then.
    #[serde(default)]
    pub continues: bool,
}

/// Where a fork comes from, kept until its first message: Claude Code saves a forked
/// session only then, so until that a restored tab forks again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedFork {
    pub session_id: String,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// The window's place on its display, in points from the top left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub display: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub fullscreen: bool,
}

impl SavedWindow {
    pub fn of(window: &Window, cx: &App) -> Self {
        let bounds = window.window_bounds();
        let fullscreen = matches!(bounds, WindowBounds::Fullscreen(_));
        let bounds = bounds.get_bounds();
        Self {
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|id| id.to_string()),
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
            fullscreen,
        }
    }

    /// The same place, moved and shrunk as needed to be within a display of this size.
    fn within(&self, width: f32, height: f32) -> Option<Bounds<Pixels>> {
        let numbers = [self.x, self.y, self.width, self.height];
        if numbers.iter().any(|number| !number.is_finite()) || self.width < 1. || self.height < 1. {
            return None;
        }
        let (w, h) = (self.width.min(width), self.height.min(height));
        Some(Bounds::new(
            point(
                px(self.x.clamp(0., width - w)),
                px(self.y.clamp(0., height - h)),
            ),
            size(px(w), px(h)),
        ))
    }
}

/// Where the window opens: where it was, if that display is still there, else in the middle.
pub fn window_bounds(cx: &App) -> (Option<DisplayId>, WindowBounds) {
    let saved = get(cx).window.clone();
    let place = saved.and_then(|saved| {
        let display = cx
            .displays()
            .into_iter()
            .find(|display| display.uuid().ok().map(|id| id.to_string()) == saved.display)?;
        let area = display.bounds().size;
        let bounds = saved.within(area.width.as_f32(), area.height.as_f32())?;
        let bounds = if saved.fullscreen {
            WindowBounds::Fullscreen(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        Some((Some(display.id()), bounds))
    });
    place.unwrap_or_else(|| {
        let bounds = Bounds::centered(None, size(px(1320.), px(820.)), cx);
        (None, WindowBounds::Windowed(bounds))
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A BCP 47 tag, or `None` to follow the system.
    pub language: Option<String>,
    pub default_agent: String,
    pub recent_directories: Vec<PathBuf>,
    /// Every folder in which the user has started a session. Cleaning up leaves them alone.
    pub chosen_folders: BTreeSet<PathBuf>,
    pub show_sidebar: bool,
    pub show_timeline: bool,
    /// Width of the session list, in points.
    pub sidebar_width: f32,
    /// Programs and data folders the user chose, by agent.
    pub programs: BTreeMap<String, PathBuf>,
    pub data_dirs: BTreeMap<String, PathBuf>,
    /// What was found of them otherwise.
    pub located: crate::locate::Located,
    /// Width of the side panel, in points.
    pub side_panel_width: f32,
    /// The context size at which Claude Code compacts (`400K`, …), passed as
    /// `CLAUDE_CODE_AUTO_COMPACT_WINDOW`. `None` keeps the model's own.
    pub claude_auto_compact: Option<String>,
    /// agy's auto-compaction threshold, passed as `AGY_CLI_AUTO_COMPACT_OVERRIDE`
    /// (`400K`, `0.5M`, `80%`, …). `None` keeps agy's server default.
    pub agy_auto_compact: Option<String>,
    /// What new Claude Code chats run: an alias of `claude`'s, such as `opus`.
    pub claude_model: String,
    pub claude_effort: String,
    pub show_composer: bool,
    pub show_quick_actions: bool,
    /// Show agents that support it as a chat instead of their terminal interface.
    pub chat_view: bool,
    /// Sidebar groups (directories) the user collapsed.
    pub collapsed_groups: Vec<String>,
    /// The projects (directories) of the sidebar in the order they are listed.
    pub project_order: Vec<String>,
    /// Those the user removed although they have sessions, and when.
    pub removed_projects: BTreeMap<String, i64>,
    /// Names, pins and hidden sessions, by agent and session ID.
    pub session_marks: BTreeMap<String, crate::session_marks::SessionMark>,
    pub appearance: Appearance,
    /// Terminal color schemes (ids from `mansio_term::THEMES`) for dark and light mode.
    pub terminal_theme_dark: String,
    pub terminal_theme_light: String,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    /// The font of the interface and the chats. `None` is the system's.
    pub interface_font: Option<String>,
    /// The size of their text, in percent.
    pub text_percent: u16,
    /// The font of the terminal and of code.
    pub font_family: String,
    /// The terminal's text size.
    pub font_size: f32,
    /// Lines of history kept above the visible screen, per tab.
    pub scrollback: usize,
    /// Record shadow Git checkpoints when a prompt is sent.
    pub snapshots: bool,
    /// Notify when a background session finishes or rings the bell.
    pub notifications: bool,
    pub check_updates: bool,
    pub last_update_check: u64,
    /// Have an agent go on by itself once the usage limit that stopped it is reset.
    pub continue_after_limit: bool,
    /// The page about macOS's permissions was shown once.
    pub permissions_shown: bool,
    /// macOS was made to ask the user about the local network.
    pub network_asked: bool,
    /// The folders it was made to ask about.
    pub folders_asked: BTreeSet<Folder>,
    /// Keep the Mac from falling asleep by itself while there are scheduled tasks.
    pub keep_awake_for_tasks: bool,
    /// What the agents last offered in the chat's pickers, but for the mode, for choosing
    /// it where no agent runs.
    pub offered: BTreeMap<String, Vec<Offer>>,
    /// Limits the user put into the sidebar or took out of it, by agent and group.
    pub limits_shown: BTreeMap<String, bool>,
    /// Show what is left of them instead of what is used.
    pub limits_left: bool,
    pub reopen_tabs: bool,
    pub open_tabs: Vec<SavedTab>,
    pub active_tab: Option<usize>,
    /// The tabs shown side by side, left then right.
    pub split_tabs: Option<(usize, usize)>,
    /// Where the window was.
    pub window: Option<SavedWindow>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: None,
            default_agent: AgentKind::Claude.id().to_owned(),
            recent_directories: Vec::new(),
            chosen_folders: BTreeSet::new(),
            show_sidebar: true,
            show_timeline: true,
            sidebar_width: 268.,
            programs: BTreeMap::new(),
            data_dirs: BTreeMap::new(),
            located: Default::default(),
            side_panel_width: 320.,
            claude_auto_compact: None,
            agy_auto_compact: None,
            claude_model: mansio_claude::DEFAULT_MODEL.to_owned(),
            claude_effort: mansio_claude::DEFAULT_EFFORT.to_owned(),
            show_composer: true,
            show_quick_actions: true,
            chat_view: true,
            collapsed_groups: Vec::new(),
            project_order: Vec::new(),
            removed_projects: BTreeMap::new(),
            session_marks: BTreeMap::new(),
            appearance: Appearance::default(),
            terminal_theme_dark: "one-dark".to_owned(),
            terminal_theme_light: "one-light".to_owned(),
            cursor_shape: CursorShape::default(),
            cursor_blink: false,
            interface_font: None,
            text_percent: 100,
            font_family: "Menlo".to_owned(),
            font_size: 13.0,
            scrollback: mansio_term::DEFAULT_SCROLLBACK_LINES,
            snapshots: true,
            notifications: true,
            check_updates: true,
            last_update_check: 0,
            continue_after_limit: true,
            permissions_shown: false,
            network_asked: false,
            folders_asked: BTreeSet::new(),
            keep_awake_for_tasks: false,
            offered: BTreeMap::new(),
            limits_shown: BTreeMap::new(),
            limits_left: false,
            reopen_tabs: true,
            open_tabs: Vec::new(),
            active_tab: None,
            split_tabs: None,
            window: None,
        }
    }
}

impl Settings {
    pub fn font_size(&self) -> f32 {
        if self.font_size.is_finite() {
            self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
        } else {
            13.0
        }
    }

    pub fn text_percent(&self) -> u16 {
        (self.text_percent).clamp(*TEXT_PERCENTS.start(), *TEXT_PERCENTS.end())
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback.clamp(500, 100_000)
    }

    pub fn default_agent(&self) -> AgentKind {
        AgentKind::from_id(&self.default_agent).unwrap_or(AgentKind::Claude)
    }

    pub fn remember_directory(&mut self, directory: &Path) {
        self.chosen_folders.insert(directory.to_owned());
        self.recent_directories
            .retain(|existing| existing != directory);
        self.recent_directories.insert(0, directory.to_owned());
        self.recent_directories.truncate(MAX_RECENT_DIRECTORIES);
    }
}

pub struct AppSettings(pub Settings);

impl Global for AppSettings {}

/// `~/Library/Application Support/Mansio`, or the directory `MANSIO_DATA_DIR` names.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MANSIO_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    mansio_agents::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/Application Support/Mansio")
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn load() -> Settings {
    match std::fs::read(settings_path()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            // The next change writes the file again: keep what is there now.
            let kept = settings_path().with_extension("json.bad");
            log::warn!("unreadable settings, kept as {}: {error}", kept.display());
            let _ = std::fs::write(kept, &bytes);
            readable_settings(&bytes)
        }),
        Err(_) => Settings::default(),
    }
}

/// The settings that can be read from a file with an error in one of them.
fn readable_settings(bytes: &[u8]) -> Settings {
    let Ok(serde_json::Value::Object(saved)) = serde_json::from_slice(bytes) else {
        return Settings::default();
    };
    let mut good = serde_json::Map::new();
    for (key, value) in saved {
        good.insert(key.clone(), value);
        if serde_json::from_value::<Settings>(good.clone().into()).is_err() {
            good.remove(&key);
        }
    }
    serde_json::from_value(good.into()).unwrap_or_default()
}

pub fn init(cx: &mut App) {
    let settings = load();
    settings.apply_data_dirs();
    cx.set_global(AppSettings(settings));
}

/// The environment variable that sets agy's auto-compaction threshold.
pub const AGY_AUTO_COMPACT_VAR: &str = "AGY_CLI_AUTO_COMPACT_OVERRIDE";

/// The environment variable that sets the context size Claude Code works with.
const CLAUDE_AUTO_COMPACT_VAR: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";

/// The auto-compaction thresholds offered; `None` leaves it to the agent.
pub const AUTO_COMPACT_CHOICES: [Option<&str>; 5] =
    [None, Some("200K"), Some("400K"), Some("600K"), Some("800K")];

/// Extra environment for launching `agent`, from the user's settings.
pub fn agent_env(agent: mansio_agents::AgentKind, cx: &App) -> Vec<(String, String)> {
    let settings = get(cx);
    let mut env: Vec<(String, String)> = match agent {
        mansio_agents::AgentKind::Antigravity => settings
            .agy_auto_compact
            .iter()
            .map(|value| (AGY_AUTO_COMPACT_VAR.to_owned(), value.clone()))
            .collect(),
        mansio_agents::AgentKind::Claude => settings
            .claude_auto_compact
            .as_deref()
            .and_then(|value| parse_token_limit(value, u64::MAX))
            .map(|tokens| (CLAUDE_AUTO_COMPACT_VAR.to_owned(), tokens.to_string()))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    env.extend(crate::locate::data_env(agent));
    env
}

/// Reads an auto-compaction value as agy does: tokens (`800000`), decimal `K` or `M`
/// shorthand (`800K` is 800,000) or a share of `capacity` (`80%`).
pub fn parse_token_limit(value: &str, capacity: u64) -> Option<u64> {
    let value = value.trim();
    let number = |text: &str| text.trim().parse::<f64>().ok().filter(|n| *n > 0.);
    let tokens = if let Some(percent) = value.strip_suffix('%') {
        number(percent)? / 100. * capacity as f64
    } else if let Some(k) = value.strip_suffix(['K', 'k']) {
        number(k)? * 1_000.
    } else if let Some(m) = value.strip_suffix(['M', 'm']) {
        number(m)? * 1_000_000.
    } else {
        number(value)?
    };
    Some((tokens as u64).min(capacity.max(1)))
}

pub fn get(cx: &App) -> &Settings {
    &cx.global::<AppSettings>().0
}

/// Changes the settings and writes them to disk.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let settings = &mut cx.global_mut::<AppSettings>().0;
    change(settings);
    let path = settings_path();
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| serde_json::to_vec_pretty(settings).map_err(std::io::Error::other))
        .and_then(|bytes| {
            let temporary = path.with_extension("json.tmp");
            std::fs::write(&temporary, bytes)?;
            std::fs::rename(&temporary, &path)
        });
    if let Err(error) = result {
        log::error!("could not save settings: {error}");
    }
}

#[cfg(test)]
mod limit_tests {
    use super::{parse_token_limit, readable_settings};

    #[test]
    fn the_window_opens_on_the_screen() {
        let place = |x, y, width, height| {
            let saved = super::SavedWindow {
                display: None,
                x,
                y,
                width,
                height,
                fullscreen: false,
            };
            saved.within(1000., 800.).map(|bounds| {
                (
                    bounds.origin.x.as_f32(),
                    bounds.origin.y.as_f32(),
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                )
            })
        };
        assert_eq!(place(10., 20., 500., 400.), Some((10., 20., 500., 400.)));
        assert_eq!(place(900., -50., 500., 400.), Some((500., 0., 500., 400.)));
        assert_eq!(place(0., 0., 5000., 4000.), Some((0., 0., 1000., 800.)));
        assert_eq!(place(f32::NAN, 0., 500., 400.), None);
    }

    #[test]
    fn one_bad_setting_does_not_lose_the_others() {
        let text = br#"{"default_agent": "codex", "side_panel_width": "wide", "open_tabs": []}"#;
        let settings = readable_settings(text);
        assert_eq!(settings.default_agent, "codex");
        assert_eq!(readable_settings(b"not json").default_agent, "claude");
    }

    #[test]
    fn reads_limits_like_agy() {
        let window = 1_048_576;
        assert_eq!(parse_token_limit("400K", window), Some(400_000));
        assert_eq!(parse_token_limit("0.5M", window), Some(500_000));
        assert_eq!(parse_token_limit("80%", window), Some(838_860));
        assert_eq!(parse_token_limit("700000", window), Some(700_000));
        assert_eq!(parse_token_limit("2M", window), Some(window));
        assert_eq!(parse_token_limit("abc", window), None);
    }
}
