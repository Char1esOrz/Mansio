//! Where the agents keep their sessions, settings and skills. Each has a usual folder in
//! the home directory, and all but Antigravity a variable that moves it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

use crate::AgentKind;
use crate::util::home_dir;

/// Moves pi's sessions out of its data folder.
pub const PI_SESSIONS_VAR: &str = "PI_CODING_AGENT_SESSION_DIR";

#[derive(Default)]
struct Chosen {
    data: HashMap<AgentKind, PathBuf>,
    pi_sessions: Option<PathBuf>,
}

static CHOSEN: LazyLock<RwLock<Chosen>> = LazyLock::new(Default::default);

/// The variable that moves an agent's data folder.
pub fn data_dir_var(agent: AgentKind) -> Option<&'static str> {
    match agent {
        AgentKind::Claude => Some("CLAUDE_CONFIG_DIR"),
        AgentKind::Codex => Some("CODEX_HOME"),
        AgentKind::Pi => Some("PI_CODING_AGENT_DIR"),
        AgentKind::Antigravity | AgentKind::Shell => None,
    }
}

/// The folder an agent uses unless told otherwise.
pub fn usual_data_dir(agent: AgentKind, home: &Path) -> PathBuf {
    home.join(match agent {
        AgentKind::Claude => ".claude",
        AgentKind::Codex => ".codex",
        AgentKind::Pi => ".pi/agent",
        AgentKind::Antigravity => ".gemini",
        AgentKind::Shell => "",
    })
}

/// Sets the folders that differ from the usual ones. An app started from the Finder does
/// not have the variables set in the user's shell files, so it has to be told.
pub fn choose_data_dirs(data: HashMap<AgentKind, PathBuf>, pi_sessions: Option<PathBuf>) {
    *CHOSEN.write().unwrap() = Chosen { data, pi_sessions };
}

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Whether `home` is the user's: the choices and variables are about that one only.
fn is_own(home: &Path) -> bool {
    home_dir().as_deref() == Some(home)
}

/// The folder in use for an agent's data.
pub fn data_dir(agent: AgentKind, home: &Path) -> PathBuf {
    let chosen = || CHOSEN.read().unwrap().data.get(&agent).cloned();
    is_own(home)
        .then(|| chosen().or_else(|| variable(data_dir_var(agent)?)))
        .flatten()
        .unwrap_or_else(|| usual_data_dir(agent, home))
}

/// The folder with pi's sessions.
pub fn pi_sessions(home: &Path) -> PathBuf {
    let chosen = || CHOSEN.read().unwrap().pi_sessions.clone();
    is_own(home)
        .then(|| chosen().or_else(|| variable(PI_SESSIONS_VAR)))
        .flatten()
        .unwrap_or_else(|| data_dir(AgentKind::Pi, home).join("sessions"))
}

/// The file with Claude Code's state and servers: beside its usual folder, but inside any
/// other.
pub fn claude_state(home: &Path) -> PathBuf {
    let dir = data_dir(AgentKind::Claude, home);
    if dir == usual_data_dir(AgentKind::Claude, home) {
        home.join(".claude.json")
    } else {
        dir.join(".claude.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_home_has_the_usual_folders() {
        let home = Path::new("/nobody");
        assert_eq!(
            data_dir(AgentKind::Codex, home),
            Path::new("/nobody/.codex")
        );
        assert_eq!(pi_sessions(home), Path::new("/nobody/.pi/agent/sessions"));
        assert_eq!(claude_state(home), Path::new("/nobody/.claude.json"));
    }
}
