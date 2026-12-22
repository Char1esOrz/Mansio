//! Versions of the agents' command line tools, and updating them. Each tool updates itself
//! with its own `update` command, run in the user's shell; Mansio downloads nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::{AgentKind, dirs};

use crate::l10n::t;
use crate::locate;
use crate::settings;
use crate::shell;
use crate::theme;
use crate::ui::button;
use crate::workspace::Workspace;

const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// Downloads can be large and the network slow.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Lines kept of what a failed update said.
const ERROR_LINES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Progress {
    #[default]
    Idle,
    Running,
    /// Done, from the version before.
    Updated(String),
    Current,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Tool {
    version: Option<String>,
    checking: bool,
    progress: Progress,
}

pub(crate) type Tools = HashMap<AgentKind, Tool>;

/// What the user can point out when Mansio looks in the wrong place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Program,
    Data,
}

/// The version in what `--version` prints: `codex-cli 0.174.0`, `2.1.354 (Claude Code)`.
fn parse_version(output: &str) -> Option<String> {
    output
        .split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| {
            word.starts_with(|ch: char| ch.is_ascii_digit())
                && word.contains('.')
                && word
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ".-+".contains(ch))
        })
        .map(str::to_owned)
}

/// Asks the tool the user's terminal would run. A marker sets its answer apart from what
/// the shell's own files print.
fn version(program: &str) -> Option<String> {
    let script = format!("echo '@@version'; {program} --version");
    let answer = shell::ask(&script, true, None, VERSION_TIMEOUT)
        .or_else(|| shell::ask(&script, false, None, VERSION_TIMEOUT))?;
    parse_version(answer.stdout.split_once("@@version")?.1)
}

/// Runs `command`, an update, in the user's shell.
fn update(command: &str) -> Result<(), String> {
    let answer =
        shell::ask(command, true, None, UPDATE_TIMEOUT).ok_or_else(|| "timed out".to_owned())?;
    if answer.status.success() {
        return Ok(());
    }
    let said = if answer.stderr.trim().is_empty() {
        &answer.stdout
    } else {
        &answer.stderr
    };
    let lines: Vec<&str> = said
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let last = &lines[lines.len().saturating_sub(ERROR_LINES)..];
    Err(if last.is_empty() {
        answer.status.to_string()
    } else {
        last.join("\n")
    })
}

impl Workspace {
    fn updatable(&self, cx: &App) -> Vec<(AgentKind, String)> {
        AgentKind::ALL
            .into_iter()
            .filter(|agent| self.is_installed(*agent))
            .filter_map(|agent| Some((agent, locate::shell_word(agent, cx)?)))
            .collect()
    }

    /// Lets the user name an agent's program, or the folder of its data.
    fn choose_place(&mut self, agent: AgentKind, place: Place, cx: &mut Context<Self>) {
        let program = place == Place::Program;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: program,
            directories: !program,
            multiple: false,
            prompt: Some(t!(cx, "cli-choose").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if program && !locate::is_program(&path) {
                    let file = crate::ui::display_path(&path);
                    this.show_notice(t!(cx, "cli-not-a-program", file = file), true, cx);
                    return;
                }
                this.set_place(agent, place, Some(path), cx);
            });
        })
        .detach();
    }

    /// Uses `path`, or what is found by itself.
    fn set_place(
        &mut self,
        agent: AgentKind,
        place: Place,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        settings::update(cx, |settings| {
            let chosen = match place {
                Place::Program => &mut settings.programs,
                Place::Data => &mut settings.data_dirs,
            };
            match path {
                Some(path) => chosen.insert(agent.id().to_owned(), path),
                None => chosen.remove(agent.id()),
            };
        });
        settings::get(cx).apply_data_dirs();
        self.know_installed(cx);
        self.cli_tools.remove(&agent);
        self.check_versions(cx);
        self.forget_limits(agent, cx);
        self.refresh_sessions(cx);
        self.refresh_extensions(true, cx);
        cx.notify();
    }

    /// Where an agent's program or data is, with buttons to change that.
    fn render_place(
        &self,
        agent: AgentKind,
        place: Place,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let settings = settings::get(cx);
        let home = mansio_agents::home_dir()?;
        let id = agent.id();
        let (label, path, chosen) = match place {
            Place::Program => (
                "cli-program",
                settings.program_path(agent).map(Path::to_owned),
                settings.programs.contains_key(id),
            ),
            Place::Data => {
                // Antigravity has no way to be told another folder.
                dirs::data_dir_var(agent)?;
                (
                    "cli-data",
                    Some(dirs::data_dir(agent, &home)),
                    settings.data_dirs.contains_key(id),
                )
            }
        };
        let text = path.map_or_else(
            || t!(cx, "cli-program-not-found"),
            |path| crate::ui::display_path(&path),
        );
        let link = |name: &str, label: String| {
            button(
                SharedString::from(format!("{name}-{label}-{id}-{place:?}")),
                label,
            )
            .text_size(theme::small())
            .text_color(theme::accent())
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(div().flex_none().child(t!(cx, label)))
                .child(div().min_w_0().truncate().child(text))
                .child(link("cli-choose", t!(cx, "cli-choose-place")).on_click(
                    cx.listener(move |this, _, _, cx| this.choose_place(agent, place, cx)),
                ))
                .when(chosen, |line| {
                    line.child(link("cli-reset", t!(cx, "cli-reset-place")).on_click(
                        cx.listener(move |this, _, _, cx| this.set_place(agent, place, None, cx)),
                    ))
                }),
        )
    }

    /// Reads the installed versions again.
    pub(crate) fn check_versions(&mut self, cx: &mut Context<Self>) {
        let tools = self.updatable(cx);
        for (agent, program) in tools {
            let tool = self.cli_tools.entry(agent).or_default();
            if tool.checking || tool.progress == Progress::Running {
                continue;
            }
            tool.checking = true;
            let task = cx.background_spawn(async move { version(&program) });
            cx.spawn(async move |this, cx| {
                let version = task.await;
                let _ = this.update(cx, |this, cx| {
                    let tool = this.cli_tools.entry(agent).or_default();
                    tool.checking = false;
                    tool.version = version;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn update_tool(&mut self, agent: AgentKind, cx: &mut Context<Self>) {
        let Some(program) = locate::shell_word(agent, cx) else {
            return;
        };
        let homebrew = settings::get(cx)
            .program_path(agent)
            .and_then(locate::homebrew_update);
        let tool = self.cli_tools.entry(agent).or_default();
        if tool.progress == Progress::Running {
            return;
        }
        tool.progress = Progress::Running;
        let task = cx.background_spawn(async move {
            let before = version(&program);
            let command = homebrew.unwrap_or_else(|| format!("{program} update"));
            let result = update(&command);
            (before, result, version(&program))
        });
        cx.spawn(async move |this, cx| {
            let (before, result, after) = task.await;
            let _ = this.update(cx, |this, cx| {
                let tool = this.cli_tools.entry(agent).or_default();
                tool.progress = match (result, before) {
                    (Err(error), _) => {
                        log::warn!("{} update: {error}", agent.id());
                        Progress::Failed(error)
                    }
                    (Ok(()), Some(before)) if after.as_ref() != Some(&before) => {
                        Progress::Updated(before)
                    }
                    (Ok(()), _) => Progress::Current,
                };
                tool.version = after;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_cli_updates(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col();
        let mut idle = false;
        for agent in AgentKind::ALL {
            let Some(program) = agent.program() else {
                continue;
            };
            let installed = self.is_installed(agent);
            let tool = self.cli_tools.get(&agent).cloned().unwrap_or_default();
            let running = tool.progress == Progress::Running;
            idle |= installed && !running;
            let version = match (&tool.version, tool.checking) {
                _ if !installed => t!(cx, "cli-not-installed"),
                (Some(version), _) => version.clone(),
                (None, true) => t!(cx, "cli-checking"),
                (None, false) => t!(cx, "cli-version-unknown"),
            };
            let (note, color) = match &tool.progress {
                Progress::Idle => (None, theme::muted()),
                Progress::Running => (Some(t!(cx, "cli-updating")), theme::muted()),
                Progress::Updated(before) => (
                    Some(t!(cx, "cli-updated", version = before.clone())),
                    theme::success(),
                ),
                Progress::Current => (Some(t!(cx, "cli-current")), theme::success()),
                Progress::Failed(error) => (
                    Some(t!(cx, "cli-failed", error = error.clone())),
                    theme::danger(),
                ),
            };
            let action = if !installed {
                agent.install_url().map(|url| {
                    button(
                        SharedString::from(format!("cli-install-{program}")),
                        t!(cx, "cli-install"),
                    )
                    .text_color(theme::accent())
                    .on_click(move |_, _, cx| cx.open_url(url))
                })
            } else {
                (!running).then(|| {
                    button(
                        SharedString::from(format!("cli-update-{program}")),
                        t!(cx, "cli-update"),
                    )
                    .border_1()
                    .border_color(theme::border())
                    .on_click(cx.listener(move |this, _, _, cx| this.update_tool(agent, cx)))
                })
            };
            list = list.child(
                div()
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(8.))
                            .flex_none()
                            .rounded_full()
                            .bg(theme::agent(agent)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.))
                                    .text_size(theme::body())
                                    .text_color(theme::text())
                                    .child(agent.product_name())
                                    .child(
                                        div()
                                            .text_size(theme::small())
                                            .text_color(theme::muted())
                                            .child(version),
                                    ),
                            )
                            .children(self.render_place(agent, Place::Program, cx))
                            .children(self.render_place(agent, Place::Data, cx))
                            .children(note.map(|note| {
                                div()
                                    .text_size(theme::small())
                                    .text_color(color)
                                    .child(note)
                            })),
                    )
                    .children(action),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(list)
            .child(
                div()
                    .text_size(theme::small())
                    .text_color(theme::faint())
                    .child(t!(cx, "cli-detail")),
            )
            .when(idle, |page| {
                page.child(
                    div().flex().child(
                        button("cli-update-all", t!(cx, "cli-update-all"))
                            .border_1()
                            .border_color(theme::border())
                            .on_click(cx.listener(|this, _, _, cx| {
                                for (agent, _) in this.updatable(cx) {
                                    this.update_tool(agent, cx);
                                }
                            })),
                    ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_version, update, version};

    #[test]
    fn finds_the_version() {
        for (output, version) in [
            ("\n2.1.354 (Claude Code)\n", Some("2.1.354")),
            ("codex-cli 0.174.0", Some("0.174.0")),
            ("v1.10.0-beta.2", Some("1.10.0-beta.2")),
            ("command not found", None),
        ] {
            assert_eq!(parse_version(output).as_deref(), version);
        }
    }

    /// A stand-in for an agent's command line tool.
    fn tool(name: &str, update: &str) -> (std::path::PathBuf, String) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("mansio-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let version = dir.join("version");
        std::fs::write(&version, "tool 1.0.0").unwrap();
        let program = dir.join("tool");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = update ]; then {update}; else cat '{}'; fi\n",
            version.display()
        );
        std::fs::write(
            &program,
            script.replace("VERSION", &version.display().to_string()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, program.display().to_string())
    }

    #[test]
    fn runs_the_tools_own_update() {
        let (dir, program) = tool("ok", "echo 'tool 1.1.0' > 'VERSION'");
        assert_eq!(version(&program).as_deref(), Some("1.0.0"));
        assert_eq!(update(&format!("{program} update")), Ok(()));
        assert_eq!(version(&program).as_deref(), Some("1.1.0"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reports_why_an_update_failed() {
        let (dir, program) = tool("fail", "echo 'no network' >&2; exit 1");
        let failed = update(&format!("{program} update"));
        assert!(failed.unwrap_err().ends_with("no network"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
