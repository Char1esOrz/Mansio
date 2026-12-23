//! How much of an account's limits is used, as the agents' own programs tell it.
//!
//! Each program is asked in the way it offers for that: `claude` in the structured mode of
//! the Claude desktop app (`get_usage`), `codex app-server` with
//! `account/rateLimits/read`, and `agy --no-server usage --json`. No message goes to a model, so asking
//! uses nothing up, and each program signs in by itself: Mansio neither sees a credential
//! nor calls a vendor's server. pi has no limits of its own.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::AgentKind;
use crate::util::parse_timestamp;

/// The agents that can be asked.
pub const AGENTS: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity];

const TIMEOUT: Duration = Duration::from_secs(30);
/// For a program to end by itself after its answer.
const ENDING: Duration = Duration::from_secs(3);
const STDERR_LINES: usize = 3;

const HOUR: u32 = 60;
const WEEK: u32 = 7 * 24 * HOUR;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Limits {
    /// `max`, `free`, …
    pub plan: Option<String>,
    /// Models that share limits. The first is the main one.
    pub groups: Vec<Group>,
}

impl Limits {
    /// Whether a limit that `model` counts towards is used up at `now`, and when all of those
    /// are reset, if that is known.
    pub fn used_up(&self, model: &str, now: i64) -> Option<Option<i64>> {
        let letters = |text: &str| -> String {
            let text = text.to_lowercase();
            text.chars().filter(|c| c.is_alphanumeric()).collect()
        };
        let model = letters(model);
        let is_about = |name: &str| {
            let name = letters(name);
            !model.is_empty()
                && !name.is_empty()
                && (model.contains(&name) || name.contains(&model))
        };
        // Antigravity's second group is for the models that are not Google's.
        let own = self.groups.iter().skip(1).find(|group| {
            if group.id == "3p" {
                !model.is_empty() && !model.starts_with("gemini")
            } else {
                group.name.as_deref().is_some_and(is_about)
            }
        });
        let full: Vec<&Window> = own
            .or(self.groups.first())?
            .windows
            .iter()
            .filter(|window| window.used >= 99.5 && window.resets_at.is_none_or(|at| at > now))
            .filter(|window| window.model.as_deref().is_none_or(is_about))
            .collect();
        if full.is_empty() {
            return None;
        }
        let known: Option<Vec<i64>> = full.iter().map(|window| window.resets_at).collect();
        Some(known.and_then(|times| times.into_iter().max()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// Empty for the main group.
    pub id: String,
    pub name: Option<String>,
    /// The shortest first.
    pub windows: Vec<Window>,
}

/// A stretch of time with a limit.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub minutes: u32,
    /// The only model it is about.
    pub model: Option<String>,
    /// In percent.
    pub used: f32,
    /// Seconds since the epoch.
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Nobody is signed in, or the account has no such limits, as with an API key.
    Unavailable,
    Failed(String),
}

/// What to run to ask an agent.
#[derive(Clone, Debug)]
pub struct Query {
    pub agent: AgentKind,
    pub program: String,
    pub env: Vec<(String, String)>,
    /// Outside any project, whose settings the program would read.
    pub directory: PathBuf,
}

impl Query {
    /// Asks and waits for the answer.
    pub fn run(&self) -> Result<Limits, Error> {
        match self.agent {
            AgentKind::Claude => {
                let args = [
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--input-format",
                    "stream-json",
                    // Nothing of the user's has to start for this.
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--settings",
                    r#"{"disableAllHooks":true}"#,
                ];
                let request = |id: &str, request: Value| json!({"type": "control_request", "request_id": id, "request": request});
                let messages = [
                    request("start", json!({"subtype": "initialize"})),
                    request(
                        "usage",
                        json!({"subtype": "get_usage", "skip_behaviors": true}),
                    ),
                ];
                let answer = self.converse(&args, &messages, |message| {
                    message["type"] == "control_response"
                        && message["response"]["request_id"] == "usage"
                })?;
                claude(&answer["response"])
            }
            AgentKind::Codex => {
                let messages = [
                    json!({
                        "id": 1,
                        "method": "initialize",
                        "params": {"clientInfo": {
                            "name": "mansio",
                            "title": "Mansio",
                            "version": env!("CARGO_PKG_VERSION"),
                        }},
                    }),
                    json!({"method": "initialized"}),
                    json!({"id": 2, "method": "account/rateLimits/read"}),
                ];
                let answer =
                    self.converse(&["app-server"], &messages, |message| message["id"] == 2)?;
                codex(&answer)
            }
            // A long-lived agy process may still have the previous login's quota.
            // Read the current login independently of any shared language server.
            AgentKind::Antigravity => {
                antigravity(&self.output(&["--no-server", "usage", "--json"])?)
            }
            AgentKind::Pi | AgentKind::Shell => Err(Error::Unavailable),
        }
    }

    fn start(&self, args: &[&str]) -> Result<Running, Error> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut child = Command::new(shell)
            // Through the login shell, as chats are: that is where a proxy may be set.
            .args(["-l", "-c", "exec \"$0\" \"$@\""])
            .arg(&self.program)
            .args(args)
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .env_remove("CLAUDECODE")
            .current_dir(&self.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::Failed(error.to_string()))?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        Ok(Running {
            child,
            stdout: lines(stdout),
            stderr: lines(stderr),
            deadline: Instant::now() + TIMEOUT,
        })
    }

    /// Sends messages, one a line, and returns the first answer that is `wanted`.
    fn converse(
        &self,
        args: &[&str],
        messages: &[Value],
        wanted: impl Fn(&Value) -> bool,
    ) -> Result<Value, Error> {
        let mut running = self.start(args)?;
        let mut stdin = running.child.stdin.take().expect("piped stdin");
        let text: String = messages
            .iter()
            .map(|message| format!("{message}\n"))
            .collect();
        // A program that ended says why on its standard error.
        let _ = stdin.write_all(text.as_bytes());
        let _ = stdin.flush();
        loop {
            let line = running.next_line()?;
            let Some(line) = line else {
                return Err(running.failure());
            };
            if let Ok(message) = serde_json::from_str::<Value>(&line)
                && wanted(&message)
            {
                drop(stdin);
                running.end();
                return Ok(message);
            }
        }
    }

    /// The JSON document a program prints before it ends.
    fn output(&self, args: &[&str]) -> Result<Value, Error> {
        let mut running = self.start(args)?;
        drop(running.child.stdin.take());
        let mut text = String::new();
        while let Some(line) = running.next_line()? {
            // Whatever the user's shell files print comes first.
            if !text.is_empty() || line.starts_with('{') {
                text.push_str(&line);
                text.push('\n');
            }
        }
        match serde_json::from_str(&text) {
            Ok(value) => {
                running.end();
                Ok(value)
            }
            Err(_) => Err(running.failure()),
        }
    }
}

struct Running {
    child: Child,
    stdout: mpsc::Receiver<String>,
    stderr: mpsc::Receiver<String>,
    deadline: Instant,
}

impl Running {
    /// The next line of its output, or `None` after the last.
    fn next_line(&self) -> Result<Option<String>, Error> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.stdout.recv_timeout(left) {
            Ok(line) => Ok(Some(line)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(Error::Failed(format!("no answer in {TIMEOUT:?}")))
            }
        }
    }

    /// Lets it end by itself.
    fn end(&mut self) {
        let start = Instant::now();
        while start.elapsed() < ENDING {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What it said before it ended without an answer.
    fn failure(&mut self) -> Error {
        let mut last = VecDeque::new();
        while let Ok(line) = self.stderr.recv_timeout(Duration::from_secs(1)) {
            if !line.trim().is_empty() {
                last.push_back(line);
            }
            if last.len() > STDERR_LINES {
                last.pop_front();
            }
        }
        self.end();
        Error::Failed(if last.is_empty() {
            match self.child.try_wait() {
                Ok(Some(status)) => status.to_string(),
                _ => "no answer".to_owned(),
            }
        } else {
            last.make_contiguous().join("\n")
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn lines(pipe: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn percent(value: &Value) -> Option<f32> {
    Some(value.as_f64()?.clamp(0., 100.) as f32)
}

/// Sorts the windows and leaves out groups without any.
fn finish(plan: Option<String>, mut groups: Vec<Group>) -> Result<Limits, Error> {
    groups.retain(|group| !group.windows.is_empty());
    for group in &mut groups {
        group
            .windows
            .sort_by_key(|window| (window.model.is_some(), window.minutes));
    }
    if groups.is_empty() {
        return Err(Error::Unavailable);
    }
    Ok(Limits { plan, groups })
}

/// The answer to `get_usage`.
fn claude(response: &Value) -> Result<Limits, Error> {
    if response["subtype"] != "success" {
        let error = text(&response["error"]).unwrap_or_else(|| "no usage".to_owned());
        return Err(Error::Failed(error));
    }
    let answer = &response["response"];
    let limits = &answer["rate_limits"];
    if limits.is_null() {
        // Without a subscription there are none; with one, they could not be had just now.
        return Err(if answer["rate_limits_available"] == true {
            Error::Failed("no answer about the limits".to_owned())
        } else {
            Error::Unavailable
        });
    }
    let window = |minutes: u32, model: Option<String>, used: &Value, resets_at: &Value| {
        Some(Window {
            minutes,
            model,
            used: percent(used)?,
            resets_at: resets_at.as_str().and_then(parse_timestamp),
        })
    };
    let mut windows: Vec<Window> = limits["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|limit| {
            let (minutes, model) = match limit["kind"].as_str()? {
                "session" => (5 * HOUR, None),
                "weekly_all" => (WEEK, None),
                // Of no use without the name of the model.
                "weekly_scoped" => (WEEK, Some(text(&limit["scope"]["model"]["display_name"])?)),
                _ => return None,
            };
            window(minutes, model, &limit["percent"], &limit["resets_at"])
        })
        .collect();
    if windows.is_empty() {
        for (key, minutes) in [("five_hour", 5 * HOUR), ("seven_day", WEEK)] {
            let limit = &limits[key];
            windows.extend(window(
                minutes,
                None,
                &limit["utilization"],
                &limit["resets_at"],
            ));
        }
    }
    finish(
        text(&answer["subscription_type"]),
        vec![Group {
            windows,
            ..Group::default()
        }],
    )
}

/// The answer to `account/rateLimits/read`.
fn codex(answer: &Value) -> Result<Limits, Error> {
    if let Some(message) = answer["error"]["message"].as_str() {
        // "codex account …" when nobody is signed in, "chatgpt …" with an API key.
        return Err(if message.contains("authentication required") {
            Error::Unavailable
        } else {
            Error::Failed(message.to_owned())
        });
    }
    let main = &answer["result"]["rateLimits"];
    let group = |limits: &Value, id: String| Group {
        id,
        name: text(&limits["limitName"]),
        windows: ["primary", "secondary"]
            .into_iter()
            .filter_map(|key| {
                let window = &limits[key];
                Some(Window {
                    minutes: window["windowDurationMins"].as_u64()?.try_into().ok()?,
                    model: None,
                    used: percent(&window["usedPercent"])?,
                    resets_at: window["resetsAt"].as_i64(),
                })
            })
            .collect(),
    };
    let mut groups = vec![group(main, String::new())];
    let others = answer["result"]["rateLimitsByLimitId"].as_object();
    for (id, limits) in others.into_iter().flatten() {
        if main["limitId"].as_str() != Some(id) {
            groups.push(group(limits, id.clone()));
        }
    }
    finish(text(&main["planType"]), groups)
}

/// What `agy usage --json` prints. It tells what is left.
fn antigravity(output: &Value) -> Result<Limits, Error> {
    let Some(groups) = output["command"]["data"]["groups"].as_array() else {
        let said = text(&output["error"]).or_else(|| text(&output["response"]));
        return Err(Error::Failed(said.unwrap_or_else(|| "no usage".to_owned())));
    };
    let groups = groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            let buckets = group["buckets"].as_array().map_or(&[][..], Vec::as_slice);
            // `gemini-5h`, `3p-weekly`
            let id = buckets
                .first()
                .and_then(|bucket| bucket["id"].as_str()?.rsplit_once('-'))
                .map_or_else(|| index.to_string(), |(id, _)| id.to_owned());
            Group {
                id: if index == 0 { String::new() } else { id },
                name: text(&group["name"]),
                windows: buckets
                    .iter()
                    .filter_map(|bucket| {
                        Some(Window {
                            minutes: window_minutes(bucket["window"].as_str()?)?,
                            model: None,
                            used: 100.
                                - percent(&json!(bucket["remaining_fraction"].as_f64()? * 100.))?,
                            resets_at: bucket["reset_time"].as_str().and_then(parse_timestamp),
                        })
                    })
                    .collect(),
            }
        })
        .collect();
    finish(None, groups)
}

/// `5h`, `weekly`, …
fn window_minutes(name: &str) -> Option<u32> {
    match name {
        "daily" => return Some(24 * HOUR),
        "weekly" => return Some(WEEK),
        "monthly" => return Some(30 * 24 * HOUR),
        _ => {}
    }
    let (number, unit) = name.split_at_checked(name.len().checked_sub(1)?)?;
    let unit = match unit {
        "m" => 1,
        "h" => HOUR,
        "d" => 24 * HOUR,
        _ => return None,
    };
    number.parse::<u32>().ok()?.checked_mul(unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(minutes: u32, used: f32, resets_at: Option<i64>) -> Window {
        Window {
            minutes,
            model: None,
            used,
            resets_at,
        }
    }

    #[test]
    fn knows_what_is_used_up_for_a_model() {
        let limits = Limits {
            plan: None,
            groups: vec![
                Group {
                    windows: vec![
                        window(300, 100., Some(50)),
                        window(WEEK, 100., Some(90)),
                        Window {
                            model: Some("Opus".to_owned()),
                            ..window(WEEK, 100., Some(200))
                        },
                    ],
                    ..Group::default()
                },
                Group {
                    id: "3p".to_owned(),
                    name: Some("Claude and GPT models".to_owned()),
                    windows: vec![window(300, 20., None)],
                },
            ],
        };
        assert_eq!(limits.used_up("Gemini Neon", 10), Some(Some(90)));
        assert_eq!(limits.used_up("Gemini Neon", 90), None);
        assert_eq!(limits.used_up("Claude Opus 5.5", 10), None);
        let main = Limits {
            groups: limits.groups[..1].to_vec(),
            ..limits
        };
        assert_eq!(main.used_up("opus", 10), Some(Some(200)));
        assert_eq!(main.used_up("Haiku 5.5", 10), Some(Some(90)));
        assert_eq!(main.used_up("", 10), Some(Some(90)));
    }

    #[test]
    fn reads_claude() {
        let limit = |kind: &str, percent: u32, scope: Value| {
            json!({
                "kind": kind, "percent": percent, "scope": scope,
                "resets_at": "2026-12-22T03:30:00+00:00"
            })
        };
        let answer = json!({
            "subtype": "success",
            "response": {
                "subscription_type": "max",
                "rate_limits_available": true,
                "rate_limits": {
                    "five_hour": {"utilization": 70, "resets_at": "2026-12-22T03:30:00+00:00"},
                    "seven_day": {"utilization": 46, "resets_at": null},
                    "limits": [
                        limit("weekly_scoped", 25, json!({"model": {"display_name": "Fable"}})),
                        limit("weekly_scoped", 1, json!({"model": null})),
                        limit("weekly_all", 46, Value::Null),
                        limit("session", 70, Value::Null),
                        limit("something_new", 3, Value::Null),
                    ]
                }
            }
        });
        let limits = claude(&answer).unwrap();
        assert_eq!(limits.plan.as_deref(), Some("max"));
        let reset = Some(1_797_910_200);
        assert_eq!(
            limits.groups[0].windows,
            [
                window(300, 70., reset),
                window(10080, 46., reset),
                Window {
                    model: Some("Fable".to_owned()),
                    ..window(10080, 25., reset)
                },
            ]
        );

        // Versions without the list.
        let mut old = answer.clone();
        old["response"]["rate_limits"]["limits"] = Value::Null;
        assert_eq!(
            claude(&old).unwrap().groups[0].windows,
            [window(300, 70., reset), window(10080, 46., None)]
        );

        let without = json!({
            "subtype": "success",
            "response": {"rate_limits_available": false, "rate_limits": null}
        });
        assert_eq!(claude(&without), Err(Error::Unavailable));
        let unknown = json!({"subtype": "error", "error": "unknown request"});
        assert_eq!(
            claude(&unknown),
            Err(Error::Failed("unknown request".to_owned()))
        );
    }

    #[test]
    fn reads_codex() {
        let window_of = |minutes: u32, used: u32| {
            json!({
                "usedPercent": used, "windowDurationMins": minutes, "resetsAt": 1_799_060_709
            })
        };
        let main = json!({
            "limitId": "codex", "limitName": null, "planType": "plus",
            "primary": window_of(300, 12), "secondary": window_of(10080, 90)
        });
        let answer = json!({"id": 2, "result": {
            "rateLimits": main,
            "rateLimitsByLimitId": {
                "codex": main,
                "codex_other": {
                    "limitId": "codex_other", "limitName": "Other",
                    "primary": window_of(300, 1), "secondary": null
                }
            }
        }});
        let limits = codex(&answer).unwrap();
        assert_eq!(limits.plan.as_deref(), Some("plus"));
        let reset = Some(1_799_060_709);
        assert_eq!(limits.groups.len(), 2);
        assert_eq!(
            limits.groups[0].windows,
            [window(300, 12., reset), window(10080, 90., reset)]
        );
        assert_eq!(limits.groups[1].id, "codex_other");
        assert_eq!(limits.groups[1].name.as_deref(), Some("Other"));

        let signed_out = json!({"id": 2, "error": {
            "code": -32600,
            "message": "codex account authentication required to read rate limits"
        }});
        assert_eq!(codex(&signed_out), Err(Error::Unavailable));
    }

    #[test]
    fn reads_antigravity() {
        let output = json!({"command": {"name": "usage", "data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.75,
                 "reset_time": "2026-12-22T03:30:00Z"},
                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.5}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1}
            ]},
            {"name": "Empty", "buckets": []}
        ]}}});
        let limits = antigravity(&output).unwrap();
        assert_eq!(limits.groups.len(), 2);
        assert_eq!(limits.groups[0].id, "");
        assert_eq!(
            limits.groups[0].windows,
            [
                window(300, 50., None),
                window(10080, 25., Some(1_797_910_200))
            ]
        );
        assert_eq!(limits.groups[1].id, "3p");
        assert_eq!(limits.groups[1].windows, [window(300, 0., None)]);

        let failed = json!({"status": "ERROR", "error": "not signed in"});
        assert_eq!(
            antigravity(&failed),
            Err(Error::Failed("not signed in".to_owned()))
        );
    }

    #[test]
    fn window_names() {
        assert_eq!(window_minutes("5h"), Some(300));
        assert_eq!(window_minutes("30d"), Some(43200));
        assert_eq!(window_minutes("weekly"), Some(10080));
        assert_eq!(window_minutes("soon"), None);
        assert_eq!(window_minutes(""), None);
        assert_eq!(window_minutes("每周"), None);
    }

    #[test]
    fn agy_reads_the_current_login_again_after_a_switch() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("mansio-quota-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("agy");
        std::fs::write(&program, r#"#!/bin/sh
test "$*" = "--no-server usage --json" || exit 1
printf '{"command":{"data":{"groups":[{"buckets":[{"id":"g-5h","window":"5h","remaining_fraction":%s}]}]}}}\n' "$(cat active)"
"#).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let query = Query {
            agent: AgentKind::Antigravity,
            program: program.to_string_lossy().into_owned(),
            env: Vec::new(),
            directory: dir.clone(),
        };
        for (active, used) in [("0.25", 75.), ("0.90", 10.)] {
            std::fs::write(dir.join("active"), active).unwrap();
            assert_eq!(query.run().unwrap().groups[0].windows[0].used, used);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Asks a script that behaves like the program.
    #[test]
    fn asks_a_program() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory =
            std::env::temp_dir().join(format!("mansio-limits-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let ask = |agent: AgentKind, script: &str| {
            let program = directory.join(agent.id());
            std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Query {
                agent,
                program: program.to_string_lossy().into_owned(),
                env: Vec::new(),
                directory: directory.clone(),
            }
            .run()
        };
        let codex = ask(
            AgentKind::Codex,
            r#"read a; read b; read c; echo noise; echo '{"id":1,"result":{}}'
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":7,"windowDurationMins":300}}}}'
cat >/dev/null"#,
        );
        assert_eq!(codex.unwrap().groups[0].windows, [window(300, 7., None)]);
        let agy = ask(
            AgentKind::Antigravity,
            r#"printf 'hello\n{\n"command":{"data":{"groups":[{"buckets":[\n'
echo '{"id":"g-5h","window":"5h","remaining_fraction":0.25}]}]}}}'"#,
        );
        assert_eq!(agy.unwrap().groups[0].windows, [window(300, 75., None)]);
        let broken = ask(AgentKind::Claude, "echo 'unknown option' >&2; exit 2");
        assert_eq!(broken, Err(Error::Failed("unknown option".to_owned())));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
