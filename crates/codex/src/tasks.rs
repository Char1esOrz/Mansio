//! Commands that `codex` leaves running while it goes on.

use serde_json::{Value, json};

use crate::translate::{text, unwrapped};

/// Finished commands kept in the list.
const MAX_FINISHED: usize = 20;
/// Bytes of output kept.
const MAX_LOG: usize = 64 * 1024;

#[derive(Debug)]
struct Task {
    item: String,
    process: String,
    title: String,
    started_at: i64,
    /// The model went on without waiting for it.
    background: bool,
    stopping: bool,
    /// How and when it ended.
    ended: Option<(&'static str, i64)>,
    log: String,
}

#[derive(Debug, Default)]
pub struct Tasks(Vec<Task>);

impl Tasks {
    /// Follows a notification about the conversation at the time `now`, in Unix
    /// milliseconds; whether the background tasks changed.
    pub fn event(&mut self, method: &str, params: &Value, now: i64) -> bool {
        let item = params.get("item").unwrap_or(&Value::Null);
        match (method, text(item, "type")) {
            ("item/started", "commandExecution") => {
                self.0.push(Task {
                    item: text(item, "id").to_owned(),
                    process: text(item, "processId").to_owned(),
                    title: unwrapped(item),
                    started_at: now,
                    background: false,
                    stopping: false,
                    ended: None,
                    log: String::new(),
                });
                false
            }
            ("item/completed", "commandExecution") => self.ended(item, now),
            // The model speaks again only once it has the results of its calls: a command
            // still running has moved to the background.
            ("item/started", "agentMessage" | "reasoning" | "plan") | ("turn/completed", _) => {
                let mut changed = false;
                for task in &mut self.0 {
                    if task.ended.is_none() && !task.background {
                        task.background = true;
                        changed = true;
                    }
                }
                changed
            }
            ("item/commandExecution/outputDelta", _) => {
                let id = text(params, "itemId");
                if let Some(task) = self.0.iter_mut().find(|task| task.item == id) {
                    task.write(text(params, "delta"));
                }
                false
            }
            _ => false,
        }
    }

    fn ended(&mut self, item: &Value, now: i64) -> bool {
        let id = text(item, "id");
        let Some(index) = self.0.iter().position(|task| task.item == id) else {
            return false;
        };
        if !self.0[index].background {
            self.0.remove(index);
            return false;
        }
        let task = &mut self.0[index];
        let status = match text(item, "status") {
            _ if task.stopping => "stopped",
            "completed" => "completed",
            _ => "failed",
        };
        task.ended = Some((status, now));
        let output = text(item, "aggregatedOutput");
        if !output.is_empty() {
            task.log.clear();
            task.write(output);
        }
        let finished = self.0.iter().filter(|task| task.ended.is_some()).count();
        if finished > MAX_FINISHED
            && let Some(oldest) = self.0.iter().position(|task| task.ended.is_some())
        {
            self.0.remove(oldest);
        }
        true
    }

    pub fn output(&self, id: &str) -> Option<String> {
        self.0
            .iter()
            .find(|task| task.item == id)
            .map(|task| task.log.clone())
    }

    /// Notes that the user ends the command; returns the process to end.
    pub fn stop(&mut self, id: &str) -> Option<String> {
        let task = self
            .0
            .iter_mut()
            .find(|task| task.item == id && task.ended.is_none())?;
        task.stopping = true;
        Some(task.process.clone())
    }

    pub fn update(&self) -> Value {
        let tasks: Vec<Value> = self
            .0
            .iter()
            .filter(|task| task.background)
            .map(|task| {
                json!({
                    "id": task.item,
                    "kind": "shell",
                    "title": task.title,
                    "toolCallId": task.item,
                    "status": task.ended.map_or("running", |(status, _)| status),
                    "startedAt": task.started_at,
                    "endedAt": task.ended.map(|(_, at)| at),
                })
            })
            .collect();
        json!({"sessionUpdate": "background_tasks", "tasks": tasks})
    }
}

impl Task {
    fn write(&mut self, text: &str) {
        self.log.push_str(text);
        if self.log.len() > MAX_LOG {
            let mut start = self.log.len() - MAX_LOG;
            while !self.log.is_char_boundary(start) {
                start += 1;
            }
            self.log.drain(..start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: &str, status: &str, output: Value) -> Value {
        json!({"item": {"type": "commandExecution", "id": id, "processId": "7",
            "status": status, "command": "sleep 9", "commandActions": [],
            "aggregatedOutput": output}})
    }

    #[test]
    fn a_command_the_model_does_not_wait_for() {
        let mut tasks = Tasks::default();
        let running = |id| command(id, "inProgress", Value::Null);
        // Waited for: never in the background.
        assert!(!tasks.event("item/started", &running("a"), 1));
        assert!(!tasks.event("item/completed", &command("a", "completed", json!("x")), 2));
        assert!(!tasks.event("item/started", &running("b"), 3));
        let speaks = json!({"item": {"type": "agentMessage", "id": "m"}});
        assert!(tasks.event("item/started", &speaks, 4));
        assert!(!tasks.event("turn/completed", &json!({}), 5));
        let delta = json!({"itemId": "b", "delta": "tick\n"});
        tasks.event("item/commandExecution/outputDelta", &delta, 6);
        assert_eq!(tasks.output("b").as_deref(), Some("tick\n"));
        assert_eq!(tasks.update()["tasks"][0]["status"], "running");
        assert_eq!(tasks.stop("b").as_deref(), Some("7"));
        assert!(tasks.event("item/completed", &command("b", "failed", Value::Null), 9));
        let update = tasks.update();
        assert_eq!(update["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(update["tasks"][0]["status"], "stopped");
        assert_eq!(update["tasks"][0]["endedAt"], 9);
        assert_eq!(tasks.stop("b"), None);
    }
}
