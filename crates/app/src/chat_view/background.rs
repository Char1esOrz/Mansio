//! What the agent runs in the background, and the turns it takes when some of it ends.

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_acp::{BackgroundTask, TaskStatus, UsageLimit};

use super::{ChatEvent, ChatView, Status, icon};
use crate::l10n::t;
use crate::theme;
use crate::ui::with_scrollbar;

/// How often the times and the output shown are brought up to date.
const REFRESH_EVERY: Duration = Duration::from_secs(1);
/// Lines of output shown, from the end.
const MAX_OUTPUT_LINES: usize = 400;

#[derive(Default)]
pub(super) struct Background {
    tasks: Vec<BackgroundTask>,
    /// The task whose output is shown.
    open: Option<String>,
    /// That output, once it is known, or why it is not.
    output: Option<Result<String, String>>,
    scroll: ScrollHandle,
    /// Tasks the user ended that still run.
    stopping: HashSet<String>,
    /// Runs while there is something to bring up to date.
    refresh: Option<Task<()>>,
    /// The agent works without a message from the user.
    pub own_turn: bool,
}

impl Background {
    pub fn running(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Running)
            .count()
    }
}

/// A duration as "8s", "3m 05s" or "1h 02m".
fn duration(milliseconds: i64, cx: &App) -> String {
    let seconds = (milliseconds / 1000).max(0);
    let (hours, minutes, rest) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        t!(cx, "duration-hours", hours = hours, minutes = minutes)
    } else if minutes > 0 {
        t!(cx, "duration-minutes", minutes = minutes, seconds = rest)
    } else {
        t!(cx, "duration-seconds", seconds = rest)
    }
}

fn last_lines(text: &str) -> &str {
    let text = text.trim_end();
    match text.rmatch_indices('\n').nth(MAX_OUTPUT_LINES - 1) {
        Some((at, _)) => &text[at + 1..],
        None => text,
    }
}

impl ChatView {
    /// How many tasks run in the background.
    pub fn running_tasks(&self) -> usize {
        self.work.running()
    }

    pub(super) fn tasks_changed(&mut self, tasks: Vec<BackgroundTask>, cx: &mut Context<Self>) {
        self.work.tasks = tasks;
        let running: HashSet<&str> = self
            .work
            .tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Running)
            .map(|task| task.id.as_str())
            .collect();
        self.work.stopping.retain(|id| running.contains(&**id));
        self.keep_tasks_fresh(cx);
        cx.notify();
    }

    /// The agent began or ended a turn nobody asked for.
    pub(super) fn own_turn_changed(
        &mut self,
        running: bool,
        limit: Option<UsageLimit>,
        cx: &mut Context<Self>,
    ) {
        self.work.own_turn = running;
        if running && self.status == Status::Ready {
            self.status = Status::Running;
            cx.emit(ChatEvent::Busy);
        } else if !running && self.status == Status::Running && !self.prompting {
            self.status = Status::Ready;
            cx.emit(ChatEvent::TurnEnded);
            self.save_copy();
            match limit {
                Some(limit) => self.limit_reached(limit, cx),
                // What waits would only be refused as well.
                None if self.waits().is_some() => {}
                None => self.send_waiting(cx),
            }
        }
        cx.notify();
    }

    fn keep_tasks_fresh(&mut self, cx: &mut Context<Self>) {
        if self.work.refresh.is_some() || self.work.running() == 0 {
            return;
        }
        self.work.refresh = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                let goes_on = this.update(cx, |view, cx| {
                    view.load_task_output(cx);
                    cx.notify();
                    let goes_on = view.work.running() > 0;
                    if !goes_on {
                        view.work.refresh = None;
                    }
                    goes_on
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    fn load_task_output(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(session_id), Some(task_id)) = (
            self.client.clone(),
            self.session_id.clone(),
            self.work.open.clone(),
        ) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let output = client.task_output(&session_id, &task_id).await;
            let _ = this.update(cx, |view, cx| {
                let output = output.map_err(|error| view.explain(error, cx).message);
                // An error after some output says only that the agent forgot it.
                let keep = output.is_err() && matches!(view.work.output, Some(Ok(_)));
                if view.work.open.as_ref() != Some(&task_id)
                    || keep
                    || view.work.output.as_ref() == Some(&output)
                {
                    return;
                }
                view.work.output = Some(output);
                view.work.scroll.scroll_to_bottom();
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_task(&mut self, id: &str, cx: &mut Context<Self>) {
        self.work.output = None;
        if self.work.open.as_deref() == Some(id) {
            self.work.open = None;
        } else {
            self.work.open = Some(id.to_owned());
            self.load_task_output(cx);
        }
        cx.notify();
    }

    fn stop_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let (Some(client), Some(session_id)) = (self.client.clone(), self.session_id.clone())
        else {
            return;
        };
        self.work.stopping.insert(id.to_owned());
        cx.notify();
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if let Err(error) = client.stop_task(&session_id, &id).await {
                let _ = this.update(cx, |view, cx| {
                    view.work.stopping.remove(&id);
                    if error.message == mansio_agy::Problem::Page.code() {
                        cx.emit(ChatEvent::ShowCli);
                    }
                    view.work.open = Some(id);
                    view.work.output = Some(Err(view.explain(error, cx).message));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Says above the composer how many tasks run; leads to them.
    pub(super) fn render_running_tasks(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.work.running();
        (count > 0).then(|| {
            div()
                .flex()
                .child(
                    div()
                        .id("running-tasks")
                        .px(px(10.))
                        .py(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme::border())
                        .text_size(theme::small())
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                        .child(Spinner::new().with_size(gpui_kit::component::Size::XSmall))
                        .child(t!(cx, "tasks-running", count = count))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowTasks))),
                )
                .into_any_element()
        })
    }

    /// The tasks, the running ones first and then the latest, for the Tasks page.
    pub(crate) fn render_background_tasks(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = crate::workspace::now_secs() * 1000;
        let mut tasks: Vec<&BackgroundTask> = self.work.tasks.iter().rev().collect();
        tasks.sort_by_key(|task| task.status != TaskStatus::Running);
        tasks
            .into_iter()
            .map(|task| self.render_task(task, now, cx))
            .collect()
    }

    fn render_task(&self, task: &BackgroundTask, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let running = task.status == TaskStatus::Running;
        let stopping = self.work.stopping.contains(&task.id);
        let open = self.work.open.as_ref() == Some(&task.id);
        let mark: AnyElement = match task.status {
            TaskStatus::Running => Spinner::new()
                .with_size(gpui_kit::component::Size::XSmall)
                .into_any_element(),
            TaskStatus::Completed => {
                icon("icons/check.svg", 13., theme::success()).into_any_element()
            }
            TaskStatus::Failed => icon("icons/x.svg", 13., theme::danger()).into_any_element(),
            TaskStatus::Stopped => icon("icons/x.svg", 13., theme::faint()).into_any_element(),
        };
        let state = match task.status {
            _ if stopping => Some("task-stopping"),
            TaskStatus::Running | TaskStatus::Completed => None,
            TaskStatus::Failed => Some("task-failed"),
            TaskStatus::Stopped => Some("task-stopped"),
        };
        let end = if running { Some(now) } else { task.ended_at };
        let took = task.started_at.zip(end).map(|(from, to)| to - from);
        let mut about: Vec<String> = state.map(|key| t!(cx, key)).into_iter().collect();
        about.extend(took.map(|took| duration(took, cx)));
        let id = task.id.clone();
        let row = div()
            .id(SharedString::from(format!("task-{id}")))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_task(&id, cx)))
            .child(div().w(px(14.)).flex_none().child(mark))
            .child(icon(
                match task.kind.as_str() {
                    "agent" => "icons/box.svg",
                    _ => "icons/square-terminal.svg",
                },
                14.,
                theme::muted(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::body())
                    .text_color(theme::text())
                    .child(crate::ui::preview(&task.title)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::caption())
                    .text_color(theme::faint())
                    .child(about.join(" · ")),
            )
            .when(running && !stopping, |row| {
                let id = task.id.clone();
                row.child(
                    crate::ui::button(
                        SharedString::from(format!("stop-task-{id}")),
                        t!(cx, "task-stop"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.stop_task(&id, cx)
                    })),
                )
            });
        div()
            .flex()
            .flex_col()
            .child(row)
            .when(open, |block| {
                let (text, color) = match &self.work.output {
                    None => (t!(cx, "task-loading"), theme::faint()),
                    Some(Err(error)) => (error.clone(), theme::danger()),
                    Some(Ok(output)) if output.trim().is_empty() => {
                        (t!(cx, "task-no-output"), theme::faint())
                    }
                    Some(Ok(output)) => (last_lines(output.trim_end()).to_owned(), theme::muted()),
                };
                block.child(with_scrollbar(
                    div()
                        .id("task-output")
                        .mx(px(6.))
                        .mb(px(6.))
                        .max_h(px(260.))
                        .track_scroll(&self.work.scroll)
                        .overflow_y_scroll()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(theme::code())
                        .font_family(crate::settings::get(cx).font_family.clone())
                        .text_size(theme::small())
                        .text_color(color)
                        .child(text),
                    &self.work.scroll,
                ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_OUTPUT_LINES, last_lines};

    #[test]
    fn only_the_end_of_a_long_output() {
        assert_eq!(last_lines("a\nb\n"), "a\nb");
        let long: String = (0..MAX_OUTPUT_LINES + 5)
            .map(|n| format!("{n}\n"))
            .collect();
        let shown = last_lines(&long);
        assert_eq!(shown.lines().count(), MAX_OUTPUT_LINES);
        assert!(shown.starts_with("5\n"));
    }
}
