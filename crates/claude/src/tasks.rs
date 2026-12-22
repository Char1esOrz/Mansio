//! What a session's `claude` runs in the background: shell commands and subagents.

use serde_json::{Value, json};

/// Finished tasks kept in the list.
const MAX_FINISHED: usize = 20;
/// Bytes kept of what a subagent said.
const MAX_LOG: usize = 64 * 1024;

#[derive(Debug, Default)]
struct Task {
    id: String,
    kind: &'static str,
    title: String,
    tool_call: Option<String>,
    /// `None` while it runs.
    ended: Option<(&'static str, Option<i64>)>,
    started_at: Option<i64>,
    /// What a subagent said and did, or a finished command's output.
    log: String,
}

#[derive(Debug, Default)]
pub struct Tasks(Vec<Task>);

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn ending(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("completed"),
        "failed" | "error" => Some("failed"),
        "killed" | "stopped" | "cancelled" => Some("stopped"),
        _ => None,
    }
}

impl Tasks {
    /// Takes over a `system` message; whether it changed anything.
    pub fn system(&mut self, message: &Value) -> bool {
        match text(message, "subtype") {
            // All that run now.
            "background_tasks_changed" => {
                let running: Vec<&Value> = message
                    .get("tasks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .collect();
                for task in &running {
                    self.add(task);
                }
                for task in &mut self.0 {
                    let listed = running
                        .iter()
                        .any(|other| text(other, "task_id") == task.id);
                    if !listed && task.ended.is_none() {
                        task.ended = Some(("completed", None));
                    }
                }
                self.trim();
                true
            }
            "task_started" if message.get("is_backgrounded") == Some(&json!(true)) => {
                self.add(message);
                true
            }
            "task_updated" => {
                let patch = message.get("patch").unwrap_or(&Value::Null);
                let ended_at = patch.get("end_time").and_then(Value::as_i64);
                match (self.find(message), ending(text(patch, "status"))) {
                    (Some(task), Some(status)) => {
                        task.ended = Some((status, ended_at));
                        true
                    }
                    _ => false,
                }
            }
            "task_notification" => {
                let summary = text(message, "summary").to_owned();
                match (self.find(message), ending(text(message, "status"))) {
                    (Some(task), Some(status)) => {
                        let ended_at = task.ended.and_then(|(_, at)| at);
                        task.ended = Some((status, ended_at));
                        // Its report, unless its last message was the same.
                        if task.kind == "agent" && !task.log.trim_end().ends_with(summary.trim()) {
                            task.write(&summary);
                        }
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn find(&mut self, message: &Value) -> Option<&mut Task> {
        let id = text(message, "task_id");
        self.0.iter_mut().find(|task| task.id == id)
    }

    fn add(&mut self, message: &Value) {
        let index = match self.0.iter().position(|t| t.id == text(message, "task_id")) {
            Some(index) => index,
            None => {
                self.0.push(Task {
                    id: text(message, "task_id").to_owned(),
                    ..Task::default()
                });
                self.0.len() - 1
            }
        };
        let task = &mut self.0[index];
        task.kind = match text(message, "task_type") {
            "local_bash" => "shell",
            "local_agent" => "agent",
            _ => "other",
        };
        if !text(message, "description").is_empty() {
            task.title = text(message, "description").to_owned();
        }
        let tool_call = message.get("tool_use_id").and_then(Value::as_str);
        task.tool_call = tool_call.map(str::to_owned).or(task.tool_call.take());
        let started = message.get("start_time").and_then(Value::as_i64);
        task.started_at = started.or(task.started_at);
    }

    fn trim(&mut self) {
        let finished = self.0.iter().filter(|task| task.ended.is_some()).count();
        let mut extra = finished.saturating_sub(MAX_FINISHED);
        self.0.retain(|task| {
            let drop = extra > 0 && task.ended.is_some();
            extra -= usize::from(drop);
            !drop
        });
    }

    /// A message of the subagent that the tool call `parent` started.
    pub fn nested(&mut self, parent: &str, content: &Value) {
        let Some(task) = self
            .0
            .iter_mut()
            .find(|task| task.tool_call.as_deref() == Some(parent))
        else {
            return;
        };
        for block in content["content"].as_array().into_iter().flatten() {
            match text(block, "type") {
                "text" => task.write(text(block, "text")),
                "tool_use" => {
                    let (title, _) =
                        crate::translate::describe(text(block, "name"), &block["input"]);
                    task.write(&format!("• {title}"));
                }
                _ => {}
            }
        }
    }

    /// Keeps a finished command's output, which `claude` forgets.
    pub fn keep_output(&mut self, id: &str, output: &str) {
        if let Some(task) = self.0.iter_mut().find(|task| task.id == id) {
            task.log = output.to_owned();
        }
    }

    /// What is known here of a task's output, if `claude` need not be asked.
    pub fn output(&self, id: &str) -> Option<String> {
        self.0
            .iter()
            .find(|task| task.id == id)
            .filter(|task| task.kind == "agent" || !task.log.is_empty())
            .map(|task| task.log.clone())
    }

    pub fn update(&self) -> Value {
        let tasks: Vec<Value> = self
            .0
            .iter()
            .map(|task| {
                json!({
                    "id": task.id,
                    "kind": task.kind,
                    "title": task.title,
                    "toolCallId": task.tool_call,
                    "status": task.ended.map_or("running", |(status, _)| status),
                    "startedAt": task.started_at,
                    "endedAt": task.ended.and_then(|(_, at)| at),
                })
            })
            .collect();
        json!({"sessionUpdate": "background_tasks", "tasks": tasks})
    }
}

impl Task {
    fn write(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.log.push_str(text);
        self.log.push('\n');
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

    fn system(tasks: &mut Tasks, message: Value) {
        assert!(tasks.system(&message), "{message}");
    }

    #[test]
    fn follows_a_command_and_a_subagent() {
        let mut tasks = Tasks::default();
        let shell = json!({"task_id": "b1", "task_type": "local_bash",
            "description": "Wait", "start_time": 1000});
        let agent = json!({"task_id": "a1", "task_type": "local_agent",
            "description": "Look around", "start_time": 2000});
        system(
            &mut tasks,
            json!({"subtype": "background_tasks_changed", "tasks": [shell]}),
        );
        system(
            &mut tasks,
            json!({"subtype": "task_started", "is_backgrounded": true, "task_id": "b1",
                "tool_use_id": "t1", "task_type": "local_bash", "description": "Wait"}),
        );
        system(
            &mut tasks,
            json!({"subtype": "background_tasks_changed", "tasks": [shell, agent]}),
        );
        system(
            &mut tasks,
            json!({"subtype": "task_started", "is_backgrounded": true, "task_id": "a1",
                "tool_use_id": "t2", "task_type": "local_agent", "description": "Look around"}),
        );
        tasks.nested(
            "t2",
            &json!({"content": [{"type": "text", "text": "Found it"}]}),
        );
        system(
            &mut tasks,
            json!({"subtype": "task_updated", "task_id": "a1",
                "patch": {"status": "completed", "end_time": 5000}}),
        );
        system(
            &mut tasks,
            json!({"subtype": "task_notification", "task_id": "a1", "status": "completed",
                "summary": "Found it"}),
        );
        system(
            &mut tasks,
            json!({"subtype": "background_tasks_changed", "tasks": [shell]}),
        );
        system(
            &mut tasks,
            json!({"subtype": "task_updated", "task_id": "b1",
                "patch": {"status": "killed", "end_time": 6000}}),
        );
        let update = tasks.update();
        let listed = &update["tasks"];
        assert_eq!(listed[0]["toolCallId"], "t1");
        assert_eq!(listed[0]["startedAt"], 1000);
        assert_eq!(listed[0]["status"], "stopped");
        assert_eq!(listed[1]["kind"], "agent");
        assert_eq!(listed[1]["status"], "completed");
        assert_eq!(listed[1]["endedAt"], 5000);
        assert_eq!(tasks.output("a1").as_deref(), Some("Found it\n"));
        // A command's output is `claude`'s to tell, until it is kept here.
        assert_eq!(tasks.output("b1"), None);
        tasks.keep_output("b1", "tick\n");
        assert_eq!(tasks.output("b1").as_deref(), Some("tick\n"));
        // One in the foreground is part of the turn.
        assert!(!tasks.system(&json!({"subtype": "task_started", "task_id": "f"})));
    }
}
