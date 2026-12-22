//! The `agy` a tab runs. There is one, in a terminal, and the chat view shows the same one;
//! see [`mansio_agy`].

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui_kit::App;
use mansio_acp::{AvailableCommand, Hub};
use mansio_agents::AgentKind;
use mansio_agy::Models;

/// Commands of agy's that make sense in a chat, in its own words. Those that open a page
/// in its interface are left out.
const COMMANDS: [(&str, &str); 10] = [
    (
        "compact",
        "Compact the conversation now (summarize history to free up the context window).",
    ),
    (
        "goal",
        "Run until the specified goal is completely finished.",
    ),
    ("plan", "Plan carefully before executing a task."),
    (
        "schedule",
        "Run an instruction on a recurring schedule or as a one-time timer.",
    ),
    ("browser", "Invoke a browser agent for web tasks."),
    ("grill-me", "Interview me to align on a plan."),
    (
        "teamwork",
        "Invoke a team of agents to autonomously tackle large projects.",
    ),
    (
        "learn",
        "Reflect on recent successes or corrections to capture reusable skills.",
    ),
    (
        "boost",
        "Invoke the Boost multi-agent orchestrator for complex tasks.",
    ),
    (
        "swarm",
        "(Preview & Quota Heavy) Run a swarm: several agents working in parallel.",
    ),
];

/// How long `agy models` may take. It asks a server.
const MODELS_IN: Duration = Duration::from_secs(30);

static MODELS: LazyLock<Arc<Models>> = LazyLock::new(|| {
    let models = Models::default();
    models.load(&models_file());
    Arc::new(models)
});

fn dir() -> PathBuf {
    crate::settings::data_dir().join("agy")
}

fn models_file() -> PathBuf {
    dir().join("models.json")
}

fn data() -> PathBuf {
    let home = mansio_agents::home_dir().unwrap_or_default();
    mansio_agents::dirs::data_dir(AgentKind::Antigravity, &home)
}

/// Asks agy for its models, once for each start of Mansio. Until then those of the last time
/// are offered. Also removes what a Mansio that did not end by itself has left.
fn prepare(cx: &App) {
    static PREPARED: AtomicBool = AtomicBool::new(false);
    if PREPARED.swap(true, Ordering::Relaxed) {
        return;
    }
    for file in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        if file.path() != models_file() {
            let _ = std::fs::remove_file(file.path());
        }
    }
    let program = crate::locate::program(AgentKind::Antigravity, cx).unwrap_or("agy".to_owned());
    std::thread::spawn(move || {
        let script = format!("'{}' models", program.replace('\'', r"'\''"));
        let Some(answer) = crate::shell::ask(&script, false, None, MODELS_IN) else {
            return;
        };
        let saved = std::fs::create_dir_all(dir())
            .and_then(|()| MODELS.update(&answer.stdout, &models_file()));
        if let Err(error) = saved {
            log::warn!("agy models: {error}");
        }
    });
}

/// Where one agy reports its state.
pub struct AgyCli {
    state_file: PathBuf,
    resumes: bool,
}

impl AgyCli {
    /// Also returns the arguments with which agy has to be started. `resume` is a
    /// conversation, and `choices` what the user chose for it in the chat.
    pub fn new(
        resume: Option<&str>,
        choices: &std::collections::BTreeMap<String, String>,
        cx: &App,
    ) -> std::io::Result<(Self, Vec<String>)> {
        prepare(cx);
        let state_file = mansio_agy::new_file(&dir())?;
        let mut args = mansio_agy::reporting_args(&std::env::current_exe()?, &state_file);
        // agy records a conversation with its first message.
        let resume = resume.filter(|id| mansio_agy::is_recorded(&data(), id));
        if let Some(id) = resume {
            args.extend(AgentKind::Antigravity.resume_args(id));
        }
        let choice = |setting: &str| choices.get(setting).map(String::as_str);
        if let Some(model) =
            choice("model").and_then(|model| MODELS.with_level(model, choice("thought_level")))
        {
            args.extend(["--model".to_owned(), model.id]);
        }
        // Otherwise the user's own settings of agy decide.
        if let Some(mode) =
            choice("mode").filter(|mode| ["accept-edits", "auto", "plan"].contains(mode))
        {
            args.extend(["--mode".to_owned(), mode.to_owned()]);
        }
        let agy = Self {
            state_file,
            resumes: resume.is_some(),
        };
        Ok((agy, args))
    }

    /// The conversation agy has open.
    pub fn conversation(&self) -> Option<String> {
        mansio_agy::conversation(&self.state_file)
    }

    pub fn attach(&self, terminal: mansio_term::Handle) -> Attached {
        Attached {
            terminal,
            state_file: self.state_file.clone(),
            resumes: self.resumes,
        }
    }
}

impl Drop for AgyCli {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.state_file);
    }
}

/// A running agy, for a chat to show.
pub struct Attached {
    terminal: mansio_term::Handle,
    state_file: PathBuf,
    resumes: bool,
}

impl Attached {
    pub fn connect(self) -> std::io::Result<Arc<Hub>> {
        let (chat, agy) = UnixStream::pair()?;
        let setup = mansio_agy::Setup {
            cli: Arc::new(self.terminal),
            state_file: self.state_file,
            resumes: self.resumes,
            data: data(),
            pictures: std::env::temp_dir().join("mansio-agy"),
            models: MODELS.clone(),
        };
        mansio_agy::serve(setup, agy)?;
        Hub::connect(chat)
    }
}

/// The commands offered in a chat, with the user's `skills`.
pub fn commands(skills: impl IntoIterator<Item = (String, String)>) -> Vec<AvailableCommand> {
    let own = COMMANDS.map(|(name, about)| (name.to_owned(), about.to_owned()));
    own.into_iter()
        .chain(skills)
        .map(|(name, description)| AvailableCommand { name, description })
        .collect()
}
