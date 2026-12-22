//! Where the agents' programs and data are on this Mac: what the user chose, else what
//! their shell finds, else the places the installers use.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::App;
use mansio_agents::{AgentKind, dirs};
use serde::{Deserialize, Serialize};

use crate::settings::{self, Settings};

const TIMEOUT: Duration = Duration::from_secs(10);
const MARKER: &str = "@@mansio";
/// Tells Mansio's own servers which `claude` and `codex` to run.
const CLAUDE_VAR: &str = "MANSIO_CLAUDE";
const CODEX_VAR: &str = "MANSIO_CODEX";

/// Folders in the home directory where installers put programs, in case the shell's files
/// do not name them.
const HOME_BINS: &[&str] = &[
    ".local/bin",
    ".claude/local",
    ".npm-global/bin",
    ".bun/bin",
    ".volta/bin",
    ".cargo/bin",
    "Library/pnpm",
    "bin",
];
const SYSTEM_BINS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin"];

/// What was found the last time, kept so that tabs reopened at launch need not wait.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Located {
    /// The PATH of the user's terminal.
    path: String,
    /// By name.
    programs: BTreeMap<String, PathBuf>,
    /// Data folders the user's shell files move, by agent.
    data_dirs: BTreeMap<String, PathBuf>,
    pi_sessions: Option<PathBuf>,
}

impl Located {
    pub fn names(&self) -> Vec<String> {
        self.programs.keys().cloned().collect()
    }
}

/// Whether the file at `path` can be run.
pub fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Asks the shell for the variables that matter, and looks for `names` along its PATH.
pub fn look(names: &[&str]) -> Located {
    let variables: Vec<&str> = ["PATH", dirs::PI_SESSIONS_VAR]
        .into_iter()
        .chain(AgentKind::ALL.into_iter().filter_map(dirs::data_dir_var))
        .collect();
    let mut script = format!("echo '{MARKER}'");
    for variable in &variables {
        script.push_str(&format!("; echo \"{variable}=${variable}\""));
    }
    // Without `.zshrc` and the like, if they keep the shell from answering.
    let answer = crate::shell::ask(&script, true, None, TIMEOUT)
        .or_else(|| crate::shell::ask(&script, false, None, TIMEOUT));
    let said = answer.map(|answer| answer.stdout).unwrap_or_default();
    let mut values = parse(&said, &variables);
    let path = values
        .remove("PATH")
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    let home = mansio_agents::home_dir().unwrap_or_default();
    let folders: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(HOME_BINS.iter().map(|dir| home.join(dir)))
        .chain(SYSTEM_BINS.iter().map(PathBuf::from))
        .collect();
    Located {
        programs: names
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), find(name, &folders)?)))
            .collect(),
        data_dirs: AgentKind::ALL
            .into_iter()
            .filter_map(|agent| {
                let dir = values.remove(dirs::data_dir_var(agent)?)?;
                Some((agent.id().to_owned(), PathBuf::from(dir)))
            })
            .collect(),
        pi_sessions: values.remove(dirs::PI_SESSIONS_VAR).map(PathBuf::from),
        path,
    }
}

/// The variables with a value, from the lines after the marker.
fn parse(said: &str, variables: &[&str]) -> HashMap<String, String> {
    let (_, lines) = said.split_once(MARKER).unwrap_or_default();
    lines
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, value)| variables.contains(name) && !value.trim().is_empty())
        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        .collect()
}

fn find(name: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    folders
        .iter()
        .map(|folder| folder.join(name))
        .find(|path| is_program(path))
}

impl Settings {
    /// The user's own choice of an agent's program, if it is still there.
    pub fn chosen_program(&self, agent: AgentKind) -> Option<&Path> {
        self.programs
            .get(agent.id())
            .map(PathBuf::as_path)
            .filter(|path| is_program(path))
    }

    /// Where an agent's program is.
    pub fn program_path(&self, agent: AgentKind) -> Option<&Path> {
        self.chosen_program(agent).or_else(|| {
            self.located
                .programs
                .get(agent.program()?)
                .map(PathBuf::as_path)
                .filter(|path| is_program(path))
        })
    }

    /// Has the session lists read the folders in use.
    pub fn apply_data_dirs(&self) {
        let dirs = AgentKind::ALL
            .into_iter()
            .filter_map(|agent| {
                let dir = self.data_dirs.get(agent.id());
                let dir = dir.or_else(|| self.located.data_dirs.get(agent.id()))?;
                Some((agent, dir.clone()))
            })
            .collect();
        dirs::choose_data_dirs(dirs, self.located.pi_sessions.clone());
    }
}

/// What to run for an agent: its path, or its name if it was not found.
pub fn program(agent: AgentKind, cx: &App) -> Option<String> {
    let name = agent.program()?;
    Some(
        settings::get(cx)
            .program_path(agent)
            .map_or(name.to_owned(), |path| path.to_string_lossy().into_owned()),
    )
}

/// The program as a word of a shell command.
pub fn shell_word(agent: AgentKind, cx: &App) -> Option<String> {
    let program = program(agent, cx)?;
    Some(if agent.program() == Some(program.as_str()) {
        program
    } else {
        quoted(&program)
    })
}

/// `text` as one word of a shell command.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The folder of an agent's data, as its variable, when it is not the usual one.
pub fn data_env(agent: AgentKind) -> Option<(String, String)> {
    let home = mansio_agents::home_dir()?;
    let dir = dirs::data_dir(agent, &home);
    (dir != dirs::usual_data_dir(agent, &home)).then_some(())?;
    Some((
        dirs::data_dir_var(agent)?.to_owned(),
        dir.to_string_lossy().into_owned(),
    ))
}

/// What a chat's server needs besides [`settings::agent_env`]: it does not read the files
/// an interactive shell reads, `.zshrc` among them.
pub fn server_env(agent: AgentKind, cx: &App) -> Vec<(String, String)> {
    let settings = settings::get(cx);
    let mut env = Vec::new();
    let program = settings.program_path(agent);
    if let Some(program) = program {
        let variable = match agent {
            AgentKind::Claude => Some(CLAUDE_VAR),
            AgentKind::Codex => Some(CODEX_VAR),
            _ => None,
        };
        let program = program.to_string_lossy().into_owned();
        env.extend(variable.map(|variable| (variable.to_owned(), program)));
    }
    let path = &settings.located.path;
    // A script's interpreter is often beside it, such as `node` beside `codex`.
    let beside = program
        .and_then(Path::parent)
        .map(|dir| dir.to_string_lossy().into_owned())
        .filter(|dir| !path.split(':').any(|each| each == dir));
    if !path.is_empty() {
        let path = beside
            .into_iter()
            .chain([path.clone()])
            .collect::<Vec<_>>()
            .join(":");
        env.push(("PATH".to_owned(), path));
    }
    env
}

/// The command that updates a program Homebrew installed, which its own `update` leaves to
/// Homebrew.
pub fn homebrew_update(program: &Path) -> Option<String> {
    let real = program.canonicalize().ok()?;
    let mut parts = real.components().map(|part| part.as_os_str());
    while let Some(part) = parts.next() {
        let kind = match part.to_str() {
            Some("Caskroom") => "--cask",
            Some("Cellar") => "--formula",
            _ => continue,
        };
        let name = parts.next()?.to_str()?;
        return Some(format!("brew upgrade {kind} {}", quoted(name)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{find, homebrew_update, is_program, parse, quoted};
    use std::path::{Path, PathBuf};

    fn program(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mansio-locate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn reads_only_what_was_asked_for() {
        let said = "Welcome!\nPATH=/wrong\n@@mansio\nPATH=/a:/b\nCODEX_HOME=\nSECRET=x\n";
        let values = parse(said, &["PATH", "CODEX_HOME"]);
        assert_eq!(values.len(), 1);
        assert_eq!(values["PATH"], "/a:/b");
        assert!(parse("no marker\nPATH=/a", &["PATH"]).is_empty());
    }

    #[test]
    fn takes_the_first_that_can_run() {
        let dir = folder("find");
        std::fs::create_dir_all(dir.join("one/claude")).unwrap();
        std::fs::create_dir_all(dir.join("two")).unwrap();
        std::fs::write(dir.join("two/claude"), "notes").unwrap();
        program(&dir.join("three/claude"));
        let folders = ["one", "two", "three"].map(|name| dir.join(name));
        assert_eq!(find("claude", &folders), Some(dir.join("three/claude")));
        assert_eq!(find("codex", &folders), None);
        assert!(!is_program(&dir.join("two/claude")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn knows_what_homebrew_installed() {
        let dir = folder("brew");
        let real = dir.join("Caskroom/claude-code/2.1.0/claude");
        program(&real);
        let link = dir.join("claude");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(
            homebrew_update(&link).as_deref(),
            Some("brew upgrade --cask 'claude-code'")
        );
        let formula = dir.join("Cellar/codex/0.174.0/bin/codex");
        program(&formula);
        assert_eq!(
            homebrew_update(&formula).as_deref(),
            Some("brew upgrade --formula 'codex'")
        );
        let own = dir.join("bin/agy");
        program(&own);
        assert_eq!(homebrew_update(&own), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn quotes_for_the_shell() {
        assert_eq!(quoted("/a b/it's"), r"'/a b/it'\''s'");
    }
}
