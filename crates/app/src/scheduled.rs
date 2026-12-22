//! Runs scheduled tasks (see [`crate::schedule`]), each run in a chat of its own.

use std::collections::BTreeMap;

use gpui_kit::*;
use mansio_agents::{AgentKind, SessionSummary};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, ns_string};
use serde::{Deserialize, Serialize};

use crate::chat_view::TurnResult;
use crate::l10n::t;
use crate::schedule::{self, Due, Run, Skip, Task};
use crate::settings;
use crate::workspace::{Workspace, now_secs};

/// How often it is looked at whether a task is due, in seconds. The clock is compared each
/// time, as timers stand still while the Mac sleeps.
const LOOK_EVERY: i64 = 5;
/// After a gap this long, Mansio was just opened or the Mac woke up, in seconds.
const AWAY: i64 = 60;
/// How long the network then gets to come back, in seconds.
const SETTLE: i64 = 20;

/// Which run a tab is for: the task, and when it started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunKey {
    task: String,
    started: i64,
}

pub(crate) struct Scheduled {
    pub tasks: Vec<Task>,
    looked_at: i64,
    wait_until: i64,
    activity: Option<Activity>,
}

/// Has the system leave Mansio's timers alone while there are tasks to run, and keep the Mac
/// awake if the user wants that. It may still be put to sleep, or its lid closed.
struct Activity {
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    keeps_awake: bool,
}

impl Activity {
    fn begin(keeps_awake: bool) -> Self {
        let options = if keeps_awake {
            NSActivityOptions::UserInitiated
        } else {
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
        };
        let token = NSProcessInfo::processInfo()
            .beginActivityWithOptions_reason(options, ns_string!("Scheduled tasks"));
        Self { token, keeps_awake }
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: the token is what `beginActivity` returned, and is given back once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.token) };
    }
}

impl Scheduled {
    pub fn load() -> Self {
        Self {
            tasks: schedule::load(&settings::data_dir()),
            looked_at: 0,
            wait_until: 0,
            activity: None,
        }
    }

    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    fn run_mut(&mut self, key: &RunKey) -> Option<&mut Run> {
        self.tasks
            .iter_mut()
            .find(|task| task.id == key.task)?
            .runs
            .iter_mut()
            .find(|run| run.started == key.started && run.skipped.is_none())
    }

    fn is_open(&self, key: &RunKey) -> bool {
        self.task(&key.task).is_some_and(|task| {
            let mut runs = task.runs.iter();
            runs.any(|run| run.started == key.started && run.is_open())
        })
    }

    /// Calls the sessions of the tasks what the tasks are called.
    pub fn name_sessions(&self, sessions: &mut [SessionSummary]) {
        let names: BTreeMap<(&str, &str), &str> = self
            .tasks
            .iter()
            .flat_map(|task| task.runs.iter().map(move |run| (task, run)))
            .filter_map(|(task, run)| {
                let id = run.session.as_deref()?;
                Some(((task.agent.as_str(), id), task.name.as_str()))
            })
            .collect();
        for session in sessions {
            if let Some(name) = names.get(&(session.agent.id(), session.id.as_str())) {
                session.title = (*name).to_owned();
            }
        }
    }
}

impl Workspace {
    /// Changes the scheduled tasks and writes them to disk.
    pub(crate) fn change_tasks(
        &mut self,
        change: impl FnOnce(&mut Vec<Task>),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.scheduled.tasks);
        self.save_tasks(cx);
    }

    fn save_tasks(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = schedule::save(&settings::data_dir(), &self.scheduled.tasks) {
            let text = t!(cx, "tasks-not-saved", error = error.to_string());
            self.show_notice(text, true, cx);
        }
        self.keep_awake_for_tasks(cx);
        cx.notify();
    }

    /// After the tasks or the setting changed.
    pub(crate) fn keep_awake_for_tasks(&mut self, cx: &App) {
        let wanted = (self.scheduled.tasks.iter().any(Task::is_timed))
            .then(|| settings::get(cx).keep_awake_for_tasks);
        let activity = &mut self.scheduled.activity;
        if activity.as_ref().map(|activity| activity.keeps_awake) != wanted {
            *activity = wanted.map(Activity::begin);
        }
    }

    /// Ends the runs that did not outlive Mansio's last end. Those that wait for a usage
    /// limit go on in the tabs just restored.
    pub(crate) fn take_up_runs(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for task in &mut self.scheduled.tasks {
            for run in task.runs.iter_mut().filter(|run| run.is_open()) {
                let goes_on = self.tabs.iter().any(|tab| {
                    tab.wait.is_some_and(|wait| wait.continues)
                        && (tab.run.as_ref())
                            .is_some_and(|key| key.task == task.id && key.started == run.started)
                });
                if !goes_on {
                    run.failed = true;
                    run.ended = Some(run.started);
                    changed = true;
                }
            }
        }
        if changed {
            self.save_tasks(cx);
        }
        self.keep_awake_for_tasks(cx);
    }

    /// Starts the tasks whose time has come, one at a time.
    pub(crate) fn run_due_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = now_secs();
        let since = now - self.scheduled.looked_at;
        if (0..LOOK_EVERY).contains(&since) {
            return;
        }
        self.scheduled.looked_at = now;
        self.end_broken_runs(cx);
        if !(0..=AWAY).contains(&since) {
            self.scheduled.wait_until = now + SETTLE;
        }
        if now < self.scheduled.wait_until || self.installed.is_none() {
            return;
        }
        let due = self
            .scheduled
            .tasks
            .iter()
            .find_map(|task| Some((task.id.clone(), task.due(now)?)));
        if let Some((id, due)) = due {
            self.run_task(&id, due, window, cx);
        }
    }

    fn run_task(&mut self, id: &str, due: Due, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.scheduled.tasks.iter_mut().find(|task| task.id == id) else {
            return;
        };
        task.seen_until = due.planned;
        let run = Run {
            planned: Some(due.planned),
            started: now_secs(),
            missed: due.missed,
            ..Default::default()
        };
        let task = task.clone();
        match self.can_run(&task) {
            Ok(agent) => {
                let index = self.start_run(&task, agent, run, window, cx);
                let title = t!(cx, "notify-task-title", name = task.name);
                self.notify(index, title, cx);
                // With nothing on screen it can as well be shown.
                if self.active.is_none() && self.overlay.is_none() {
                    self.activate(index, window, cx);
                }
            }
            Err(skip) => {
                let run = Run {
                    skipped: Some(skip),
                    ended: Some(run.started),
                    ..run
                };
                let add = |tasks: &mut Vec<Task>| {
                    if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                        task.add_run(run);
                    }
                };
                self.change_tasks(add, cx);
            }
        }
    }

    /// Runs a task because the user wants it now, and shows it.
    pub(crate) fn run_task_now(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.scheduled.task(id).cloned() else {
            return;
        };
        let index = match self.can_run(&task) {
            Ok(agent) => {
                let run = Run {
                    started: now_secs(),
                    ..Default::default()
                };
                self.start_run(&task, agent, run, window, cx)
            }
            // Show the run there is.
            Err(Skip::StillRunning) => match self.running_tab(&task.id) {
                Some(index) => index,
                None => return,
            },
            Err(skip) => return self.show_notice(t!(cx, skip.label_key()), true, cx),
        };
        self.activate(index, window, cx);
    }

    /// The agent to run a task with, or why it cannot be run.
    fn can_run(&self, task: &Task) -> Result<AgentKind, Skip> {
        let agent = task
            .agent()
            .filter(|agent| agent.acp_program().is_some() && self.is_installed(*agent))
            .ok_or(Skip::NoAgent)?;
        if !task.cwd.is_dir() {
            Err(Skip::NoFolder)
        } else if self.running_tab(&task.id).is_some() {
            Err(Skip::StillRunning)
        } else {
            Ok(agent)
        }
    }

    /// The tab in which a task runs.
    fn running_tab(&self, task: &str) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            let key = tab.run.as_ref().filter(|key| key.task == task);
            key.is_some_and(|key| self.scheduled.is_open(key))
        })
    }

    /// Opens a tab for a run without showing it.
    fn start_run(
        &mut self,
        task: &Task,
        agent: AgentKind,
        run: Run,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        self.close_earlier_runs(&task.id, cx);
        let index = self.push_tab(agent, task.cwd.clone(), None, task.name.clone());
        let tab = &mut self.tabs[index];
        tab.as_chat = Some(true);
        tab.choices = task.choices.clone();
        tab.first_message = Some(task.prompt.clone());
        tab.run = Some(RunKey {
            task: task.id.clone(),
            started: run.started,
        });
        let add = |tasks: &mut Vec<Task>| {
            if let Some(task) = tasks.iter_mut().find(|other| other.id == task.id) {
                task.add_run(run);
            }
        };
        self.change_tasks(add, cx);
        self.start_tab(index, Vec::new(), window, cx);
        self.save_tabs(cx);
        index
    }

    /// Closes the tabs of a task's runs that are over, so that they do not pile up. The
    /// conversations stay in the list. A tab the user looks at or has written in stays too.
    fn close_earlier_runs(&mut self, task: &str, cx: &mut Context<Self>) {
        for index in (0..self.tabs.len()).rev() {
            let tab = &self.tabs[index];
            let is_over = tab.run.as_ref().is_some_and(|key| {
                key.task == task && !self.scheduled.is_open(key) && !tab.is_in_turn()
            });
            if is_over && tab.draft.trim().is_empty() && !self.is_shown(index) {
                self.forget_tab(index, cx);
                if let Some(active) = self.active.as_mut().filter(|active| **active > index) {
                    *active -= 1;
                }
            }
        }
    }

    /// The agent opened a session for the run in a tab.
    pub(crate) fn run_has_session(&mut self, index: usize, id: &str, cx: &mut Context<Self>) {
        let Some(key) = self.tabs[index].run.clone() else {
            return;
        };
        if let Some(run) = self.scheduled.run_mut(&key)
            && run.session.as_deref() != Some(id)
        {
            run.session = Some(id.to_owned());
            self.save_tasks(cx);
        }
    }

    /// The agent finished a message in a tab.
    pub(crate) fn run_turn_ended(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        let (Some(key), Some(chat)) = (tab.run.clone(), &tab.chat) else {
            return;
        };
        match chat.read(cx).last_turn() {
            // It may go on when the limit is reset.
            TurnResult::Limited => {}
            result => self.run_ended(&key, result == TurnResult::Failed, cx),
        }
    }

    /// The tab of a run is gone, or used for something else.
    pub(crate) fn end_open_run(&mut self, key: &RunKey, cx: &mut Context<Self>) {
        if self.scheduled.is_open(key) {
            self.run_ended(key, true, cx);
        }
    }

    fn run_ended(&mut self, key: &RunKey, failed: bool, cx: &mut Context<Self>) {
        if let Some(run) = self.scheduled.run_mut(key) {
            run.ended = Some(now_secs());
            run.failed = failed;
            self.save_tasks(cx);
        }
    }

    /// The user goes on with the conversation of a run that is over: the tab is theirs now.
    pub(crate) fn run_was_continued(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        if (tab.run.as_ref()).is_some_and(|key| !self.scheduled.is_open(key)) {
            tab.run = None;
        }
    }

    /// Remembers what the agent in a tab offers in its pickers.
    pub(crate) fn learn_offers(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &self.tabs[index];
        let Some(chat) = &tab.chat else {
            return;
        };
        let (agent, offers) = (tab.agent.id(), chat.read(cx).offers());
        if !offers.is_empty() && settings::get(cx).offered.get(agent) != Some(&offers) {
            settings::update(cx, |settings| {
                settings.offered.insert(agent.to_owned(), offers);
            });
        }
    }

    /// Ends the runs whose agent did not start, or stopped.
    fn end_broken_runs(&mut self, cx: &mut Context<Self>) {
        let broken: Vec<RunKey> = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.chat
                    .as_ref()
                    .is_some_and(|chat| chat.read(cx).is_broken())
            })
            .filter_map(|tab| tab.run.clone())
            .filter(|key| self.scheduled.is_open(key))
            .collect();
        for key in broken {
            self.run_ended(&key, true, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use mansio_agents::{AgentKind, SessionSummary};

    use super::{RunKey, Scheduled};
    use crate::schedule::{Run, Schedule, Skip, Task};

    fn scheduled(runs: Vec<Run>) -> Scheduled {
        Scheduled {
            tasks: vec![Task {
                id: "t".into(),
                name: "Morning".into(),
                prompt: "Look at the open issues".into(),
                agent: "claude".into(),
                cwd: "/".into(),
                choices: Default::default(),
                schedule: Schedule::Manual,
                enabled: false,
                seen_until: 0,
                runs,
            }],
            looked_at: 0,
            wait_until: 0,
            activity: None,
        }
    }

    #[test]
    fn finds_the_run_of_a_tab() {
        let run = |started, ended, skipped| Run {
            started,
            ended,
            skipped,
            ..Default::default()
        };
        let mut scheduled = scheduled(vec![
            run(30, Some(30), Some(Skip::StillRunning)),
            run(20, None, None),
            run(10, Some(15), None),
        ]);
        let key = |started| RunKey {
            task: "t".into(),
            started,
        };
        assert!(scheduled.is_open(&key(20)));
        assert!(!scheduled.is_open(&key(10)));
        assert!(!scheduled.is_open(&key(30)));
        assert!(scheduled.run_mut(&key(30)).is_none());
        scheduled.run_mut(&key(20)).unwrap().ended = Some(25);
        assert!(!scheduled.is_open(&key(20)));
    }

    #[test]
    fn sessions_are_called_like_their_task() {
        let scheduled = scheduled(vec![Run {
            session: Some("a".into()),
            ..Default::default()
        }]);
        let session = |agent, id: &str| SessionSummary {
            agent,
            id: id.into(),
            title: "Look at the open issues".into(),
            cwd: None,
            updated: 0,
            path: None,
            run_state: None,
            desktop_app: false,
        };
        let mut sessions = [
            session(AgentKind::Claude, "a"),
            session(AgentKind::Codex, "a"),
            session(AgentKind::Claude, "b"),
        ];
        scheduled.name_sessions(&mut sessions);
        let titles = sessions.map(|session| session.title == "Morning");
        assert_eq!(titles, [true, false, false]);
    }
}
