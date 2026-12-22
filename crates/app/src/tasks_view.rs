//! The page of the scheduled tasks: what there is, how the last runs went, and the form
//! that makes or changes a task.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use mansio_agents::AgentKind;

use crate::chat_view::choice_label;
use crate::l10n::t;
use crate::schedule::{Run, Schedule, Task, parse_time};
use crate::settings::{self, Offer};
use crate::settings_view::detail;
use crate::theme;
use crate::time;
use crate::ui::{
    agent_name, badge, button, directory_name, display_path, icon_button, primary_button,
    section_label, switch, tip, with_scrollbar,
};
use crate::workspace::{Overlay, Workspace, now_secs};

/// Runs shown under a task's form.
const RUNS_SHOWN: usize = 10;
const WORKDAYS: [u32; 5] = [0, 1, 2, 3, 4];
const WEEKDAYS: [&str; 7] = [
    "tasks-monday",
    "tasks-tuesday",
    "tasks-wednesday",
    "tasks-thursday",
    "tasks-friday",
    "tasks-saturday",
    "tasks-sunday",
];

#[derive(Default)]
pub(crate) struct TasksView {
    form: Option<Form>,
    /// The task the user is asked about before it is deleted.
    deleting: Option<String>,
    scroll: ScrollHandle,
}

/// How often a task runs, as the form puts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Often {
    Daily,
    Workdays,
    Weekly,
    Hourly,
    Manual,
}

impl Often {
    const ALL: [(Self, &str); 5] = [
        (Self::Daily, "tasks-daily"),
        (Self::Workdays, "tasks-workdays"),
        (Self::Weekly, "tasks-weekly"),
        (Self::Hourly, "tasks-hourly"),
        (Self::Manual, "tasks-manual"),
    ];

    fn of(schedule: &Schedule) -> Self {
        match schedule {
            Schedule::Manual => Self::Manual,
            Schedule::Hour { .. } => Self::Hourly,
            Schedule::Day { days, .. } if days.len() == 7 => Self::Daily,
            Schedule::Day { days, .. } if *days == WORKDAYS => Self::Workdays,
            Schedule::Day { .. } => Self::Weekly,
        }
    }
}

struct Form {
    /// The task being changed; `None` for a new one.
    id: Option<String>,
    name: Entity<InputState>,
    prompt: Entity<TextareaState>,
    /// The time of day.
    time: Entity<InputState>,
    /// The minute, for a task that runs every hour.
    minute: Entity<InputState>,
    agent: AgentKind,
    folder: Option<PathBuf>,
    choices: BTreeMap<String, String>,
    often: Often,
    /// For a weekly task, Monday being 0.
    days: Vec<u32>,
    /// What keeps it from being saved.
    problem: Option<&'static str>,
}

impl Form {
    fn schedule(&self, cx: &App) -> Result<Schedule, &'static str> {
        let days = match self.often {
            Often::Manual => return Ok(Schedule::Manual),
            Often::Hourly => {
                let text = self.minute.read(cx).value();
                let minute = text.trim().parse().ok().filter(|minute| *minute < 60);
                let minute = minute.ok_or("tasks-problem-minute")?;
                return Ok(Schedule::Hour { minute });
            }
            Often::Daily => (0..7).collect(),
            Often::Workdays => WORKDAYS.to_vec(),
            Often::Weekly => self.days.clone(),
        };
        if days.is_empty() {
            return Err("tasks-problem-days");
        }
        let text = self.time.read(cx).value();
        let (hour, minute) = parse_time(&text).ok_or("tasks-problem-time")?;
        Ok(Schedule::Day { days, hour, minute })
    }

    /// The task as the form has it, without its runs.
    fn task(&self, cx: &App) -> Result<Task, &'static str> {
        let prompt = self.prompt.read(cx).value().trim().to_owned();
        if prompt.is_empty() {
            return Err("tasks-problem-prompt");
        }
        let cwd = self.folder.clone().ok_or("tasks-problem-folder")?;
        let schedule = self.schedule(cx)?;
        let name = self.name.read(cx).value().trim().to_owned();
        Ok(Task {
            id: self
                .id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            name: if name.is_empty() {
                first_line(&prompt)
            } else {
                name
            },
            prompt,
            agent: self.agent.id().to_owned(),
            cwd,
            choices: self.choices.clone(),
            schedule,
            enabled: true,
            // Times before now are none of its business.
            seen_until: now_secs(),
            runs: Vec::new(),
        })
    }
}

/// A name for a task that was given none.
fn first_line(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or_default().trim();
    let mut name: String = line.chars().take(40).collect();
    if name.len() < line.len() {
        name.push('…');
    }
    name
}

/// The modes a task can be given. Those that never ask are left out: nobody is there to see
/// what happens.
fn modes(agent: AgentKind) -> &'static [&'static str] {
    match agent {
        AgentKind::Claude => &["default", "acceptEdits", "auto", "plan"],
        AgentKind::Codex => &["read-only", "auto"],
        AgentKind::Antigravity => &["accept-edits", "auto", "plan"],
        _ => &[],
    }
}

/// What an agent offers besides, as far as that is known.
fn offers(agent: AgentKind, cx: &App) -> Vec<Offer> {
    if let Some(offers) = settings::get(cx).offered.get(agent.id()) {
        return offers.clone();
    }
    if agent != AgentKind::Claude {
        return Vec::new();
    }
    let offer = |setting: &str, choices: &[(&str, &str)]| Offer {
        setting: setting.to_owned(),
        choices: choices
            .iter()
            .map(|(value, name)| ((*value).to_owned(), (*name).to_owned()))
            .collect(),
    };
    vec![
        offer(
            "model",
            &[
                ("opus", "Opus"),
                ("fable", "Fable"),
                ("sonnet", "Sonnet"),
                ("haiku", "Haiku"),
            ],
        ),
        offer(
            "effort",
            &[
                ("low", "Low"),
                ("medium", "Medium"),
                ("high", "High"),
                ("xhigh", "Extra high"),
                ("max", "Max"),
            ],
        ),
    ]
}

/// When a task runs, in words.
fn schedule_text(schedule: &Schedule, cx: &App) -> String {
    match schedule {
        Schedule::Manual => t!(cx, "tasks-manual"),
        Schedule::Hour { minute } => {
            t!(cx, "tasks-when-hourly", minute = format!("{minute:02}"))
        }
        Schedule::Day { days, hour, minute } => {
            let time = format!("{hour:02}:{minute:02}");
            match Often::of(schedule) {
                Often::Daily => t!(cx, "tasks-when-daily", time = time),
                Often::Workdays => t!(cx, "tasks-when-workdays", time = time),
                _ => {
                    let names: Vec<String> = days
                        .iter()
                        .filter_map(|day| WEEKDAYS.get(*day as usize))
                        .map(|key| t!(cx, key))
                        .collect();
                    let days = names.join(&t!(cx, "tasks-day-separator"));
                    t!(cx, "tasks-when-weekly", days = days, time = time)
                }
            }
        }
    }
}

/// How a run went, and the color that says so.
fn run_state(run: &Run, cx: &App) -> (String, Hsla) {
    if let Some(skip) = run.skipped {
        (t!(cx, skip.label_key()), theme::warning())
    } else if run.is_open() {
        (t!(cx, "tasks-run-open"), theme::accent())
    } else if run.failed {
        (t!(cx, "tasks-run-failed"), theme::danger())
    } else {
        (t!(cx, "tasks-run-done"), theme::success())
    }
}

fn chip(id: impl Into<ElementId>, label: String, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.))
        .py(px(5.))
        .rounded(px(6.))
        .border_1()
        .border_color(if on { theme::accent() } else { theme::border() })
        .when(on, |chip| chip.bg(theme::accent().opacity(0.12)))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(theme::body())
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .child(label)
}

impl Workspace {
    pub(crate) fn open_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::Tasks(Box::default()));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn tasks_view(&mut self) -> Option<&mut TasksView> {
        match &mut self.overlay {
            Some(Overlay::Tasks(view)) => Some(view),
            _ => None,
        }
    }

    fn change_form(&mut self, change: impl FnOnce(&mut Form), cx: &mut Context<Self>) {
        if let Some(form) = self.tasks_view().and_then(|view| view.form.as_mut()) {
            change(form);
            form.problem = None;
            cx.notify();
        }
    }

    /// Opens the form with a task, or for a new one.
    fn open_task_form(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // What open chats offer is newer than what was remembered.
        for index in 0..self.tabs.len() {
            self.learn_offers(index, cx);
        }
        let task = id.and_then(|id| self.scheduled.task(id)).cloned();
        let (time, minute) = match task.as_ref().map(|task| &task.schedule) {
            Some(Schedule::Day { hour, minute, .. }) => {
                (format!("{hour:02}:{minute:02}"), "0".to_owned())
            }
            Some(Schedule::Hour { minute }) => ("09:00".to_owned(), minute.to_string()),
            _ => ("09:00".to_owned(), "0".to_owned()),
        };
        let mut field = |placeholder: String, value: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let name = task.as_ref().map(|task| task.name.clone());
        let placeholder = t!(cx, "tasks-name-placeholder");
        let name = field(placeholder, name.unwrap_or_default(), cx);
        let time = field("09:00".to_owned(), time, cx);
        let minute = field("0".to_owned(), minute, cx);
        let text = task.as_ref().map(|task| task.prompt.clone());
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder(t!(cx, "tasks-prompt-placeholder"))
                .default_value(text.unwrap_or_default())
        });
        name.update(cx, |name, cx| name.focus(window, cx));
        let settings = settings::get(cx);
        let runs = |agent: &AgentKind| agent.acp_program().is_some();
        let form = Form {
            id: task.as_ref().map(|task| task.id.clone()),
            name,
            prompt,
            time,
            minute,
            agent: task
                .as_ref()
                .and_then(Task::agent)
                .or(Some(settings.default_agent()).filter(runs))
                .unwrap_or(AgentKind::Claude),
            folder: task.as_ref().map(|task| task.cwd.clone()).or_else(|| {
                let tab = self.active.and_then(|index| self.tabs.get(index));
                tab.map(|tab| tab.cwd.clone())
                    .or_else(|| settings.recent_directories.first().cloned())
            }),
            often: task
                .as_ref()
                .map_or(Often::Daily, |task| Often::of(&task.schedule)),
            days: match task.as_ref().map(|task| &task.schedule) {
                Some(Schedule::Day { days, .. }) => days.clone(),
                _ => vec![0],
            },
            choices: task.map(|task| task.choices).unwrap_or_default(),
            problem: None,
        };
        if let Some(view) = self.tasks_view() {
            view.form = Some(form);
            view.deleting = None;
            view.scroll = ScrollHandle::new();
        }
        cx.notify();
    }

    fn choose_task_folder(&mut self, cx: &mut Context<Self>) {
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
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |this, cx| {
                    this.change_form(|form| form.folder = Some(path), cx)
                });
            }
        })
        .detach();
    }

    fn save_task_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Tasks(view)) = &mut self.overlay else {
            return;
        };
        let Some(form) = &mut view.form else {
            return;
        };
        let task = match form.task(cx) {
            Ok(task) => task,
            Err(problem) => {
                form.problem = Some(problem);
                return cx.notify();
            }
        };
        view.form = None;
        view.scroll = ScrollHandle::new();
        window.focus(&self.focus_handle, cx);
        // The user chose it, so it is not litter.
        let folder = task.cwd.clone();
        settings::update(cx, |settings| {
            settings.chosen_folders.insert(folder);
        });
        let save = |tasks: &mut Vec<Task>| match tasks.iter_mut().find(|old| old.id == task.id) {
            Some(old) => {
                let same = old.schedule == task.schedule;
                *old = Task {
                    runs: std::mem::take(&mut old.runs),
                    enabled: old.enabled,
                    seen_until: if same {
                        old.seen_until
                    } else {
                        task.seen_until
                    },
                    ..task
                };
            }
            None => tasks.push(task),
        };
        self.change_tasks(save, cx);
    }

    /// Opens the conversation of a run.
    fn open_run(
        &mut self,
        agent: AgentKind,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_it =
            |session: &&mansio_agents::SessionSummary| session.agent == agent && session.id == id;
        if let Some(session) = self.sessions.iter().find(is_it).cloned() {
            self.open_session(&session, window, cx);
        } else if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.agent == agent && tab.session_id.as_deref() == Some(id))
        {
            self.activate(index, window, cx);
        } else {
            self.show_notice(t!(cx, "tasks-run-gone"), true, cx);
        }
    }

    pub(crate) fn render_tasks(&self, view: &TasksView, cx: &mut Context<Self>) -> AnyElement {
        match &view.form {
            Some(form) => self.render_task_form(form, &view.scroll, cx),
            None => self.render_task_list(view, cx),
        }
    }

    fn render_task_list(&self, view: &TasksView, cx: &mut Context<Self>) -> AnyElement {
        let tasks = &self.scheduled.tasks;
        let mut list = div()
            .id("tasks-list")
            .track_scroll(&view.scroll)
            .overflow_y_scroll()
            .px(px(18.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.));
        for (index, task) in tasks.iter().enumerate() {
            let asks = view.deleting.as_ref() == Some(&task.id);
            list = list.child(self.render_task(index, task, asks, cx));
        }
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(18.))
                    .pb(px(12.))
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::title())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(t!(cx, "tasks-title")),
                            )
                            .child(detail(t!(cx, "tasks-note"))),
                    )
                    .child(primary_button("task-new", t!(cx, "tasks-new")).on_click(
                        cx.listener(|this, _, window, cx| this.open_task_form(None, window, cx)),
                    )),
            )
            .child(if tasks.is_empty() {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(60.))
                    .text_size(theme::body())
                    .text_color(theme::faint())
                    .child(t!(cx, "tasks-none"))
                    .into_any_element()
            } else {
                with_scrollbar(list, &view.scroll)
                    .flex_1()
                    .into_any_element()
            })
            .child(
                div()
                    .flex_none()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                switch(
                                    "tasks-awake",
                                    t!(cx, "tasks-awake"),
                                    settings::get(cx).keep_awake_for_tasks,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        settings::update(cx, |settings| {
                                            settings.keep_awake_for_tasks =
                                                !settings.keep_awake_for_tasks;
                                        });
                                        this.keep_awake_for_tasks(cx);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(detail(t!(cx, "tasks-awake-detail"))),
                    )
                    .child(button("tasks-close", t!(cx, "action-close")).on_click(
                        cx.listener(|this, _, window, cx| this.dismiss_overlay(window, cx)),
                    )),
            )
            .into_any_element()
    }

    fn render_task(
        &self,
        index: usize,
        task: &Task,
        asks: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut facts = vec![schedule_text(&task.schedule, cx), directory_name(&task.cwd)];
        if task.is_timed()
            && let Some(next) = task.schedule.next(now_secs())
        {
            facts.push(t!(cx, "tasks-next", time = time::clock(next, cx)));
        }
        let last = task.runs.first().map(|run| {
            let (state, color) = run_state(run, cx);
            let when = time::clock(run.started, cx);
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(theme::small())
                .text_color(theme::faint())
                .child(t!(cx, "tasks-last", time = when))
                .child(div().text_color(color).child(state))
        });
        let ids: [String; 5] = std::array::from_fn(|_| task.id.clone());
        let [toggled, run, edited, asked, deleted] = ids;
        let id = |name: &'static str| (name, index);
        let row = div()
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .gap(px(10.))
            .children(task.agent().map(badge))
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
                            .text_size(theme::heading())
                            .text_color(theme::text())
                            .child(task.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::small())
                            .text_color(theme::muted())
                            .child(facts.join(" · ")),
                    )
                    .children(last),
            );
        if asks {
            return row
                .child(
                    div()
                        .text_size(theme::body())
                        .text_color(theme::danger())
                        .child(t!(cx, "tasks-delete-sure")),
                )
                .child(
                    button(id("task-keep"), t!(cx, "action-cancel")).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(view) = this.tasks_view() {
                                view.deleting = None;
                            }
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button(id("task-delete-yes"), t!(cx, "session-delete-confirm"))
                        .border_1()
                        .border_color(theme::danger())
                        .text_color(theme::danger())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(view) = this.tasks_view() {
                                view.deleting = None;
                            }
                            this.change_tasks(|tasks| tasks.retain(|t| t.id != deleted), cx);
                        })),
                );
        }
        row.when(task.schedule != Schedule::Manual, |row| {
            row.child(
                switch(id("task-on"), String::new(), task.enabled)
                    .gap(px(0.))
                    .tooltip(tip(t!(cx, "tasks-on"), ""))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let toggle = |tasks: &mut Vec<Task>| {
                            if let Some(task) = tasks.iter_mut().find(|t| t.id == toggled) {
                                task.enabled = !task.enabled;
                                // What it missed while it was off stays missed.
                                task.seen_until = now_secs();
                            }
                        };
                        this.change_tasks(toggle, cx);
                    })),
            )
        })
        .child(
            icon_button(id("task-run"), "icons/play.svg")
                .tooltip(tip(t!(cx, "tasks-run-now"), ""))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.run_task_now(&run, window, cx);
                })),
        )
        .child(
            icon_button(id("task-edit"), "icons/pencil.svg")
                .tooltip(tip(t!(cx, "tasks-edit"), ""))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_task_form(Some(&edited), window, cx);
                })),
        )
        .child(
            icon_button(id("task-delete"), "icons/trash.svg")
                .tooltip(tip(t!(cx, "tasks-delete"), ""))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(view) = this.tasks_view() {
                        view.deleting = Some(asked.clone());
                    }
                    cx.notify();
                })),
        )
    }

    fn render_task_form(
        &self,
        form: &Form,
        scroll: &ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chips = || div().flex().flex_wrap().items_center().gap(px(6.));
        let mut agents = chips();
        for agent in AgentKind::ALL {
            if agent.acp_program().is_none() || !self.is_installed(agent) {
                continue;
            }
            agents = agents.child(
                chip(
                    ("task-agent", agent as usize),
                    agent_name(agent, cx),
                    form.agent == agent,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let choose = |form: &mut Form| {
                        if form.agent != agent {
                            form.agent = agent;
                            form.choices.clear();
                        }
                    };
                    this.change_form(choose, cx);
                })),
            );
        }
        let folder = match &form.folder {
            Some(folder) => display_path(folder),
            None => t!(cx, "tasks-problem-folder"),
        };
        let mut body = div()
            .id("task-form")
            .track_scroll(scroll)
            .overflow_y_scroll()
            .px(px(18.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_label(t!(cx, "tasks-name")))
            .child(Input::new(&form.name))
            .child(section_label(t!(cx, "tasks-prompt")).pt(px(6.)))
            .child(Textarea::new(&form.prompt))
            .child(section_label(t!(cx, "tasks-when")).pt(px(6.)))
            .child(self.render_task_times(form, cx))
            .child(section_label(t!(cx, "new-session-agent")).pt(px(6.)))
            .child(agents)
            .child(section_label(t!(cx, "new-session-directory")).pt(px(6.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::body())
                            .text_color(theme::text())
                            .child(folder),
                    )
                    .child(
                        button("task-folder", t!(cx, "new-session-choose"))
                            .on_click(cx.listener(|this, _, _, cx| this.choose_task_folder(cx))),
                    ),
            );

        for offer in offers(form.agent, cx) {
            if offer.choices.is_empty() {
                continue;
            }
            let is_model = offer.setting == "model";
            // agy is started with a model and an effort together.
            if !is_model
                && form.agent == AgentKind::Antigravity
                && !form.choices.contains_key("model")
            {
                continue;
            }
            let title = if is_model {
                t!(cx, "tasks-model")
            } else {
                t!(cx, "chat-model-effort")
            };
            body = body
                .child(section_label(title).pt(px(6.)))
                .child(self.render_task_choice(form, &offer, cx));
        }
        let modes = Offer {
            setting: "mode".to_owned(),
            choices: modes(form.agent)
                .iter()
                .map(|mode| ((*mode).to_owned(), (*mode).to_owned()))
                .collect(),
        };
        body = body
            .child(section_label(t!(cx, "tasks-mode")).pt(px(6.)))
            .child(self.render_task_choice(form, &modes, cx))
            .child(detail(t!(cx, "tasks-mode-note")));
        if let Some(task) = form.id.as_deref().and_then(|id| self.scheduled.task(id))
            && !task.runs.is_empty()
        {
            body = body
                .child(section_label(t!(cx, "tasks-runs")).pt(px(6.)))
                .child(self.render_task_runs(task, cx));
        }

        let title = if form.id.is_some() {
            t!(cx, "tasks-edit")
        } else {
            t!(cx, "tasks-new")
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(18.))
                    .pb(px(12.))
                    .text_size(theme::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(with_scrollbar(body, scroll).flex_1())
            .child(
                div()
                    .flex_none()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::body())
                            .text_color(theme::danger())
                            .children(form.problem.map(|problem| t!(cx, problem))),
                    )
                    .child(
                        button("task-cancel", t!(cx, "action-cancel")).on_click(cx.listener(
                            |this, _, window, cx| {
                                if let Some(view) = this.tasks_view() {
                                    view.form = None;
                                    view.scroll = ScrollHandle::new();
                                }
                                window.focus(&this.focus_handle, cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(primary_button("task-save", t!(cx, "tasks-save")).on_click(
                        cx.listener(|this, _, window, cx| this.save_task_form(window, cx)),
                    )),
            )
            .into_any_element()
    }

    fn render_task_times(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let chips = || div().flex().flex_wrap().items_center().gap(px(6.));
        let mut kinds = chips();
        for (index, (often, key)) in Often::ALL.into_iter().enumerate() {
            kinds = kinds.child(
                chip(("task-often", index), t!(cx, key), form.often == often).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_form(|form| form.often = often, cx);
                    }),
                ),
            );
        }
        let label = |text: String| {
            div()
                .text_size(theme::body())
                .text_color(theme::muted())
                .child(text)
        };
        let time = match form.often {
            Often::Manual => None,
            Often::Hourly => Some(
                chips()
                    .child(label(t!(cx, "tasks-minute")))
                    .child(div().w(px(70.)).child(Input::new(&form.minute))),
            ),
            _ => Some(
                chips()
                    .child(label(t!(cx, "tasks-time")))
                    .child(div().w(px(90.)).child(Input::new(&form.time))),
            ),
        };
        let days = (form.often == Often::Weekly).then(|| {
            let mut days = chips();
            for (index, key) in WEEKDAYS.into_iter().enumerate() {
                let day = index as u32;
                days = days.child(
                    chip(("task-day", index), t!(cx, key), form.days.contains(&day)).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let toggle = |form: &mut Form| {
                                if form.days.contains(&day) {
                                    form.days.retain(|other| *other != day);
                                } else {
                                    form.days.push(day);
                                    form.days.sort_unstable();
                                }
                            };
                            this.change_form(toggle, cx);
                        }),
                    ),
                );
            }
            days
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(kinds)
            .children(days)
            .children(time)
    }

    /// The choices of a setting; the first leaves it to the agent.
    fn render_task_choice(&self, form: &Form, offer: &Offer, cx: &mut Context<Self>) -> Div {
        let agent = form.agent;
        let chosen = form.choices.get(&offer.setting);
        let mut row = div().flex().flex_wrap().gap(px(6.));
        let own = [(None, t!(cx, "chat-model-default"))];
        let others = offer.choices.iter().map(|(value, name)| {
            let label = choice_label(Some(agent), &offer.setting, value, name, cx);
            (Some(value.clone()), label)
        });
        let choices: Vec<_> = own.into_iter().chain(others).collect();
        for (index, (value, label)) in choices.into_iter().enumerate() {
            let setting = offer.setting.clone();
            let id = SharedString::from(format!("task-{setting}-{index}"));
            row = row.child(
                chip(id, label, chosen == value.as_ref()).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let (setting, value) = (setting.clone(), value.clone());
                        let choose = |form: &mut Form| match value {
                            Some(value) => {
                                form.choices.insert(setting, value);
                            }
                            None => {
                                form.choices.remove(&setting);
                            }
                        };
                        this.change_form(choose, cx);
                    },
                )),
            );
        }
        row
    }

    fn render_task_runs(&self, task: &Task, cx: &mut Context<Self>) -> Div {
        let mut list = div().flex().flex_col().gap(px(1.));
        for (index, run) in task.runs.iter().take(RUNS_SHOWN).enumerate() {
            let (state, color) = run_state(run, cx);
            let mut notes = Vec::new();
            match run.planned {
                None => notes.push(t!(cx, "tasks-run-by-hand")),
                Some(planned) if run.started - planned > 60 => {
                    let time = time::clock(planned, cx);
                    notes.push(t!(cx, "tasks-run-late", time = time));
                }
                Some(_) => {}
            }
            if run.missed > 0 {
                notes.push(t!(cx, "tasks-run-missed", count = run.missed));
            }
            let session = task.agent().zip(run.session.clone());
            list = list.child(
                div()
                    .id(("task-past", index))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(theme::small())
                    .text_color(theme::muted())
                    .child(time::full(run.started))
                    .child(div().flex_none().text_color(color).child(state))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::faint())
                            .child(notes.join(" · ")),
                    )
                    .when_some(session, |row, (agent, id)| {
                        row.cursor_pointer()
                            .hover(|style| style.bg(theme::hover()))
                            .child(t!(cx, "tasks-run-open-chat"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_run(agent, &id, window, cx);
                            }))
                    }),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{Often, first_line};
    use crate::schedule::Schedule;

    #[test]
    fn a_schedule_goes_back_into_the_form() {
        let days = |days: &[u32]| {
            Often::of(&Schedule::Day {
                days: days.to_vec(),
                hour: 9,
                minute: 0,
            })
        };
        assert_eq!(days(&[0, 1, 2, 3, 4, 5, 6]), Often::Daily);
        assert_eq!(days(&[0, 1, 2, 3, 4]), Often::Workdays);
        assert_eq!(days(&[1, 2, 3, 4, 5]), Often::Weekly);
        assert_eq!(Often::of(&Schedule::Hour { minute: 1 }), Often::Hourly);
    }

    #[test]
    fn names_a_task_after_its_prompt() {
        assert_eq!(first_line("Tidy up\nand more"), "Tidy up");
        let long = "看".repeat(50);
        assert_eq!(first_line(&long), format!("{}…", "看".repeat(40)));
    }
}
