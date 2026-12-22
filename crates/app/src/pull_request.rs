//! The pull request of the branch checked out in the project, read with the user's own
//! GitHub CLI (`gh pr view`). Mansio never sees its token, and only reads: opening a pull
//! request or fixing a check is left to the agent.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

const FIELDS: &str = "number,title,url,state,isDraft,reviewDecision,statusCheckRollup";
/// How long `gh` may take, network included.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Longer review comments are cut.
const MAX_COMMENT: usize = 4000;
/// More failing checks or comments than this are not listed one by one.
const MAX_LISTED: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckState {
    Passed,
    Failed,
    Running,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub name: String,
    pub state: CheckState,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    pub draft: bool,
    /// `APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED` or empty.
    pub review: String,
    pub checks: Vec<Check>,
    /// Review comments nobody has resolved.
    pub threads: Vec<Thread>,
}

/// A conversation on a line of the pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Thread {
    pub path: String,
    pub line: Option<u64>,
    /// Who wrote, and what.
    pub comments: Vec<(String, String)>,
}

impl PullRequest {
    pub fn count(&self, state: CheckState) -> usize {
        self.checks
            .iter()
            .filter(|check| check.state == state)
            .count()
    }

    /// The open review comments, for a message to the agent.
    pub fn open_comments(&self) -> String {
        self.threads
            .iter()
            .map(|thread| {
                let place = match thread.line {
                    Some(line) => format!("{}:{line}", thread.path),
                    None => thread.path.clone(),
                };
                let comments: String = thread
                    .comments
                    .iter()
                    .map(|(author, text)| {
                        // Quoted, so that where a comment ends is plain to see.
                        let text = text.trim().replace("\r\n", "\n").replace('\n', "\n> ");
                        format!("\n> {author}: {text}")
                    })
                    .collect();
                format!("{place}{comments}")
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The failing checks, one line each, for a message to the agent.
    pub fn failures(&self) -> String {
        self.checks
            .iter()
            .filter(|check| check.state == CheckState::Failed)
            .take(MAX_LISTED)
            .map(|check| match &check.url {
                Some(url) => format!("- {}: {url}", check.name),
                None => format!("- {}", check.name),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What is known about the branch's pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    Found(PullRequest),
    /// The repository is on GitHub, but the branch has no pull request.
    None,
    /// No GitHub remote, no `gh`, not signed in, or no network.
    Unavailable,
}

/// Asks `gh` for the pull request of the branch checked out in `root`.
pub(crate) fn look_up(root: &Path) -> Lookup {
    let script =
        format!("exec env GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1 gh pr view --json {FIELDS}");
    let Some(answer) = crate::shell::ask(&script, false, Some(root), TIMEOUT) else {
        return Lookup::Unavailable;
    };
    if answer.status.success() {
        let Some(mut pull) = parse(&answer.stdout) else {
            return Lookup::Unavailable;
        };
        if pull.state == "OPEN" {
            pull.threads = open_threads(root, &pull).unwrap_or_default();
        }
        return Lookup::Found(pull);
    }
    if answer.stderr.contains("no pull requests found") {
        Lookup::None
    } else {
        Lookup::Unavailable
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    number: u64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<Entry>>,
}

/// A check run (`name`, `status`, `conclusion`) or a commit status (`context`, `state`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: Option<String>,
    context: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    details_url: Option<String>,
    target_url: Option<String>,
}

/// Reads `gh`'s answer: one line of JSON, after anything the user's shell profile printed.
fn parse(output: &str) -> Option<PullRequest> {
    let reply: Reply = output
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())?;
    let checks = reply
        .status_check_rollup
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let result = match (entry.status.as_deref(), &entry.conclusion, &entry.state) {
                (Some("COMPLETED"), Some(conclusion), _) => conclusion.as_str(),
                (Some(_), _, _) => "PENDING",
                (None, _, Some(state)) => state.as_str(),
                _ => return None,
            };
            Some(Check {
                name: entry.name.or(entry.context)?,
                state: match result {
                    "SUCCESS" | "NEUTRAL" | "SKIPPED" => CheckState::Passed,
                    "PENDING" | "EXPECTED" => CheckState::Running,
                    _ => CheckState::Failed,
                },
                url: entry
                    .details_url
                    .or(entry.target_url)
                    .filter(|url| !url.is_empty()),
            })
        })
        .collect();
    Some(PullRequest {
        number: reply.number,
        title: reply.title,
        url: reply.url,
        state: reply.state,
        draft: reply.is_draft,
        review: reply.review_decision.unwrap_or_default(),
        checks,
        threads: Vec::new(),
    })
}

/// The host, owner and repository of a pull request's address, if they are safe to put in
/// a command.
fn repository(url: &str) -> Option<[&str; 3]> {
    let mut parts = url.strip_prefix("https://")?.split('/');
    let names = [parts.next()?, parts.next()?, parts.next()?];
    names
        .iter()
        .all(|name| {
            !name.is_empty()
                && !name.starts_with('-')
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || "-_.".contains(ch))
        })
        .then_some(names)
}

fn open_threads(root: &Path, pull: &PullRequest) -> Option<Vec<Thread>> {
    let [host, owner, name] = repository(&pull.url)?;
    let query = "query($owner: String!, $name: String!, $number: Int!) { \
        repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
        reviewThreads(last: 100) { nodes { isResolved path line \
        comments(first: 20) { nodes { author { login } body } } } } } } }";
    let script = format!(
        "exec env GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1 gh api graphql --hostname {host} \
         -f owner={owner} -f name={name} -F number={} -f query='{query}'",
        pull.number
    );
    let answer = crate::shell::ask(&script, false, Some(root), TIMEOUT)?;
    answer
        .status
        .success()
        .then(|| parse_threads(&answer.stdout))?
}

fn parse_threads(output: &str) -> Option<Vec<Thread>> {
    let reply: serde_json::Value = output
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())?;
    let nodes = reply
        .pointer("/data/repository/pullRequest/reviewThreads/nodes")?
        .as_array()?;
    let threads = nodes
        .iter()
        .filter(|thread| thread["isResolved"] == false)
        .filter_map(|thread| {
            let comments: Vec<_> = thread
                .pointer("/comments/nodes")?
                .as_array()?
                .iter()
                .filter_map(|comment| {
                    let author = comment
                        .pointer("/author/login")
                        .and_then(|name| name.as_str());
                    let text: String = comment["body"]
                        .as_str()?
                        .chars()
                        .take(MAX_COMMENT)
                        .collect();
                    Some((author.unwrap_or("ghost").to_owned(), text))
                })
                .collect();
            Some(Thread {
                path: thread["path"].as_str()?.to_owned(),
                line: thread["line"].as_u64(),
                comments,
            })
        })
        .take(MAX_LISTED)
        .collect();
    Some(threads)
}

#[cfg(test)]
mod tests {
    use super::{CheckState, parse, parse_threads, repository};

    #[test]
    fn reads_open_review_comments() {
        let output = concat!(
            r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":["#,
            r#"{"isResolved":true,"path":"a.rs","line":1,"comments":{"nodes":[]}},"#,
            r#"{"isResolved":false,"path":"b.rs","line":7,"comments":{"nodes":["#,
            r#"{"author":{"login":"ann"},"body":"Two\nlines"},{"author":null,"body":"Yes"}]}},"#,
            r#"{"isResolved":false,"path":"c.rs","line":null,"comments":{"nodes":[]}}]}}}}}"#,
        );
        let mut pull = parse(r#"{"number":1,"title":"","url":"","state":"OPEN"}"#).unwrap();
        pull.threads = parse_threads(output).unwrap();
        assert_eq!(
            pull.open_comments(),
            "b.rs:7\n> ann: Two\n> lines\n> ghost: Yes\n\nc.rs"
        );
    }

    #[test]
    fn takes_only_plain_names_from_the_address() {
        assert_eq!(
            repository("https://github.com/a-b/c.d/pull/7"),
            Some(["github.com", "a-b", "c.d"])
        );
        assert_eq!(repository("https://github.com/a;rm/c/pull/7"), None);
        assert_eq!(repository("https://github.com/-a/c/pull/7"), None);
        assert_eq!(repository("https://github.com"), None);
    }

    #[test]
    fn reads_checks_and_statuses() {
        let pull = parse(
            concat!(
                "Welcome back!\n",
                r#"{"number":7,"title":"T","url":"u","state":"OPEN","isDraft":true,"#,
                r#""reviewDecision":"","statusCheckRollup":["#,
                r#"{"name":"build","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://x/1"},"#,
                r#"{"name":"lint","status":"COMPLETED","conclusion":"SKIPPED","detailsUrl":""},"#,
                r#"{"name":"test","status":"IN_PROGRESS","conclusion":""},"#,
                r#"{"context":"ci/legacy","state":"SUCCESS","targetUrl":"https://x/2"}]}"#,
                "\n"
            ),
        )
        .unwrap();
        assert!(pull.draft);
        assert_eq!(pull.count(CheckState::Passed), 2);
        assert_eq!(pull.count(CheckState::Running), 1);
        assert_eq!(pull.failures(), "- build: https://x/1");
    }
}
