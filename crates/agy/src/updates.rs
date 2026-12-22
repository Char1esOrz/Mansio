//! Turns the steps of agy's record into what the chat view shows, as ACP updates.

use std::path::Path;

use serde_json::{Value, json};

use crate::cli::letters;
use crate::record::{Call, Partial, Step, Usage, What};

/// Longer results are cut; the chat shows the beginning only.
const MAX_RESULT: usize = 16 * 1024;
/// Larger pictures are left out.
const MAX_IMAGE: u64 = 10 * 1024 * 1024;

/// A command agy runs in the background.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: String,
    title: String,
    call: Option<String>,
    status: &'static str,
    /// Seconds since the epoch.
    started: Option<i64>,
    ended: Option<i64>,
}

impl Task {
    pub fn update(&self) -> Value {
        json!({
            "id": self.id, "kind": "shell", "title": self.title, "toolCallId": self.call,
            "status": self.status,
            "startedAt": self.started.map(|time| time * 1000),
            "endedAt": self.ended.map(|time| time * 1000),
        })
    }
}

struct Open {
    id: String,
    /// The step its result has, if each call has one.
    result_at: u64,
    name: String,
    /// The command it runs or the file it is about.
    about: String,
    /// It has a change to show, which says more than the result.
    has_diff: bool,
}

#[derive(Default)]
pub struct Translator {
    /// The step that comes next.
    pub next: u64,
    /// What was sent of an answer that is still being written.
    sent: Partial,
    open: Vec<Open>,
    pub tasks: Vec<Task>,
    /// Tokens of the whole conversation, and of its last turn.
    total: Usage,
    turn: Usage,
}

impl Translator {
    pub fn step(&mut self, step: &Step) -> Vec<Value> {
        self.next = self.next.max(step.index + 1);
        let message_id = format!("step-{}", step.index);
        let mut updates = Vec::new();
        match &step.what {
            What::User { text, images } => {
                self.open.clear();
                self.sent = Partial::default();
                self.turn = Usage::default();
                let mut push = |content: Value| {
                    updates.push(json!({
                        "sessionUpdate": "user_message_chunk",
                        "messageId": message_id,
                        "content": content,
                        "_meta": {"mansio": {"time": step.time}}
                    }));
                };
                if !text.is_empty() || images.is_empty() {
                    let text = crate::record::without_mode(text);
                    push(json!({"type": "text", "text": text}));
                }
                images
                    .iter()
                    .filter_map(|path| image(path))
                    .for_each(&mut push);
            }
            What::Answer {
                thinking,
                text,
                calls,
                usage,
            } => {
                self.total.add(usage);
                self.turn.add(usage);
                updates.extend(self.partial(&Partial {
                    index: step.index,
                    thinking: thinking.clone(),
                    text: text.clone(),
                }));
                for (number, call) in calls.iter().enumerate() {
                    updates.push(self.call(step.index, number as u64, call));
                }
            }
            What::Result {
                text,
                failed,
                running,
            } => {
                let place = self
                    .open
                    .iter()
                    .position(|open| open.result_at == step.index)
                    .or_else(|| (!self.open.is_empty()).then_some(0));
                let open = place.map(|place| self.open.remove(place));
                if *running {
                    self.begin_task(text, open.as_ref().map(|open| open.id.clone()), step.time);
                }
                if let Some(open) = open.filter(|open| open.name != "update_steps") {
                    let status = if *failed { "failed" } else { "completed" };
                    let mut update = json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": open.id,
                        "status": status
                    });
                    if !open.has_diff || *failed {
                        update["content"] = json!([{
                            "type": "content",
                            "content": {"type": "text", "text": result_text(&open.name, text)}
                        }]);
                    }
                    updates.push(update);
                }
            }
            What::Notice(text) => self.notice(text, step.time),
            What::Error(text) => updates.push(chunk("agent_message_chunk", text, &message_id)),
            What::Other => {}
        }
        updates
    }

    /// What is new in an answer that is being written.
    pub fn partial(&mut self, partial: &Partial) -> Vec<Value> {
        if self.sent.index != partial.index {
            self.sent = Partial {
                index: partial.index,
                ..Partial::default()
            };
        }
        let message_id = format!("step-{}", partial.index);
        let mut updates = Vec::new();
        for (kind, sent, now) in [
            (
                "agent_thought_chunk",
                &mut self.sent.thinking,
                &partial.thinking,
            ),
            ("agent_message_chunk", &mut self.sent.text, &partial.text),
        ] {
            // Something else than a longer text cannot be shown as a chunk.
            if let Some(rest) = now
                .strip_prefix(sent.as_str())
                .filter(|rest| !rest.is_empty())
            {
                updates.push(chunk(kind, rest, &message_id));
                *sent = now.clone();
            }
        }
        updates
    }

    fn call(&mut self, step: u64, number: u64, call: &Call) -> Value {
        let id = format!("step-{step}-{number}");
        let shown = Shown::of(call);
        self.open.push(Open {
            id: id.clone(),
            result_at: step + 1 + number,
            name: call.name.clone(),
            about: match call.args["CommandLine"].as_str() {
                Some(command) => command.to_owned(),
                None => shown.path.clone().unwrap_or_default(),
            },
            has_diff: !shown.diffs.is_empty(),
        });
        if call.name == "update_steps" {
            return plan(&call.args);
        }
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": shown.title,
            "kind": shown.kind,
            "status": "in_progress",
            "rawInput": shown.input,
        });
        if !shown.diffs.is_empty() {
            update["content"] = json!(shown.diffs);
        }
        if let Some(path) = shown.path {
            update["locations"] = json!([{"path": path}]);
        }
        update
    }

    /// The ID of the call that has no result yet and is about `text`, which agy may have
    /// cut short.
    pub fn waiting(&self, text: &str) -> Option<&str> {
        let text = letters(text);
        self.open
            .iter()
            .find(|open| {
                let about = letters(&open.about);
                !text.is_empty() && !about.is_empty() && (about.starts_with(&text) || text == about)
            })
            .map(|open| open.id.as_str())
    }

    /// The tokens used, in the form agy's own server gives them, and those of the whole
    /// conversation.
    pub fn usage(&self) -> Value {
        json!({
            "antigravity": {"turnUsage": {
                "inputTokens": self.turn.input,
                "cachedReadTokens": self.turn.cached,
                "outputTokens": self.turn.output,
            }},
            "mansio": {"total": {
                "input": self.total.input,
                "cached": self.total.cached,
                "output": self.total.output,
            }}
        })
    }

    fn begin_task(&mut self, text: &str, call: Option<String>, time: Option<i64>) {
        let after = |label: &str| {
            text.lines()
                .find_map(|line| line.split_once(label))
                .map(|(_, rest)| rest.trim().to_owned())
        };
        let Some(id) = after("background task with task id: ") else {
            return;
        };
        self.tasks.retain(|task| task.id != id);
        self.tasks.push(Task {
            title: after("Task Description: ").unwrap_or_else(|| id.clone()),
            id,
            call,
            status: "running",
            started: time,
            ended: None,
        });
    }

    fn notice(&mut self, text: &str, time: Option<i64>) {
        let stopped = text.contains("background tasks have been stopped");
        for task in self
            .tasks
            .iter_mut()
            .filter(|task| task.status == "running")
        {
            let ended = text.contains(&format!("Task id \"{}\" finished", task.id));
            if !stopped && !ended {
                continue;
            }
            task.ended = time;
            task.status = if stopped {
                "stopped"
            } else if text.contains("exited with code ") && !text.contains("exited with code 0") {
                "failed"
            } else {
                "completed"
            };
        }
    }

    /// agy says that nothing runs in the background any more.
    pub fn no_tasks(&mut self) {
        for task in self
            .tasks
            .iter_mut()
            .filter(|task| task.status == "running")
        {
            task.status = "completed";
        }
    }

    /// The turn is over: calls without a result will not get one.
    pub fn end_turn(&mut self) -> Vec<Value> {
        self.open
            .drain(..)
            .filter(|open| open.name != "update_steps")
            .map(|open| {
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": open.id,
                    "status": "failed"
                })
            })
            .collect()
    }
}

/// The updates for a whole conversation. It has `count` steps, if that is known; the
/// transcript may have more, from before the user went back.
pub fn history(steps: &[Step], count: Option<u64>) -> (Translator, Vec<Value>) {
    let mut kept: Vec<&Step> = Vec::with_capacity(steps.len());
    for step in steps {
        // A number that was there already: the user went back, and this replaces it. Results
        // can come in another order than their calls.
        while !matches!(step.what, What::Result { .. })
            && kept.last().is_some_and(|last| last.index >= step.index)
        {
            kept.pop();
        }
        kept.push(step);
    }
    if let Some(count) = count {
        kept.retain(|step| step.index < count);
    }
    let mut translator = Translator::default();
    let updates = kept
        .into_iter()
        .flat_map(|step| translator.step(step))
        .collect();
    (translator, updates)
}

fn chunk(kind: &str, text: &str, message_id: &str) -> Value {
    json!({
        "sessionUpdate": kind,
        "messageId": message_id,
        "content": {"type": "text", "text": text}
    })
}

fn image(path: &Path) -> Option<Value> {
    use base64::Engine as _;
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    if std::fs::metadata(path).ok()?.len() > MAX_IMAGE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(json!({
        "type": "image", "mimeType": mime,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes)
    }))
}

/// The plan agy keeps with a tool.
fn plan(args: &Value) -> Value {
    let entries: Vec<Value> = args["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            let status = match step["status"].as_str() {
                Some("done") => "completed",
                Some(status) => status,
                None => "pending",
            };
            Some(json!({"content": step["title"].as_str()?, "status": status}))
        })
        .collect();
    json!({"sessionUpdate": "plan", "entries": entries})
}

/// How the chat shows a tool call. Titles begin with the words that Mansio translates.
pub struct Shown {
    pub title: String,
    pub kind: &'static str,
    pub input: Value,
    pub path: Option<String>,
    diffs: Vec<Value>,
}

impl Shown {
    pub fn of(call: &Call) -> Self {
        let field = |key: &str| call.args[key].as_str().unwrap_or_default();
        let path = Some(field("Path"))
            .filter(|path| !path.is_empty())
            .map(str::to_owned);
        let file = path
            .as_deref()
            .map(|path| {
                Path::new(path)
                    .file_name()
                    .map_or(path.to_owned(), |name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let diff = |old: Option<&str>, new: &str| json!({"type": "diff", "path": path, "oldText": old, "newText": new});
        let mut input = call.args.clone();
        let mut diffs = Vec::new();
        let (title, kind) = match call.name.as_str() {
            "run_command" => {
                let command = field("CommandLine");
                input = json!({"command": command, "description": field("toolSummary")});
                (
                    command.lines().next().unwrap_or_default().to_owned(),
                    "execute",
                )
            }
            "read_file" => (format!("Read {file}"), "read"),
            "write_file" => {
                diffs.push(diff(None, field("Content")));
                input = Value::Null;
                (format!("Write {file}"), "edit")
            }
            "edit_file" => {
                let edits = call.args["Edits"].as_array();
                for edit in edits.map_or(std::slice::from_ref(&call.args), Vec::as_slice) {
                    diffs.push(diff(
                        edit["Target"].as_str(),
                        edit["Replacement"].as_str().unwrap_or_default(),
                    ));
                }
                input = Value::Null;
                (format!("Edit {file}"), "edit")
            }
            "search_web" => (format!("Search {}", field("query")), "search"),
            "invoke_subagent" => {
                let role = match field("Role") {
                    "" => field("TypeName"),
                    role => role,
                };
                (format!("Agent: {role}"), "think")
            }
            "call_mcp_tool" => (
                format!("{}: {}", field("ServerName"), field("ToolName")),
                "other",
            ),
            name => match field("toolSummary") {
                "" => (name.replace('_', " "), "other"),
                summary => (summary.to_owned(), "other"),
            },
        };
        Self {
            title,
            kind,
            input,
            path,
            diffs,
        }
    }
}

fn result_text(name: &str, text: &str) -> String {
    let mut text = text;
    if name == "run_command"
        && let Some(rest) = text.strip_prefix("Command exited with code 0.")
    {
        let rest = rest.trim_start();
        text = match rest.strip_prefix("Command output:\n") {
            Some(output) => output,
            None if rest.starts_with("No output from the command") => "",
            None => rest,
        };
    }
    if text.len() <= MAX_RESULT {
        return text.to_owned();
    }
    let end = (0..=MAX_RESULT)
        .rfind(|&at| text.is_char_boundary(at))
        .unwrap_or(0);
    format!("{}\n…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(index: u64, what: What) -> Step {
        Step {
            index,
            time: Some(100),
            what,
        }
    }

    fn user(index: u64, text: &str) -> Step {
        step(
            index,
            What::User {
                text: text.into(),
                images: Vec::new(),
            },
        )
    }

    fn answer(index: u64, text: &str, calls: Vec<Call>) -> Step {
        step(
            index,
            What::Answer {
                thinking: String::new(),
                text: text.into(),
                calls,
                usage: Default::default(),
            },
        )
    }

    fn call(name: &str, args: Value) -> Call {
        Call {
            name: name.into(),
            args,
        }
    }

    fn result(index: u64, text: &str) -> Step {
        step(
            index,
            What::Result {
                text: text.into(),
                failed: false,
                running: false,
            },
        )
    }

    #[test]
    fn an_answer_is_sent_once_however_it_arrives() {
        let mut translator = Translator::default();
        let written = |text: &str| Partial {
            index: 1,
            thinking: "Hm".into(),
            text: text.into(),
        };
        let first = translator.partial(&written("Hel"));
        assert_eq!(first[0]["sessionUpdate"], "agent_thought_chunk");
        assert_eq!(first[1]["content"]["text"], "Hel");
        assert_eq!(
            translator.partial(&written("Hello"))[0]["content"]["text"],
            "lo"
        );
        assert!(translator.partial(&written("Hello")).is_empty());
        let end = translator.step(&answer(1, "Hello.", Vec::new()));
        assert_eq!(end.len(), 1);
        assert_eq!(end[0]["content"]["text"], ".");
        assert_eq!(end[0]["messageId"], "step-1");
        assert_eq!(translator.next, 2);
    }

    #[test]
    fn results_find_their_calls() {
        let mut translator = Translator::default();
        let calls = vec![
            call(
                "run_command",
                json!({"CommandLine": "echo hi\nls", "toolSummary": "Say hi"}),
            ),
            call(
                "edit_file",
                json!({"Path": "/w/a.rs", "Edits": [
                {"Target": "a", "Replacement": "b"}, {"Target": "c", "Replacement": "d"}]}),
            ),
        ];
        let begun = translator.step(&answer(1, "", calls));
        assert_eq!(begun[0]["title"], "echo hi");
        assert_eq!(begun[0]["rawInput"]["command"], "echo hi\nls");
        assert_eq!(begun[1]["title"], "Edit a.rs");
        assert_eq!(begun[1]["content"].as_array().unwrap().len(), 2);
        assert_eq!(translator.waiting("/w/a.rs"), Some("step-1-1"));
        assert_eq!(translator.waiting("echo hi"), Some("step-1-0"));
        assert_eq!(translator.waiting("rm -r build"), None);
        // The second ends first.
        let edited = translator.step(&result(3, "Made 2 replacements"));
        assert_eq!(edited[0]["toolCallId"], "step-1-1");
        assert!(edited[0].get("content").is_none(), "the change stays");
        let ran = translator.step(&result(
            2,
            "Command exited with code 0.\n\nCommand output:\nhi",
        ));
        assert_eq!(ran[0]["toolCallId"], "step-1-0");
        assert_eq!(ran[0]["content"][0]["content"]["text"], "hi");
        assert!(translator.end_turn().is_empty());
    }

    #[test]
    fn the_plan_is_not_a_tool_call() {
        let mut translator = Translator::default();
        let args = json!({"steps": [{"title": "Look", "status": "done"}, {"title": "Fix", "status": "in_progress"}]});
        let updates = translator.step(&answer(1, "", vec![call("update_steps", args)]));
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0]["entries"][0]["status"], "completed");
        assert!(translator.step(&result(2, "OK")).is_empty());
    }

    #[test]
    fn background_commands_begin_and_end() {
        let mut translator = Translator::default();
        let args = json!({"CommandLine": "sleep 25"});
        translator.step(&answer(5, "", vec![call("run_command", args)]));
        translator.step(&step(6, What::Result {
            text: "Tool is running as a background task with task id: c1/task-6\nTask Description: sleep 25".into(),
            failed: false,
            running: true,
        }));
        let task = translator.tasks[0].update();
        assert_eq!(
            (&task["id"], &task["status"]),
            (&json!("c1/task-6"), &json!("running"))
        );
        assert_eq!(task["toolCallId"], "step-5-0");
        assert_eq!(task["startedAt"], 100_000);
        translator.step(&step(
            8,
            What::Notice(
                "content=Task id \"c1/task-6\" finished with result:\nCommand exited with code 2."
                    .into(),
            ),
        ));
        assert_eq!(translator.tasks[0].update()["status"], "failed");
    }

    #[test]
    fn a_conversation_that_went_back_shows_what_is_left() {
        let steps = [
            user(0, "one"),
            answer(1, "1", Vec::new()),
            user(2, "two"),
            answer(3, "2", Vec::new()),
            user(2, "three"),
            answer(3, "3", Vec::new()),
        ];
        let texts = |updates: Vec<Value>| -> Vec<String> {
            updates
                .iter()
                .map(|update| update["content"]["text"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(texts(history(&steps, None).1), ["one", "1", "three", "3"]);
        // The user has just gone back once more.
        let (translator, updates) = history(&steps, Some(2));
        assert_eq!(texts(updates), ["one", "1"]);
        assert_eq!(translator.next, 2);
    }
}
