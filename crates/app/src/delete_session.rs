//! Deletes a conversation: the agent's files and Mansio's own.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::{AgentKind, RunState, SessionSummary, delete};
use mansio_snapshot::Store;

use crate::l10n::t;
use crate::locate;
use crate::settings;
use crate::shell;
use crate::theme;
use crate::ui::{agent_name, badge, button, directory_name};
use crate::workspace::{Overlay, Workspace};

/// How long the agent's own command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// How long an agent may take to let go of a conversation whose tab was closed.
const CLOSING_TIME: Duration = Duration::from_secs(8);

pub(crate) struct Request {
    session: SessionSummary,
}

/// Why a conversation is still there.
enum Problem {
    /// Another program has it open.
    InUse,
    Other(String),
}

/// What the background work needs to know.
struct Job {
    sessions: Vec<SessionSummary>,
    /// The agent's program as a word of a shell command, with its data folder.
    program: Option<String>,
    was_open: bool,
}

impl Job {
    fn keys(&self) -> Vec<String> {
        self.sessions
            .iter()
            .map(|session| crate::session_marks::key(session.agent, &session.id))
            .collect()
    }
}

impl Workspace {
    pub(crate) fn delete_active(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let session = self
            .active
            .and_then(|index| self.tabs.get(index))
            .and_then(|tab| self.session_of(tab))
            .cloned();
        if let Some(session) = session {
            self.ask_to_delete(session, cx);
        }
    }

    /// Asks before deleting: there is no way back.
    pub(crate) fn ask_to_delete(&mut self, session: SessionSummary, cx: &mut Context<Self>) {
        if self.is_busy(&session) {
            self.show_notice(t!(cx, "session-delete-busy"), true, cx);
            return;
        }
        self.overlay = Some(Overlay::Delete(Request { session }));
        cx.notify();
    }

    pub(crate) fn is_busy(&self, session: &SessionSummary) -> bool {
        let mut tabs = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.agent == session.agent && tab.session_id.as_deref() == Some(&session.id)
            })
            .peekable();
        match tabs.peek() {
            Some(_) => tabs.any(|tab| tab.is_in_turn()),
            None => session.run_state == Some(RunState::Running),
        }
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Delete(Request { session })) = self.overlay.take() else {
            return;
        };
        self.dismiss_overlay(window, cx);
        // It may have started to work while the question was open.
        if self.is_busy(&session) {
            self.show_notice(t!(cx, "session-delete-busy"), true, cx);
            return;
        }
        self.delete_sessions(vec![session], None, window, cx);
    }

    /// Deletes conversations of which none is busy, one after the other. If they are all
    /// that a project has, it goes with them; when one is left, the project keeps its place.
    pub(crate) fn delete_sessions(
        &mut self,
        sessions: Vec<SessionSummary>,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let jobs: Vec<Job> = sessions
            .iter()
            .map(|session| self.let_go_of(session, window, cx))
            .collect();
        self.deleting.extend(project.clone());
        let task = cx.background_spawn(async move {
            jobs.into_iter()
                .map(|job| (run(&job), job.keys()))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |this, cx| {
                let mut failed = None;
                let mut left = 0;
                for ((result, keys), session) in results.into_iter().zip(&sessions) {
                    this.deleting.retain(|key| !keys.contains(key));
                    let Err(problem) = result else {
                        settings::update(cx, |settings| {
                            settings.session_marks.retain(|key, _| !keys.contains(key));
                        });
                        continue;
                    };
                    let reason = match problem {
                        Problem::InUse => t!(cx, "session-delete-in-use"),
                        Problem::Other(reason) => reason,
                    };
                    let agent = session.agent.id();
                    log::warn!("could not delete a {agent} session: {reason}");
                    left += 1;
                    failed.get_or_insert((session.title.clone(), reason));
                }
                if let Some(project) = project {
                    this.deleting.remove(&project);
                    if left == 0 {
                        settings::update(cx, |settings| {
                            settings.project_order.retain(|known| *known != project);
                        });
                    }
                }
                let title = sessions.first().map(|session| session.title.clone());
                let (text, is_error) = match failed {
                    Some((title, reason)) if left == 1 => {
                        let text = t!(cx, "session-delete-failed", title = title, reason = reason);
                        (text, true)
                    }
                    Some((_, reason)) => {
                        let text = t!(cx, "sessions-delete-failed", count = left, reason = reason);
                        (text, true)
                    }
                    None if sessions.len() == 1 => {
                        let title = title.unwrap_or_default();
                        (t!(cx, "session-deleted", title = title), false)
                    }
                    None => (t!(cx, "sessions-deleted", count = sessions.len()), false),
                };
                this.show_notice(text, is_error, cx);
                this.timeline.loaded_at = None;
                this.rescan_sessions(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Closes a conversation's tabs, takes it off the list, and collects what is needed to
    /// delete it.
    fn let_go_of(
        &mut self,
        session: &SessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Job {
        let (agent, id) = (session.agent, session.id.clone());
        let is_it = |id_of: Option<&str>| id_of == Some(id.as_str());
        let mut was_open = false;
        while let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.agent == agent && is_it(tab.session_id.as_deref()))
        {
            was_open = true;
            self.remove_tab(index, window, cx);
        }
        self.closed_tabs.retain(|tab| {
            tab.agent != agent.id()
                || !(is_it(tab.session_id.as_deref())
                    || is_it(tab.fork_of.as_ref().map(|fork| fork.session_id.as_str())))
        });

        // The copies side chats made of it go too.
        let copies = settings::get(cx)
            .session_marks
            .iter()
            .filter(|(_, mark)| mark.side_of.as_deref() == Some(&id))
            .filter_map(|(key, _)| key.strip_prefix(&format!("{}/", agent.id())))
            .map(|id| SessionSummary {
                id: id.to_owned(),
                path: None,
                ..session.clone()
            })
            .collect::<Vec<_>>();
        let mut sessions = copies;
        sessions.push(session.clone());
        let keys: Vec<String> = sessions
            .iter()
            .map(|session| crate::session_marks::key(agent, &session.id))
            .collect();
        self.deleting.extend(keys.iter().cloned());
        self.sessions
            .retain(|session| !keys.contains(&crate::session_marks::key(agent, &session.id)));

        let program = locate::shell_word(agent, cx).map(|program| match locate::data_env(agent) {
            Some((name, value)) => format!("{name}={} {program}", locate::quoted(&value)),
            None => program,
        });
        Job {
            sessions,
            program,
            was_open,
        }
    }

    pub(crate) fn render_delete(&self, request: &Request, cx: &mut Context<Self>) -> AnyElement {
        let session = &request.session;
        let is_open = self
            .tabs
            .iter()
            .any(|tab| tab.session_id.as_deref() == Some(&session.id));
        let line = |text: String| {
            div()
                .flex()
                .gap(px(8.))
                .text_size(theme::body())
                .text_color(theme::muted())
                .child(div().flex_none().child("•"))
                .child(div().flex_1().min_w_0().child(text))
        };
        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(theme::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(t!(cx, "session-delete-title")),
            )
            .child(
                div()
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(theme::hover())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(badge(session.agent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::body())
                                    .text_color(theme::text())
                                    .child(session.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(theme::small())
                                    .text_color(theme::faint())
                                    .child(match &session.cwd {
                                        Some(cwd) => format!(
                                            "{} · {}",
                                            agent_name(session.agent, cx),
                                            directory_name(cwd)
                                        ),
                                        None => agent_name(session.agent, cx),
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(line(t!(cx, "session-delete-removes")))
                    .child(line(t!(cx, "session-delete-keeps")))
                    .when(is_open, |list| {
                        list.child(line(t!(cx, "session-delete-closes-tab")))
                    })
                    .when(session.desktop_app, |list| {
                        list.child(line(t!(cx, "session-delete-desktop")))
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("delete-cancel", t!(cx, "action-cancel")).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.dismiss_overlay(window, cx);
                            },
                        )),
                    )
                    .child(
                        button("delete-confirm", t!(cx, "session-delete-confirm"))
                            .border_1()
                            .border_color(theme::danger())
                            .text_color(theme::danger())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_delete(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn run(job: &Job) -> Result<(), Problem> {
    let home =
        mansio_agents::home_dir().ok_or_else(|| Problem::Other("no home directory".to_owned()))?;
    let Some(session) = job.sessions.last() else {
        return Ok(());
    };
    wait_until_closed(session, &home, job.was_open)?;
    let mut left: Vec<String> = Vec::new();
    for session in &job.sessions {
        if let Some(arguments) = delete::command(session.agent, &session.id) {
            let program = job
                .program
                .as_deref()
                .ok_or_else(|| Problem::Other("the agent's program was not found".to_owned()))?;
            command(&format!("{program} {arguments}")).map_err(Problem::Other)?;
        }
        for (path, error) in delete::remove_files(session, &home) {
            left.push(format!("{}: {error}", crate::ui::display_path(&path)));
        }
        if let Err(error) = crate::chat_cache::remove(&session.id) {
            left.push(error.to_string());
        }
    }
    if let Some(cwd) = &session.cwd
        && let Err(error) = forget_prompts(cwd)
    {
        left.push(error.to_string());
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(Problem::Other(left.join("\n")))
    }
}

/// Claude Code writes to a conversation until its process ends.
fn wait_until_closed(
    session: &SessionSummary,
    home: &std::path::Path,
    was_open: bool,
) -> Result<(), Problem> {
    if session.agent != AgentKind::Claude {
        if was_open {
            std::thread::sleep(Duration::from_secs(1));
        }
        return Ok(());
    }
    let start = std::time::Instant::now();
    loop {
        let open = delete::claude_processes(home, &session.id)
            .into_iter()
            .any(is_claude);
        if !open {
            return Ok(());
        }
        if !was_open || start.elapsed() > CLOSING_TIME {
            return Err(Problem::InUse);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Whether the process still runs and has not become another program's.
fn is_claude(pid: u32) -> bool {
    std::process::Command::new("/bin/ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("claude"))
}

fn command(command: &str) -> Result<(), String> {
    let answer = shell::ask(command, true, None, COMMAND_TIMEOUT)
        .ok_or_else(|| "the agent's command did not finish".to_owned())?;
    if answer.status.success() {
        return Ok(());
    }
    let said = [answer.stderr, answer.stdout].join("\n");
    let last = said.lines().rev().find(|line| !line.trim().is_empty());
    Err(last
        .unwrap_or("the agent's command failed")
        .trim()
        .to_owned())
}

/// Checkpoints used to be named after the prompt. They stay, since the project's other
/// conversations go back to them too, but without the names.
fn forget_prompts(cwd: &std::path::Path) -> std::io::Result<()> {
    let data: PathBuf = settings::data_dir().join("snapshots");
    if let Some(store) = Store::existing(&data, cwd) {
        store.forget_messages()?;
    }
    Ok(())
}
