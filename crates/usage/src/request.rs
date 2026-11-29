//! What a request is for, from what Claude Code sends.

use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest session id kept, in bytes.
pub const MAX_SESSION: usize = 128;

/// The longest project path kept, in bytes.
pub const MAX_PROJECT: usize = 512;

/// The header newer Claude Code versions name the session in.
const SESSION_HEADER: &str = "x-claude-code-session-id";

/// What a request was for. Guessed from the request: Claude Code does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// The chat's own agent loop: tools, the main system prompt.
    Main,
    /// A subagent (Task, Explore, Plan, …): tools, a subagent system prompt.
    Subagent,
    /// No tools: titles, summaries, suggestions and other background calls.
    Utility,
    /// Claude Code compacting the conversation (with or without tools).
    Compact,
    /// A consultation of the advisor run by the proxy.
    Advisor,
}

/// What [`describe`] found in a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestInfo {
    /// The model asked for.
    pub model: Option<String>,
    /// Claude Code's session id.
    pub session: Option<String>,
    /// The working directory the system prompt names.
    pub project: Option<String>,
    /// The directory every working directory the conversation names lies in (the current one
    /// and those it moved from, "… (was /old)"): `project` for a chat that never moved, their
    /// common parent for one that moved between checkouts. `None` when they share only `/`.
    pub workspace: Option<String>,
    /// The kind of task.
    pub kind: TaskKind,
    /// Whether the response streams.
    pub stream: bool,
    /// Whether it uses a Message Thread, so it may carry only the latest messages.
    pub threaded: bool,
    /// The subagent the request is for, as the `x-claude-code-agent-type` header names it.
    pub agent: Option<String>,
    /// Whether it starts one of Claude Code's read-only subagents (Explore, Plan), see
    /// `claumaleon_route::offload::is_read_only_start`.
    pub read_only_start: bool,
}

/// The longest subagent name kept.
pub const MAX_AGENT: usize = 64;

/// Reads a Messages request: the session from the `x-claude-code-session-id` header or
/// `metadata.user_id` (either `…_session_<id>` or a JSON object with `session_id`), the
/// project from the system prompt's "working directory:" line, the kind from its tools and
/// system prompt. Unreadable bodies give a description with nothing but the session header.
pub fn describe(headers: &HeaderMap, body: &[u8]) -> RequestInfo {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let session = headers
        .get(SESSION_HEADER)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned)
        .or_else(|| {
            v.get("metadata")
                .and_then(|m| m.get("user_id"))
                .and_then(Value::as_str)
                .and_then(session_of)
        })
        .filter(|s| valid_session(s));
    let agent = headers
        .get(claumaleon_route::offload::AGENT_TYPE_HEADER)
        .and_then(|h| h.to_str().ok())
        .filter(|a| {
            !a.is_empty()
                && a.len() <= MAX_AGENT
                && a.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        })
        .map(str::to_owned);
    let system = system_text(v.get("system"));
    let has_tools = v
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    let threaded = claumaleon_route::is_threaded(&v);
    let kind = if claumaleon_route::offload::is_compact(&v) {
        TaskKind::Compact
    } else if !has_tools && !threaded {
        // A thread's continuation leaves the tools out: Anthropic kept them.
        TaskKind::Utility
    } else if agent.is_some() || is_subagent(&system) {
        TaskKind::Subagent
    } else {
        TaskKind::Main
    };
    RequestInfo {
        model: v
            .get("model")
            .and_then(Value::as_str)
            .map(|m| m.chars().take(128).collect()),
        session,
        project: environment(v.get("messages")).or_else(|| project_of(&system)),
        workspace: workspace(&system, v.get("messages")),
        kind,
        stream: v.get("stream").and_then(Value::as_bool) == Some(true),
        threaded,
        read_only_start: claumaleon_route::offload::is_read_only_start(agent.as_deref(), &v),
        agent,
    }
}

fn session_of(user_id: &str) -> Option<String> {
    if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(user_id) {
        return o
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
    user_id.rsplit_once("_session_").map(|(_, s)| s.to_owned())
}

fn valid_session(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_SESSION
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn system_text(system: Option<&Value>) -> String {
    match system {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn is_subagent(system: &str) -> bool {
    [
        "You are an agent for Claude Code",
        "specialist for Claude Code",
    ]
    .iter()
    .any(|m| system.contains(m))
}

/// The working directory the latest `system`-role message names: newer Claude Code versions
/// send the environment (and its updates, "… (was /old)") as such messages, not in `system`.
fn environment(messages: Option<&Value>) -> Option<String> {
    messages?
        .as_array()?
        .iter()
        .rev()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        .find_map(|m| project_of(&system_text(m.get("content"))))
}

/// The common parent of every working directory `system` and the `system`-role messages name.
fn workspace(system: &str, messages: Option<&Value>) -> Option<String> {
    let texts = messages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        .map(|m| system_text(m.get("content")));
    let mut common: Option<Vec<String>> = None;
    for text in std::iter::once(system.to_owned()).chain(texts) {
        for dir in directories(&text) {
            let parts: Vec<String> = dir
                .split('/')
                .filter(|p| !p.is_empty() && *p != ".")
                .map(str::to_owned)
                .collect();
            if parts.iter().any(|p| p == "..") {
                return None;
            }
            common = Some(match common {
                None => parts,
                Some(c) => c
                    .into_iter()
                    .zip(parts)
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a)
                    .collect(),
            });
        }
    }
    let common = common?;
    (!common.is_empty()).then(|| format!("/{}", common.join("/")))
}

/// Every "working directory: /dir" and its "(was /old)" in `text`.
fn directories(text: &str) -> Vec<&str> {
    const MARK: &str = "working directory:";
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    for (at, _) in lower.match_indices(MARK) {
        let Some(line) = text
            .get(at + MARK.len()..)
            .and_then(|rest| rest.lines().next())
        else {
            continue;
        };
        let line = line.trim();
        let (dir, was) = match line.split_once(" (was ") {
            Some((dir, was)) => (dir.trim_end(), was.strip_suffix(')').map(str::trim)),
            None => (line, None),
        };
        for d in std::iter::once(dir).chain(was) {
            if !d.is_empty() && d.len() <= MAX_PROJECT && d.starts_with('/') {
                found.push(d);
            }
        }
    }
    found
}

fn project_of(system: &str) -> Option<String> {
    const MARK: &str = "working directory:";
    let lower = system.to_ascii_lowercase();
    let at = lower.find(MARK)? + MARK.len();
    let rest = system.get(at..)?;
    let line = rest.lines().next()?.trim();
    let line = line.split(" (was ").next().unwrap_or(line).trim_end();
    (!line.is_empty() && line.len() <= MAX_PROJECT && line.starts_with('/'))
        .then(|| line.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use proptest::prelude::*;
    use serde_json::json;

    fn d(body: &Value) -> RequestInfo {
        describe(&HeaderMap::new(), &serde_json::to_vec(body).unwrap())
    }

    #[test]
    fn main_loop() {
        let i = d(&json!({
            "model": "claude-opus-5-5", "stream": true,
            "metadata": {"user_id": "user_abc_account_1234_session_9f1c-22"},
            "system": [{"type":"text","text":"You are Claude Code."},
                       {"type":"text","text":"<env>\nPrimary working directory: /Users/me/proj\nIs a git repo: yes"}],
            "tools": [{"name":"Bash"}],
        }));
        assert_eq!(
            i,
            RequestInfo {
                model: Some("claude-opus-5-5".into()),
                session: Some("9f1c-22".into()),
                project: Some("/Users/me/proj".into()),
                workspace: Some("/Users/me/proj".into()),
                kind: TaskKind::Main,
                stream: true,
                threaded: false,
                agent: None,
                read_only_start: false,
            }
        );
    }

    #[test]
    fn newer_versions_name_the_project_in_system_messages() {
        let i = d(&json!({
            "system": [{"type": "text", "text": "You are Claude Code."}],
            "tools": [{"name": "Bash"}],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "system", "content": "# Environment\n - Primary working directory: /Users/me/app/sub\n - Is a git repository: false"},
                {"role": "assistant", "content": "ok"},
                {"role": "system", "content": [{"type": "text", "text": "# Environment update\n - Primary working directory: /Users/me/app (was /Users/me/app/sub)"}]},
            ],
        }));
        assert_eq!(i.project.as_deref(), Some("/Users/me/app"));
        assert_eq!(i.workspace.as_deref(), Some("/Users/me/app"));
        assert_eq!(i.kind, TaskKind::Main);

        let continued = d(&json!({
            "thread": {"type": "continue", "previous_message_id": "msg_1"},
            "messages": [{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "x"}]}],
        }));
        assert!(continued.threaded);
        assert_eq!(continued.kind, TaskKind::Main, "not a background call");
    }
    #[test]
    fn a_chat_moving_between_checkouts_works_in_their_parent() {
        let i = d(&json!({
            "tools": [{"name": "Bash"}],
            "messages": [
                {"role": "system", "content": "# Environment\n - Primary working directory: /dev/work\n"},
                {"role": "user", "content": "working directory: /etc (a user's words count not)"},
                {"role": "system", "content": "# Environment update\n - Primary working directory: /dev/work/hallway (was /dev/work)"},
                {"role": "system", "content": "# Environment update\n - Primary working directory: /dev/work/rowboat (was /dev/work/hallway)"},
            ],
        }));
        assert_eq!(i.project.as_deref(), Some("/dev/work/rowboat"));
        assert_eq!(i.workspace.as_deref(), Some("/dev/work"));
        let apart = d(&json!({
            "system": "Primary working directory: /a/b",
            "messages": [{"role": "system", "content": "Primary working directory: /c (was /a/b)"}],
        }));
        assert_eq!(apart.workspace, None, "only / in common");
        let up = d(&json!({"system": "Primary working directory: /a/../b"}));
        assert_eq!(up.workspace, None);
    }

    #[test]
    fn read_only_subagents() {
        let body = json!({
            "system": [{"type": "text", "text": "You are a helpful agent."}],
            "tools": [{"name": "Read"}],
            "messages": [{"role": "user", "content": "find the parser"}],
        });
        let mut headers = HeaderMap::new();
        headers.insert("x-claude-code-agent-type", "Explore".parse().unwrap());
        let i = describe(&headers, &serde_json::to_vec(&body).unwrap());
        assert_eq!(i.agent.as_deref(), Some("Explore"));
        assert_eq!(i.kind, TaskKind::Subagent);
        assert!(i.read_only_start);
        headers.insert("x-claude-code-agent-type", "bad name".parse().unwrap());
        let i = describe(&headers, &serde_json::to_vec(&body).unwrap());
        assert_eq!(
            (i.agent, i.kind, i.read_only_start),
            (None, TaskKind::Main, false)
        );
    }

    #[test]
    fn subagents_utilities_and_sessions() {
        let sub = d(&json!({
            "metadata": {"user_id": "{\"device_id\":\"d\",\"session_id\":\"s-1\"}"},
            "system": "You are an agent for Claude Code, Anthropic's CLI.",
            "tools": [{"name":"Read"}],
        }));
        assert_eq!(sub.kind, TaskKind::Subagent);
        assert_eq!(sub.session.as_deref(), Some("s-1"));
        assert_eq!(
            d(&json!({"system": "Write a title"})).kind,
            TaskKind::Utility
        );
        let compact = d(&json!({
            "tools": [{"name": "Read"}],
            "messages": [{"role": "user", "content": "Your task is to create a detailed summary of the conversation so far."}],
        }));
        assert_eq!(compact.kind, TaskKind::Compact);

        let mut h = HeaderMap::new();
        h.insert(SESSION_HEADER, HeaderValue::from_static("from-header"));
        let i = describe(&h, br#"{"metadata":{"user_id":"x_session_body"}}"#);
        assert_eq!(i.session.as_deref(), Some("from-header"));
        let bad = d(&json!({"metadata": {"user_id": "x_session_../../etc"}}));
        assert_eq!(bad.session, None);
    }

    proptest! {
        #[test]
        fn never_panics(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = describe(&HeaderMap::new(), &body);
        }
    }
}
