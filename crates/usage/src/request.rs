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
    /// The kind of task.
    pub kind: TaskKind,
    /// Whether the response streams.
    pub stream: bool,
}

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
    let system = system_text(v.get("system"));
    let has_tools = v
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    let kind = if claumaleon_route::offload::is_compact(&v) {
        TaskKind::Compact
    } else if !has_tools {
        TaskKind::Utility
    } else if is_subagent(&system) {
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
        project: project_of(&system),
        kind,
        stream: v.get("stream").and_then(Value::as_bool) == Some(true),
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

fn project_of(system: &str) -> Option<String> {
    const MARK: &str = "working directory:";
    let lower = system.to_ascii_lowercase();
    let at = lower.find(MARK)? + MARK.len();
    let rest = system.get(at..)?;
    let line = rest.lines().next()?.trim();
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
                kind: TaskKind::Main,
                stream: true,
            }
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
