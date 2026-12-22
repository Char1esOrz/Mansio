//! Agent definitions and read-only indexing of their local session history.
//!
//! Every agent persists its own sessions in an internal format that can change between
//! versions. Each adapter here reads only what Mansio needs (session identity, working
//! directory, title and the user's prompts) and treats anything it does not recognize as
//! absent. Adapters never read credential stores, and they skip every record that is not a
//! conversation message before parsing it.

mod agy;
mod claude;
pub mod clean;
mod codex;
pub mod delete;
pub mod dirs;
pub mod extensions;
pub mod limits;
mod pi;
pub mod pricing;
pub mod search;
pub mod usage;
mod util;

use std::path::{Path, PathBuf};

pub use claude::without_paste_tags;
pub use util::{home_dir, parse_timestamp};

/// A terminal coding agent Mansio knows how to launch, or a plain shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AgentKind {
    Claude,
    Codex,
    Antigravity,
    Pi,
    Shell,
}

/// What to do when the user asks to rewind a conversation in a running session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeRewind {
    /// Send these byte sequences, in order, with a short pause between them.
    Keys(Vec<&'static [u8]>),
    /// The agent has no interactive rewind that Mansio can open.
    Unsupported,
}

impl AgentKind {
    /// Agents in the order they are offered to the user.
    pub const ALL: [AgentKind; 5] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Pi,
        Self::Shell,
    ];

    /// A stable identifier for settings files.
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Pi => "pi",
            Self::Shell => "shell",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// The product name. Product names are not translated; the shell's name is, by the UI.
    pub fn product_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Pi => "pi",
            Self::Shell => "Shell",
        }
    }

    /// One or two letters for compact badges.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Claude => "C",
            Self::Codex => "X",
            Self::Antigravity => "A",
            Self::Pi => "π",
            Self::Shell => "$",
        }
    }

    /// The executable to run, or `None` for the user's login shell.
    pub fn program(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("claude"),
            Self::Codex => Some("codex"),
            Self::Antigravity => Some("agy"),
            Self::Pi => Some("pi"),
            Self::Shell => None,
        }
    }

    /// The page with the agent's official installation instructions.
    pub fn install_url(self) -> Option<&'static str> {
        match self {
            Self::Claude => Some("https://code.claude.com/docs/en/setup"),
            Self::Codex => Some("https://developers.openai.com/codex/cli"),
            Self::Antigravity => Some("https://antigravity.google/download"),
            Self::Pi => Some("https://github.com/earendil-works/pi"),
            Self::Shell => None,
        }
    }

    /// The executable that serves the Agent Client Protocol (`<program> acp`), for
    /// agents Mansio can show as a chat.
    pub fn acp_program(self) -> Option<&'static str> {
        match self {
            Self::Antigravity => Some("agy"),
            // Served by Mansio itself, which runs `claude` as the desktop app does.
            Self::Claude => Some("claude"),
            // The same way, through `codex app-server`, as its editor extension does.
            Self::Codex => Some("codex"),
            _ => None,
        }
    }

    /// Whether Mansio itself serves the agent to the chat view, one process per chat.
    pub fn served_by_mansio(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }

    pub fn has_sessions(self) -> bool {
        self != Self::Shell
    }

    /// Arguments for a new session. Agents that accept a caller-chosen session ID get one,
    /// so Mansio knows the session's identity from the start.
    pub fn new_session(self) -> (Vec<String>, Option<String>) {
        match self {
            Self::Claude => {
                let id = uuid::Uuid::new_v4().to_string();
                (vec!["--session-id".into(), id.clone()], Some(id))
            }
            _ => (Vec::new(), None),
        }
    }

    /// Arguments that reopen an existing session.
    pub fn resume_args(self, session_id: &str) -> Vec<String> {
        let id = session_id.to_owned();
        match self {
            Self::Claude => vec!["--resume".into(), id],
            Self::Codex => vec!["resume".into(), id],
            Self::Antigravity => vec!["--conversation".into(), id],
            Self::Pi => vec!["--session".into(), id],
            Self::Shell => Vec::new(),
        }
    }

    /// Arguments that copy an existing session into a new one, if the agent can.
    /// The second value is the new session's ID when it is known in advance.
    pub fn fork_args(self, session_id: &str) -> Option<(Vec<String>, Option<String>)> {
        let id = session_id.to_owned();
        match self {
            Self::Claude => {
                let new_id = uuid::Uuid::new_v4().to_string();
                Some((
                    vec![
                        "--resume".into(),
                        id,
                        "--fork-session".into(),
                        "--session-id".into(),
                        new_id.clone(),
                    ],
                    Some(new_id),
                ))
            }
            Self::Codex => Some((vec!["fork".into(), id], None)),
            Self::Pi => Some((vec!["--fork".into(), id], None)),
            Self::Antigravity | Self::Shell => None,
        }
    }

    /// How to open the agent's own rewind interface in a running session.
    pub fn native_rewind(self) -> NativeRewind {
        match self {
            // `/rewind` lists earlier prompts and can restore code from Claude's file history.
            Self::Claude => NativeRewind::Keys(vec![b"/rewind", b"\r"]),
            // Esc twice on an empty composer enters backtrack mode.
            Self::Codex => NativeRewind::Keys(vec![b"\x1b", b"\x1b"]),
            // Esc twice on an empty composer lists earlier prompts, and leaves files alone.
            Self::Antigravity => NativeRewind::Keys(vec![b"\x1b", b"\x1b"]),
            // `/tree` navigates the session tree and can branch from any earlier entry.
            Self::Pi => NativeRewind::Keys(vec![b"/tree", b"\r"]),
            Self::Shell => NativeRewind::Unsupported,
        }
    }
}

/// Whether the agent is currently working on a session, when the agent records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Running,
}

/// One session in an agent's history.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSummary {
    pub agent: AgentKind,
    pub id: String,
    /// The agent's title for the session, or the first prompt.
    pub title: String,
    pub cwd: Option<PathBuf>,
    /// Last modification, in seconds since the Unix epoch.
    pub updated: i64,
    /// The session file, for agents that keep one file per session.
    pub path: Option<PathBuf>,
    pub run_state: Option<RunState>,
    /// The session was started by the agent's desktop app rather than its command line.
    /// The desktop app may still have it open.
    pub desktop_app: bool,
}

/// One prompt the user sent in a session.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub text: String,
    /// When it was sent, in seconds since the Unix epoch, if recorded.
    pub timestamp: Option<i64>,
}

/// Lists the sessions of every supported agent, newest first.
///
/// Errors from individual agents are logged and skipped: one unreadable store must not hide
/// the others.
pub fn scan_all() -> Vec<SessionSummary> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let mut sessions = Vec::new();
    for kind in AgentKind::ALL {
        sessions.extend(scan(kind, &home));
    }
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated));
    sessions
}

/// Lists one agent's sessions under the given home directory.
pub fn scan(kind: AgentKind, home: &Path) -> Vec<SessionSummary> {
    let result = match kind {
        AgentKind::Claude => claude::scan(home),
        AgentKind::Codex => codex::scan(home),
        AgentKind::Antigravity => agy::scan(home).map_err(std::io::Error::other),
        AgentKind::Pi => pi::scan(home),
        AgentKind::Shell => Ok(Vec::new()),
    };
    result.unwrap_or_else(|error| {
        log::warn!("could not read {} sessions: {error}", kind.id());
        Vec::new()
    })
}

/// The prompts in Antigravity's own record of a conversation, oldest first, with the time
/// each was sent. Empty when there is no record, or it cannot be read.
pub fn agy_prompts(id: &str) -> Vec<Prompt> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    agy::recorded_prompts(&home, id).unwrap_or_else(|error| {
        log::debug!("agy conversation {id}: {error}");
        Vec::new()
    })
}

/// Reads the prompts of one session, oldest first.
pub fn prompts(session: &SessionSummary) -> Vec<Prompt> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let result = match session.agent {
        AgentKind::Claude => session
            .path
            .as_deref()
            .map(claude::prompts)
            .unwrap_or(Ok(Vec::new())),
        AgentKind::Codex => session
            .path
            .as_deref()
            .map(codex::prompts)
            .unwrap_or(Ok(Vec::new())),
        AgentKind::Pi => session
            .path
            .as_deref()
            .map(pi::prompts)
            .unwrap_or(Ok(Vec::new())),
        AgentKind::Antigravity => agy::prompts(&home, &session.id).map_err(std::io::Error::other),
        AgentKind::Shell => Ok(Vec::new()),
    };
    result.unwrap_or_else(|error| {
        log::warn!(
            "could not read prompts of {} session {}: {error}",
            session.agent.id(),
            session.id
        );
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for kind in AgentKind::ALL {
            assert_eq!(AgentKind::from_id(kind.id()), Some(kind));
        }
    }

    #[test]
    fn claude_new_session_has_id() {
        let (args, id) = AgentKind::Claude.new_session();
        assert_eq!(args[0], "--session-id");
        assert_eq!(Some(&args[1]), id.as_ref());
    }

    #[test]
    fn fork_support() {
        assert!(AgentKind::Claude.fork_args("x").is_some());
        assert!(AgentKind::Codex.fork_args("x").is_some());
        assert!(AgentKind::Pi.fork_args("x").is_some());
        assert!(AgentKind::Antigravity.fork_args("x").is_none());
    }
}
