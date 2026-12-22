//! Searching what was said in every session: the prompts and the agents' answers, as
//! each agent keeps them. Only message text is read; tool output, attachments and
//! anything about sign-in are skipped.

use std::io::{BufRead as _, Read as _};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use crate::{AgentKind, SessionSummary};

/// Matches shown for one session at most.
const PER_SESSION: usize = 3;
/// Characters of context kept before a match.
const BEFORE: usize = 40;
/// Characters kept from the match on.
const AFTER: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Agent,
}

/// One place a query was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// The session, as an index into the list searched.
    pub session: usize,
    pub role: Role,
    /// The text around the match, on one line.
    pub snippet: String,
    /// Where the match is in `snippet`.
    pub matched: Range<usize>,
}

/// A query, compiled once: case is ignored, and the text is matched as written.
pub struct Query {
    text: Regex,
    bytes: regex::bytes::Regex,
    raw: String,
}

impl Query {
    pub fn new(query: &str) -> Option<Self> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let pattern = regex::escape(query);
        Some(Self {
            text: RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()
                .ok()?,
            bytes: regex::bytes::RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()
                .ok()?,
            raw: query.to_owned(),
        })
    }

    /// The snippet around the first match in `text`, if there is one.
    pub fn snippet(&self, text: &str) -> Option<(String, Range<usize>)> {
        let found = self.text.find(text)?;
        let start = text[..found.start()]
            .char_indices()
            .rev()
            .nth(BEFORE.saturating_sub(1))
            .map_or(0, |(index, _)| index);
        let end = text[found.start()..]
            .char_indices()
            .nth(AFTER)
            .map_or(text.len(), |(index, _)| found.start() + index);
        let mut snippet = text[start..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if start > 0 {
            snippet.insert(0, '…');
        }
        if end < text.len() {
            snippet.push('…');
        }
        let matched = self.text.find(&snippet)?.range();
        Some((snippet, matched))
    }
}

/// Searches `sessions` in order, calling `found` for each match until `limit` matches or
/// `cancel` is set. A session's file is read line by line, and only lines whose raw text
/// matches are parsed.
///
/// `updates` names a file of Agent Client Protocol session updates kept for a session,
/// one JSON object a line. It is searched for Antigravity sessions that Antigravity has
/// not indexed yet.
pub fn search(
    sessions: &[SessionSummary],
    query: &Query,
    limit: usize,
    cancel: &AtomicBool,
    updates: impl Fn(&SessionSummary) -> Option<std::path::PathBuf>,
    mut found: impl FnMut(Hit),
) {
    let mut count = 0;
    // Antigravity keeps its text in one table, so it is asked once.
    let home = sessions
        .iter()
        .any(|session| session.agent == AgentKind::Antigravity)
        .then(crate::home_dir)
        .flatten();
    let agy: Vec<(String, String, String)> = home
        .as_deref()
        .and_then(|home| crate::agy::search(home, &query.raw).ok())
        .unwrap_or_default();
    let indexed: std::collections::HashSet<String> = home
        .as_deref()
        .and_then(|home| crate::agy::indexed(home).ok())
        .unwrap_or_default();
    for (index, session) in sessions.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) || count >= limit {
            return;
        }
        let mut hits = Vec::new();
        match session.agent {
            AgentKind::Antigravity if !indexed.contains(&session.id) => {
                if let Some(path) = updates(session)
                    && let Err(error) =
                        search_file(&path, u64::MAX, query, update_text, cancel, &mut hits)
                {
                    log::debug!("search {}: {error}", path.display());
                }
            }
            AgentKind::Antigravity => {
                for (_, user, agent) in agy.iter().filter(|(id, _, _)| *id == session.id) {
                    for (role, text) in [(Role::User, user), (Role::Agent, agent)] {
                        if hits.len() < PER_SESSION
                            && let Some((snippet, matched)) = query.snippet(text)
                        {
                            hits.push((role, snippet, matched));
                        }
                    }
                }
            }
            AgentKind::Claude | AgentKind::Codex | AgentKind::Pi => {
                let Some(path) = &session.path else { continue };
                let extract = match session.agent {
                    AgentKind::Claude => crate::claude::message_text,
                    AgentKind::Codex => crate::codex::message_text,
                    _ => crate::pi::message_text,
                };
                let files = match session.agent {
                    AgentKind::Codex => crate::codex::history(path),
                    _ => vec![(path.clone(), u64::MAX)],
                };
                for (path, end) in files {
                    let result = search_file(&path, end, query, extract, cancel, &mut hits);
                    if let Err(error) = result {
                        log::debug!("search {}: {error}", path.display());
                    }
                }
            }
            AgentKind::Shell => {}
        }
        for (role, snippet, matched) in hits {
            count += 1;
            found(Hit {
                session: index,
                role,
                snippet,
                matched,
            });
        }
    }
}

type Extract = fn(&Value) -> Option<(Role, String)>;

/// The text of a message in an Agent Client Protocol session update.
fn update_text(update: &Value) -> Option<(Role, String)> {
    let role = match update.get("sessionUpdate")?.as_str()? {
        "user_message_chunk" => Role::User,
        "agent_message_chunk" => Role::Agent,
        _ => return None,
    };
    let content = update.get("content")?;
    if content.get("type")?.as_str()? != "text" {
        return None;
    }
    Some((role, content.get("text")?.as_str()?.to_owned()))
}

fn search_file(
    path: &std::path::Path,
    end: u64,
    query: &Query,
    extract: Extract,
    cancel: &AtomicBool,
    hits: &mut Vec<(Role, String, Range<usize>)>,
) -> std::io::Result<()> {
    let mut reader = crate::util::open(path)?.take(end);
    let mut line = Vec::new();
    while hits.len() < PER_SESSION {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 || cancel.load(Ordering::Relaxed) {
            break;
        }
        if !query.bytes.is_match(&line) {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some((role, text)) = extract(&record)
            && let Some((snippet, matched)) = query.snippet(&text)
        {
            hits.push((role, snippet, matched));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn reads_messages_from_session_updates() {
        let user = serde_json::json!({"sessionUpdate": "user_message_chunk",
            "content": {"type": "text", "text": "hi"}});
        let tool = serde_json::json!({"sessionUpdate": "tool_call", "title": "hi"});
        assert_eq!(update_text(&user), Some((Role::User, "hi".to_owned())));
        assert_eq!(update_text(&tool), None);
    }

    #[test]
    fn snippets_center_on_the_match() {
        let query = Query::new("Needle").unwrap();
        let text = format!(
            "{}\nthe needle   is here {}",
            "a ".repeat(60),
            "b ".repeat(80)
        );
        let (snippet, matched) = query.snippet(&text).unwrap();
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert_eq!(&snippet[matched], "needle");
        assert!(!snippet.contains('\n'));
        assert!(Query::new("  ").is_none());
        assert!(Query::new("a.b").unwrap().snippet("axb").is_none());
    }

    #[test]
    fn finds_prompts_and_answers_in_claude_sessions() {
        let dir = std::env::temp_dir().join(format!("mansio-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path: PathBuf = dir.join("s.jsonl");
        std::fs::write(
            &path,
            concat!(
                r#"{"type":"user","message":{"role":"user","content":"where is the Parser?"}}"#,
                "\n",
                r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"parser output"}]}}"#,
                "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"The parser lives in src/parse.rs"}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let session = SessionSummary {
            agent: AgentKind::Claude,
            id: "s".into(),
            title: String::new(),
            cwd: None,
            updated: 0,
            path: Some(path),
            run_state: None,
            desktop_app: false,
        };
        let mut hits = Vec::new();
        let query = Query::new("parser").unwrap();
        search(
            &[session],
            &query,
            10,
            &AtomicBool::new(false),
            |_| None,
            |hit| hits.push(hit),
        );
        std::fs::remove_dir_all(&dir).ok();
        let roles: Vec<Role> = hits.iter().map(|hit| hit.role).collect();
        assert_eq!(roles, [Role::User, Role::Agent]);
        assert_eq!(&hits[1].snippet[hits[1].matched.clone()], "parser");
    }
}
