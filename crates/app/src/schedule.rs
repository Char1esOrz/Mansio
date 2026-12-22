//! Scheduled tasks: what an agent is to do, when, and how that went.
//!
//! Tasks run in Mansio, so only while it is open and the Mac is awake. A time that was
//! missed is made up for once, for the last one missed, if that was within a week. See
//! [`crate::scheduled`] for how they are started and shown.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mansio_agents::AgentKind;
use serde::{Deserialize, Serialize};

use crate::time;

/// A missed time is made up for within this many seconds.
const CATCH_UP: i64 = 7 * 86_400;
/// How many runs of a task are remembered.
const MAX_RUNS: usize = 30;

/// When a task runs, in local time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "every", rename_all = "lowercase")]
pub enum Schedule {
    /// Only when the user says so.
    Manual,
    Hour {
        minute: u32,
    },
    /// On some days of the week, Monday being 0.
    Day {
        days: Vec<u32>,
        hour: u32,
        minute: u32,
    },
}

impl Schedule {
    /// The time on a day, counted in days from 1970-01-01.
    fn on(&self, day: i64) -> Option<i64> {
        match self {
            Self::Day { days, hour, minute } => days
                .contains(&(time::weekday(day) as u32))
                .then(|| time::at(day, *hour, *minute)),
            _ => None,
        }
    }

    /// The last time that was due at `now`.
    pub fn last(&self, now: i64) -> Option<i64> {
        match self {
            Self::Manual => None,
            Self::Hour { minute } => {
                let time = time::hour_start(now) + i64::from(*minute) * 60;
                Some(if time > now { time - 3600 } else { time })
            }
            Self::Day { .. } => {
                let today = time::local_day(now);
                (0..=7)
                    .filter_map(|back| self.on(today - back))
                    .find(|time| *time <= now)
            }
        }
    }

    /// The first time after `now`.
    pub fn next(&self, now: i64) -> Option<i64> {
        match self {
            Self::Manual => None,
            Self::Hour { .. } => self.last(now).map(|last| last + 3600),
            Self::Day { .. } => {
                let today = time::local_day(now);
                (0..=7)
                    .filter_map(|ahead| self.on(today + ahead))
                    .find(|time| *time > now)
            }
        }
    }
}

/// Why a task did not run when it was due.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Skip {
    /// The run before was still at work.
    StillRunning,
    NoFolder,
    NoAgent,
}

impl Skip {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::StillRunning => "tasks-skip-running",
            Self::NoFolder => "tasks-skip-folder",
            Self::NoAgent => "tasks-skip-agent",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    /// When it was due; `None` if the user started it.
    pub planned: Option<i64>,
    pub started: i64,
    pub ended: Option<i64>,
    /// The agent stopped before it was done.
    pub failed: bool,
    pub session: Option<String>,
    /// How many times before this one were missed.
    pub missed: u32,
    pub skipped: Option<Skip>,
}

impl Run {
    /// Whether it has not come to an end.
    pub fn is_open(&self) -> bool {
        self.ended.is_none() && self.skipped.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub agent: String,
    pub cwd: PathBuf,
    /// Model, effort and mode, by setting; what is not there is left to the agent.
    #[serde(default)]
    pub choices: BTreeMap<String, String>,
    pub schedule: Schedule,
    #[serde(default)]
    pub enabled: bool,
    /// Times until then have been dealt with.
    #[serde(default)]
    pub seen_until: i64,
    /// The newest first.
    #[serde(default)]
    pub runs: Vec<Run>,
}

/// A time that has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Due {
    pub planned: i64,
    /// How many times before it were missed as well.
    pub missed: u32,
}

impl Task {
    pub fn agent(&self) -> Option<AgentKind> {
        AgentKind::from_id(&self.agent)
    }

    /// Whether it runs by itself.
    pub fn is_timed(&self) -> bool {
        self.enabled && self.schedule != Schedule::Manual
    }

    pub fn due(&self, now: i64) -> Option<Due> {
        if !self.is_timed() {
            return None;
        }
        let planned = self.schedule.last(now)?;
        if planned <= self.seen_until || now - planned > CATCH_UP {
            return None;
        }
        let from = self.seen_until.max(planned - CATCH_UP);
        let earlier =
            std::iter::successors(self.schedule.next(from), |time| self.schedule.next(*time));
        let missed = earlier.take_while(|time| *time < planned).count() as u32;
        Some(Due { planned, missed })
    }

    pub fn add_run(&mut self, run: Run) {
        self.runs.insert(0, run);
        self.runs.truncate(MAX_RUNS);
    }
}

/// "9:05", "09.05", "0905" or "9" as hour and minute.
pub fn parse_time(text: &str) -> Option<(u32, u32)> {
    let text = text.trim().replace(['：', '.', '。'], ":");
    let (hour, minute) = match text.split_once(':') {
        Some((hour, minute)) => (hour.trim(), minute.trim()),
        None if text.len() > 2 => text.split_at_checked(text.len() - 2)?,
        None => (text.as_str(), "0"),
    };
    let number = |digits: &str, below: u32| {
        let fits = matches!(digits.len(), 1..=2) && digits.bytes().all(|b| b.is_ascii_digit());
        fits.then(|| digits.parse::<u32>().ok())?
            .filter(|number| *number < below)
    };
    Some((number(hour, 24)?, number(minute, 60)?))
}

fn file(folder: &Path) -> PathBuf {
    folder.join("scheduled.json")
}

pub fn load(folder: &Path) -> Vec<Task> {
    let path = file(folder);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    // One that cannot be read does not take the others with it.
    let read = |value| serde_json::from_value::<Task>(value).map_err(|error| error.to_string());
    let tasks = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes)
        .map_err(|error| error.to_string())
        .map(|tasks| tasks.into_iter().map(read).collect::<Vec<_>>());
    let is_bad = match &tasks {
        Ok(tasks) => tasks.iter().any(Result::is_err),
        Err(_) => true,
    };
    if is_bad {
        // The next change writes the file again: keep what is there now.
        let kept = path.with_extension("json.bad");
        log::warn!("unreadable scheduled tasks, kept as {}", kept.display());
        let _ = std::fs::write(kept, &bytes);
    }
    tasks.unwrap_or_default().into_iter().flatten().collect()
}

pub fn save(folder: &Path, tasks: &[Task]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let path = file(folder);
    let partial = path.with_extension("json.tmp");
    std::fs::write(&partial, serde_json::to_vec_pretty(tasks)?)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::{Due, Run, Schedule, Task, load, parse_time, save};
    use crate::time;

    const DAY: i64 = 86_400;

    /// Tuesday 2026-12-22, at a local time.
    fn tuesday(hour: u32, minute: u32) -> i64 {
        time::at(20_809, hour, minute)
    }

    fn daily(days: &[u32], hour: u32, minute: u32) -> Schedule {
        Schedule::Day {
            days: days.to_vec(),
            hour,
            minute,
        }
    }

    fn task(schedule: Schedule, seen_until: i64) -> Task {
        Task {
            id: "t".into(),
            name: "Morning".into(),
            prompt: "Look at the open issues".into(),
            agent: "claude".into(),
            cwd: "/".into(),
            choices: Default::default(),
            schedule,
            enabled: true,
            seen_until,
            runs: Vec::new(),
        }
    }

    #[test]
    fn finds_the_times_around_now() {
        assert_eq!(time::civil(20_809), (2026, 12, 22));
        let all = daily(&[0, 1, 2, 3, 4, 5, 6], 9, 30);
        assert_eq!(all.last(tuesday(9, 30)), Some(tuesday(9, 30)));
        assert_eq!(all.last(tuesday(9, 29)), Some(tuesday(9, 30) - DAY));
        assert_eq!(all.next(tuesday(9, 30)), Some(tuesday(9, 30) + DAY));
        assert_eq!(all.next(tuesday(8, 0)), Some(tuesday(9, 30)));
        // Mondays only.
        let monday = daily(&[0], 9, 30);
        assert_eq!(monday.last(tuesday(8, 0)), Some(tuesday(9, 30) - DAY));
        assert_eq!(monday.next(tuesday(8, 0)), Some(tuesday(9, 30) + 6 * DAY));
        // The same day a week later.
        let own = daily(&[1], 9, 30);
        assert_eq!(own.next(tuesday(9, 30)), Some(tuesday(9, 30) + 7 * DAY));
        assert_eq!(own.last(tuesday(9, 0)), Some(tuesday(9, 30) - 7 * DAY));
        let hourly = Schedule::Hour { minute: 15 };
        assert_eq!(hourly.last(tuesday(9, 14)), Some(tuesday(8, 15)));
        assert_eq!(hourly.next(tuesday(9, 15)), Some(tuesday(10, 15)));
        assert_eq!(daily(&[], 9, 30).next(tuesday(8, 0)), None);
        assert_eq!(Schedule::Manual.last(tuesday(8, 0)), None);
    }

    #[test]
    fn makes_up_for_missed_times_once() {
        let all = [0, 1, 2, 3, 4, 5, 6];
        let due = |seen, now| task(daily(&all, 9, 0), seen).due(now);
        assert_eq!(due(tuesday(8, 0), tuesday(8, 59)), None);
        let first = Due {
            planned: tuesday(9, 0),
            missed: 0,
        };
        assert_eq!(due(tuesday(8, 0), tuesday(9, 0)), Some(first));
        assert_eq!(due(tuesday(8, 0), tuesday(20, 0)), Some(first));
        assert_eq!(due(tuesday(9, 0), tuesday(20, 0)), None);
        // Closed over three days: the last one is made up for, not all of them.
        let late = due(tuesday(9, 0) - 3 * DAY, tuesday(20, 0)).unwrap();
        assert_eq!((late.planned, late.missed), (tuesday(9, 0), 2));
        // Closed for a year.
        assert_eq!(due(0, tuesday(20, 0)).unwrap().missed, 6);
        let off = Task {
            enabled: false,
            ..task(daily(&all, 9, 0), 0)
        };
        assert_eq!(off.due(tuesday(20, 0)), None);
    }

    #[test]
    fn reads_times_as_people_write_them() {
        for (text, time) in [
            ("9:05", Some((9, 5))),
            ("09：05", Some((9, 5))),
            ("0905", Some((9, 5))),
            ("905", Some((9, 5))),
            (" 9 ", Some((9, 0))),
            ("23.59", Some((23, 59))),
            ("24:00", None),
            ("9:60", None),
            ("9:", None),
            ("", None),
            ("早上", None),
            ("12345", None),
        ] {
            assert_eq!(parse_time(text), time, "{text}");
        }
    }

    #[test]
    fn keeps_tasks_that_can_be_read() {
        let folder = std::env::temp_dir().join(format!("mansio-tasks-{}", uuid::Uuid::new_v4()));
        let mut one = task(Schedule::Hour { minute: 5 }, 7);
        for started in 0..40 {
            one.add_run(Run {
                started,
                ..Default::default()
            });
        }
        assert_eq!((one.runs.len(), one.runs[0].started), (30, 39));
        save(&folder, std::slice::from_ref(&one)).unwrap();
        assert_eq!(load(&folder), std::slice::from_ref(&one));

        let text = std::fs::read_to_string(folder.join("scheduled.json")).unwrap();
        let broken = text.replacen('[', "[{\"id\": 5},", 1);
        std::fs::write(folder.join("scheduled.json"), &broken).unwrap();
        assert_eq!(load(&folder), [one]);
        let kept = std::fs::read_to_string(folder.join("scheduled.json.bad")).unwrap();
        assert_eq!(kept, broken);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
