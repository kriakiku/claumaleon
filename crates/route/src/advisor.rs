//! Anthropic's server-side advisor tool (`advisor_20260301`) for providers that cannot run it.
//!
//! Emulation keeps Claude Code's view unchanged. The provider gets an ordinary tool named
//! `advisor` and a history where every earlier consultation is an ordinary tool call with its
//! result. When the provider's model calls that tool, the proxy asks the advisor model itself
//! (with [`advisor_body`]), shows Claude Code Anthropic's `server_tool_use` and
//! `advisor_tool_result` blocks, and continues the provider's turn with [`continue_turn`]. This
//! module holds the pure parts; the proxy does the requests.

use serde_json::{Map, Value, json};

use crate::rewrite::{MAX_BODY_BYTES, RouteError};

/// The tool name the API requires for the advisor.
pub const ADVISOR_NAME: &str = "advisor";

/// The prefix of the advisor tool's type (`advisor_20260301`).
pub const ADVISOR_TYPE_PREFIX: &str = "advisor_";

/// The prefix of the advisor's beta token (`advisor-tool-2026-03-01`).
pub const ADVISOR_BETA_PREFIX: &str = "advisor-tool-";

/// The advisor's output cap when the tool definition sets none.
pub const DEFAULT_ADVISOR_MAX_TOKENS: u32 = 4096;

/// The most advisor calls one request may make, whatever `max_uses` says.
pub const MAX_ADVISOR_CALLS: u32 = 4;

/// The longest transcript handed to the advisor, in bytes; older messages are left out first.
pub const MAX_TRANSCRIPT_BYTES: usize = 400 * 1024;

const MAX_SYSTEM_BYTES: usize = 48 * 1024;

/// The most of Claude Code's memory (`CLAUDE.md`, auto memory, …) a transcript pins, in bytes.
pub const MAX_MEMORY_BYTES: usize = 64 * 1024;

const REMINDER_OPEN: &str = "<system-reminder>";
const REMINDER_CLOSE: &str = "</system-reminder>";
const MAX_TOOL_RESULT_BYTES: usize = 6 * 1024;
const MAX_TOOL_INPUT_BYTES: usize = 3 * 1024;

/// What Claude Code sees as the client of its OAuth token must open the system prompt.
const CLAUDE_CODE_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

const TOOL_DESCRIPTION: &str = "Consult a stronger advisor model for strategic guidance. \
It takes no input: the advisor reads the whole conversation, including your work so far in \
this turn, and answers with a plan, risks or a course correction. Call it before committing \
to an approach on a non-trivial task, when stuck, and before declaring a hard task done.";

pub(crate) const ADVISOR_SYSTEM: &str = "You are the advisor of an AI coding agent, the executor. You \
are given the executor's transcript: its system prompt, its tools, the conversation and its \
work in progress. The executor has paused to consult you. Give strategic guidance: the plan \
or approach to take, the tricky parts, failure modes it has not ruled out, and a course \
correction if it is going wrong. Be concrete and brief, at most about 600 words. Do not write \
the final answer or the full code; the executor continues the task with your advice. Address \
the executor directly.";

const REDACTED_ADVICE: &str =
    "(The advice of this earlier consultation was encrypted by Anthropic and is not available.)";

/// The advisor as a request's tool definition asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvisorSpec {
    /// The advisor model, as Claude Code names it.
    pub model: String,
    /// The cap on the advisor's output per call.
    pub max_tokens: u32,
    /// The most calls in this request: `max_uses`, at most [`MAX_ADVISOR_CALLS`].
    pub max_uses: u32,
}

/// The outcome of one consultation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advice {
    /// The advisor's text.
    Text(String),
    /// The consultation failed; one of the API's `error_code` values.
    Error(&'static str),
}

/// The API's advisor `error_code` for an HTTP status of the advisor request.
pub fn error_code(status: u16) -> &'static str {
    match status {
        429 => "too_many_requests",
        503 | 529 => "overloaded",
        404 => "model_not_found",
        413 => "prompt_too_long",
        408 | 504 => "execution_time_exceeded",
        _ => "unavailable",
    }
}

/// The block Claude Code sees for the provider's call of the advisor.
pub fn server_tool_use_block(id: &str) -> Value {
    json!({"type": "server_tool_use", "id": id, "name": ADVISOR_NAME, "input": {}})
}

/// The block Claude Code sees for the advice.
pub fn result_block(tool_use_id: &str, advice: &Advice) -> Value {
    let content = match advice {
        Advice::Text(text) => json!({"type": "advisor_result", "text": text}),
        Advice::Error(code) => json!({"type": "advisor_tool_result_error", "error_code": code}),
    };
    json!({"type": "advisor_tool_result", "tool_use_id": tool_use_id, "content": content})
}

fn type_of(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

fn is_advisor_tool(t: &Value) -> bool {
    type_of(t).starts_with(ADVISOR_TYPE_PREFIX)
}

fn is_advisor_call(b: &Value) -> bool {
    type_of(b) == "server_tool_use" && b.get("name").and_then(Value::as_str) == Some(ADVISOR_NAME)
}

fn advice_in(block: &Value) -> (String, bool) {
    let content = block.get("content");
    match content.map(type_of) {
        Some("advisor_result") => (
            content
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            false,
        ),
        Some("advisor_redacted_result") => (REDACTED_ADVICE.to_owned(), false),
        _ => {
            let code = content
                .and_then(|c| c.get("error_code"))
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            (format!("The advisor was unavailable ({code})."), true)
        }
    }
}

/// Removes the advisor tool, its history blocks and its `tool_choice` (`Drop` mode).
pub(crate) fn drop_advisor(body: &mut Map<String, Value>) {
    remove_tool(body);
    if let Some(Value::Array(messages)) = body.get_mut("messages") {
        for m in messages.iter_mut() {
            if let Some(Value::Array(content)) = m.get_mut("content") {
                content.retain(|b| !is_advisor_call(b) && type_of(b) != "advisor_tool_result");
                if content.is_empty() {
                    content.push(json!({"type": "text", "text": "."}));
                }
            }
        }
    }
}

fn remove_tool(body: &mut Map<String, Value>) -> Option<Value> {
    let Some(Value::Array(tools)) = body.get_mut("tools") else {
        return None;
    };
    let at = tools.iter().position(is_advisor_tool)?;
    let tool = tools.remove(at);
    if tools.is_empty() {
        body.remove("tools");
    }
    let forced = body
        .get("tool_choice")
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        == Some(ADVISOR_NAME);
    if forced {
        body.remove("tool_choice");
    }
    Some(tool)
}

/// Rewrites a request for a provider without the advisor (`Emulate` mode). Returns the advisor
/// the request asks for, `None` when it has no advisor tool (its history is still converted).
///
/// The advisor tool becomes an ordinary tool of the same name without input. In the history a
/// consultation (`server_tool_use` + `advisor_tool_result` inside one assistant message)
/// becomes a `tool_use` ending that assistant message, a user message with its `tool_result`,
/// and the rest of the assistant message after it. Without the tool, the advice becomes text. A
/// consultation without its result (a paused turn) is removed.
pub(crate) fn emulate(body: &mut Map<String, Value>) -> Option<AdvisorSpec> {
    let spec = remove_tool(body).map(|tool| {
        let num = |f: &str| {
            tool.get(f)
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
        };
        AdvisorSpec {
            model: tool
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            max_tokens: num("max_tokens")
                .unwrap_or(DEFAULT_ADVISOR_MAX_TOKENS)
                .clamp(1024, 32_000),
            max_uses: num("max_uses")
                .unwrap_or(MAX_ADVISOR_CALLS)
                .min(MAX_ADVISOR_CALLS),
        }
    });
    let spec = spec.filter(|s| !s.model.is_empty());
    if spec.is_some() {
        let tool = json!({
            "name": ADVISOR_NAME,
            "description": TOOL_DESCRIPTION,
            "input_schema": {"type": "object", "properties": {}, "additionalProperties": false},
        });
        match body.get_mut("tools") {
            Some(Value::Array(tools)) => tools.push(tool),
            _ => {
                body.insert("tools".to_owned(), Value::Array(vec![tool]));
            }
        }
    }
    if let Some(Value::Array(messages)) = body.get_mut("messages") {
        let old = std::mem::take(messages);
        let mut out = Vec::with_capacity(old.len());
        for m in old {
            convert_message(m, spec.is_some(), &mut out);
        }
        *messages = merge_roles(out);
    }
    spec
}

fn convert_message(m: Value, as_tool: bool, out: &mut Vec<Value>) {
    let is_assistant = m.get("role").and_then(Value::as_str) == Some("assistant");
    let Some(Value::Array(content)) = m.get("content").cloned() else {
        out.push(m);
        return;
    };
    if !is_assistant
        || !content
            .iter()
            .any(|b| is_advisor_call(b) || type_of(b) == "advisor_tool_result")
    {
        out.push(m);
        return;
    }
    let answered: Vec<&str> = content
        .iter()
        .filter(|b| type_of(b) == "advisor_tool_result")
        .filter_map(|b| b.get("tool_use_id").and_then(Value::as_str))
        .collect();
    let mut current: Vec<Value> = Vec::new();
    for block in &content {
        if is_advisor_call(block) {
            let id = block.get("id").and_then(Value::as_str).unwrap_or("");
            if as_tool && answered.contains(&id) {
                current
                    .push(json!({"type": "tool_use", "id": id, "name": ADVISOR_NAME, "input": {}}));
            }
        } else if type_of(block) == "advisor_tool_result" {
            let (text, is_error) = advice_in(block);
            if as_tool {
                let id = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push(json!({"role": "assistant", "content": std::mem::take(&mut current)}));
                let mut result = json!({"type": "tool_result", "tool_use_id": id, "content": text});
                if is_error {
                    result["is_error"] = Value::Bool(true);
                }
                out.push(json!({"role": "user", "content": [result]}));
            } else {
                current.push(json!({"type": "text", "text": format!("[Advisor] {text}")}));
            }
        } else {
            current.push(block.clone());
        }
    }
    if !current.is_empty() {
        out.push(json!({"role": "assistant", "content": current}));
    }
}

/// Joins consecutive messages of one role, as the API itself would.
fn merge_roles(messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).map(str::to_owned);
        let same = role.is_some()
            && out
                .last()
                .and_then(|l| l.get("role"))
                .and_then(Value::as_str)
                == role.as_deref();
        if same && let Some(last) = out.last_mut() {
            let mut blocks = blocks_of(last.get("content"));
            blocks.extend(blocks_of(m.get("content")));
            last["content"] = Value::Array(blocks);
        } else {
            out.push(m);
        }
    }
    out
}

fn blocks_of(content: Option<&Value>) -> Vec<Value> {
    match content {
        Some(Value::Array(b)) => b.clone(),
        Some(Value::String(s)) => vec![json!({"type": "text", "text": s})],
        _ => Vec::new(),
    }
}

/// The body that continues a provider's turn after it called the advisor: its request, its
/// message so far (with the `tool_use`) and the advice as the `tool_result`.
pub fn continue_turn(
    body: &[u8],
    assistant: Vec<Value>,
    tool_use_id: &str,
    advice: &Advice,
) -> Result<Vec<u8>, RouteError> {
    let mut map: Map<String, Value> = serde_json::from_slice(body).map_err(|_| RouteError::Body)?;
    let (text, is_error) = match advice {
        Advice::Text(t) => (t.clone(), false),
        Advice::Error(code) => (format!("The advisor was unavailable ({code})."), true),
    };
    let mut result = json!({"type": "tool_result", "tool_use_id": tool_use_id, "content": text});
    if is_error {
        result["is_error"] = Value::Bool(true);
    }
    let Some(Value::Array(messages)) = map.get_mut("messages") else {
        return Err(RouteError::Body);
    };
    messages.push(json!({"role": "assistant", "content": assistant}));
    messages.push(json!({"role": "user", "content": [result]}));
    let merged = merge_roles(std::mem::take(messages));
    *messages = merged;
    let out = serde_json::to_vec(&map).map_err(|_| RouteError::Body)?;
    if out.len() > MAX_BODY_BYTES {
        return Err(RouteError::TooLarge);
    }
    Ok(out)
}

/// The request to the advisor model: the executor's transcript (`body` plus the turn so far,
/// `in_progress`) as quoted text, without tools and without streaming. For the subscription the
/// system prompt opens with Claude Code's identity, which its OAuth token requires.
pub fn advisor_body(
    body: &[u8],
    in_progress: &[Value],
    spec: &AdvisorSpec,
    for_subscription: bool,
) -> Result<Vec<u8>, RouteError> {
    let map: Map<String, Value> = serde_json::from_slice(body).map_err(|_| RouteError::Body)?;
    let transcript = transcript(&map, in_progress, MAX_TRANSCRIPT_BYTES);
    let mut system = Vec::new();
    if for_subscription {
        system.push(json!({"type": "text", "text": CLAUDE_CODE_IDENTITY}));
    }
    system.push(json!({"type": "text", "text": ADVISOR_SYSTEM}));
    let out = json!({
        "model": spec.model,
        "max_tokens": spec.max_tokens,
        "system": system,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": transcript},
            {"type": "text", "text": "Give the executor your advice now."},
        ]}],
    });
    serde_json::to_vec(&out).map_err(|_| RouteError::Body)
}

/// The advice in the advisor's response: its text blocks joined, `None` when there is none.
pub fn advice_of(response: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(response).ok()?;
    let text: Vec<&str> = v
        .get("content")?
        .as_array()?
        .iter()
        .filter(|b| type_of(b) == "text")
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    let text = text.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [{} more bytes]", &s[..end], s.len() - end)
}

fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| match type_of(b) {
                "text" => b
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                other => format!("[{other}]"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn render_block(b: &Value) -> Option<String> {
    Some(match type_of(b) {
        "text" => b.get("text")?.as_str()?.to_owned(),
        "thinking" | "redacted_thinking" => return None,
        "tool_use" | "server_tool_use" => format!(
            "[tool call: {}] {}",
            b.get("name").and_then(Value::as_str).unwrap_or("?"),
            truncate(
                &b.get("input").map(Value::to_string).unwrap_or_default(),
                MAX_TOOL_INPUT_BYTES
            )
        ),
        "tool_result" => format!(
            "[tool result{}] {}",
            if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                ", error"
            } else {
                ""
            },
            truncate(&text_of(b.get("content")), MAX_TOOL_RESULT_BYTES)
        ),
        other => format!("[{other}]"),
    })
}

fn render_message(m: &Value) -> String {
    let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
    let body = match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(render_block)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    format!("<{role}>\n{body}\n</{role}>\n")
}

/// `text` without its closed `<system-reminder>` spans, and those spans' contents.
fn take_reminders(text: &str) -> (String, Vec<String>) {
    let mut rest = String::new();
    let mut found = Vec::new();
    let mut s = text;
    while let Some(start) = s.find(REMINDER_OPEN) {
        let inner = &s[start + REMINDER_OPEN.len()..];
        let Some(end) = inner.find(REMINDER_CLOSE) else {
            break;
        };
        rest.push_str(&s[..start]);
        found.push(inner[..end].trim().to_owned());
        s = &inner[end + REMINDER_CLOSE.len()..];
    }
    rest.push_str(s);
    (rest, found)
}

/// Claude Code's memory: the `<system-reminder>` blocks of the first user message, where it
/// puts `CLAUDE.md` and the auto memory. Returns them and that message without them, so the
/// memory survives when old messages are left out.
fn take_memory(message: &Value) -> (Vec<String>, Value) {
    let mut memory = Vec::new();
    let mut message = message.clone();
    match message.get_mut("content") {
        Some(Value::String(s)) => {
            let (rest, found) = take_reminders(s);
            memory.extend(found);
            *s = rest;
        }
        Some(Value::Array(blocks)) => {
            blocks.retain_mut(|b| {
                if type_of(b) != "text" {
                    return true;
                }
                let Some(Value::String(text)) = b.get_mut("text") else {
                    return true;
                };
                let (rest, found) = take_reminders(text);
                if found.is_empty() {
                    return true;
                }
                memory.extend(found);
                *text = rest;
                !text.trim().is_empty()
            });
        }
        _ => {}
    }
    (memory, message)
}

/// The request as quoted text: system prompt, tool names, Claude Code's memory (pinned, up to
/// [`MAX_MEMORY_BYTES`]), then as many of the latest messages (and `in_progress`, the turn so
/// far) as fit in `max` bytes.
pub(crate) fn transcript(map: &Map<String, Value>, in_progress: &[Value], max: usize) -> String {
    let mut head = String::from("<transcript>\n<system>\n");
    head.push_str(&truncate(&text_of(map.get("system")), MAX_SYSTEM_BYTES));
    head.push_str("\n</system>\n<tools>\n");
    if let Some(Value::Array(tools)) = map.get("tools") {
        for t in tools {
            let name = t.get("name").and_then(Value::as_str).unwrap_or("?");
            let desc = t
                .get("description")
                .and_then(Value::as_str)
                .and_then(|d| d.lines().next())
                .unwrap_or("");
            head.push_str(&format!("- {name}: {}\n", truncate(desc, 200)));
        }
    }
    head.push_str("</tools>\n");

    let raw = map
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let first_user = raw
        .iter()
        .position(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    let mut messages = Vec::with_capacity(raw.len() + 1);
    for (i, m) in raw.iter().enumerate() {
        if Some(i) == first_user {
            let (memory, rest) = take_memory(m);
            if !memory.is_empty() {
                head.push_str("<memory>\n");
                head.push_str(&truncate(&memory.join("\n\n"), MAX_MEMORY_BYTES));
                head.push_str("\n</memory>\n");
            }
            messages.push(render_message(&rest));
        } else {
            messages.push(render_message(m));
        }
    }
    if !in_progress.is_empty() {
        messages.push(render_message(
            &json!({"role": "assistant", "content": in_progress}),
        ));
    }
    let budget = max.saturating_sub(head.len());
    let mut kept = Vec::new();
    let mut used = 0;
    for m in messages.iter().rev() {
        if used + m.len() > budget && !kept.is_empty() {
            break;
        }
        used += m.len();
        kept.push(truncate(m, budget));
    }
    let omitted = messages.len() - kept.len();
    let mut out = head;
    if omitted > 0 {
        out.push_str(&format!("[{omitted} earlier messages left out]\n"));
    }
    for m in kept.iter().rev() {
        out.push_str(m);
    }
    out.push_str("</transcript>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> Map<String, Value> {
        json!({
            "model": "claude-sonnet-5",
            "system": [{"type": "text", "text": "You are Claude Code."}],
            "tools": [
                {"name": "Bash", "description": "Run a command\nmore", "input_schema": {}},
                {"type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-5", "max_uses": 9},
            ],
            "messages": [
                {"role": "user", "content": "build it"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "zq-private", "signature": "s"},
                    {"type": "text", "text": "Asking."},
                    {"type": "server_tool_use", "id": "srv_1", "name": "advisor", "input": {}},
                    {"type": "advisor_tool_result", "tool_use_id": "srv_1",
                     "content": {"type": "advisor_result", "text": "Use channels."}},
                    {"type": "text", "text": "Done."},
                    {"type": "server_tool_use", "id": "srv_2", "name": "advisor", "input": {}},
                ]},
                {"role": "user", "content": "thanks"},
            ],
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    #[test]
    fn emulation_turns_the_advisor_into_a_tool() {
        let mut b = body();
        let spec = emulate(&mut b).unwrap();
        assert_eq!(
            spec,
            AdvisorSpec {
                model: "claude-opus-5-5".into(),
                max_tokens: DEFAULT_ADVISOR_MAX_TOKENS,
                max_uses: MAX_ADVISOR_CALLS
            }
        );
        let tools = b["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().all(|t| t.get("type").is_none()));
        assert_eq!(tools[1]["name"], "advisor");
        assert_eq!(
            Value::Array(b["messages"].as_array().unwrap().clone()),
            json!([
                {"role": "user", "content": "build it"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "zq-private", "signature": "s"},
                    {"type": "text", "text": "Asking."},
                    {"type": "tool_use", "id": "srv_1", "name": "advisor", "input": {}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "srv_1", "content": "Use channels."},
                ]},
                {"role": "assistant", "content": [{"type": "text", "text": "Done."}]},
                {"role": "user", "content": "thanks"},
            ])
        );
    }

    #[test]
    fn without_the_tool_advice_becomes_text() {
        let mut b = body();
        b["tools"].as_array_mut().unwrap().pop();
        assert_eq!(emulate(&mut b), None);
        let assistant = &b["messages"][1]["content"];
        assert_eq!(
            assistant,
            &json!([
                {"type": "thinking", "thinking": "zq-private", "signature": "s"},
                {"type": "text", "text": "Asking."},
                {"type": "text", "text": "[Advisor] Use channels."},
                {"type": "text", "text": "Done."},
            ])
        );
    }

    #[test]
    fn drop_removes_everything() {
        let mut b = body();
        b.insert(
            "tool_choice".into(),
            json!({"type": "tool", "name": "advisor"}),
        );
        drop_advisor(&mut b);
        assert_eq!(b["tools"].as_array().unwrap().len(), 1);
        assert!(b.get("tool_choice").is_none());
        let s = serde_json::to_string(&b).unwrap();
        assert!(!s.contains("server_tool_use") && !s.contains("advisor_tool_result"));
    }

    #[test]
    fn continuation_appends_the_call_and_its_result() {
        let mut b = body();
        emulate(&mut b);
        let bytes = serde_json::to_vec(&b).unwrap();
        let out = continue_turn(
            &bytes,
            vec![json!({"type": "tool_use", "id": "toolu_9", "name": "advisor", "input": {}})],
            "toolu_9",
            &Advice::Error("overloaded"),
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        let ms = v["messages"].as_array().unwrap();
        assert_eq!(ms[ms.len() - 2]["role"], "assistant");
        assert_eq!(ms[ms.len() - 1]["content"][0]["tool_use_id"], "toolu_9");
        assert_eq!(ms[ms.len() - 1]["content"][0]["is_error"], true);
    }

    #[test]
    fn the_advisor_reads_a_bounded_transcript() {
        let mut b = body();
        emulate(&mut b);
        let huge = "x".repeat(MAX_TRANSCRIPT_BYTES);
        b["messages"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"role": "user", "content": huge}));
        let bytes = serde_json::to_vec(&b).unwrap();
        let spec = AdvisorSpec {
            model: "claude-opus-5-5".into(),
            max_tokens: 2048,
            max_uses: 1,
        };
        let out = advisor_body(
            &bytes,
            &[json!({"type": "text", "text": "working"})],
            &spec,
            true,
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["system"][0]["text"], CLAUDE_CODE_IDENTITY);
        assert!(v.get("tools").is_none() && v.get("stream").is_none());
        let t = v["messages"][0]["content"][0]["text"].as_str().unwrap();
        assert!(t.len() <= MAX_TRANSCRIPT_BYTES + 1024);
        assert!(t.contains("earlier messages left out"));
        assert!(t.contains("[tool result] Use channels."));
        assert!(t.contains("working") && t.contains("- Bash: Run a command\n"));
        assert!(!t.contains("zq-private"), "thinking is not shown");
    }

    #[test]
    fn the_memory_is_pinned() {
        let mut b = body();
        let first = json!({"role": "user", "content": [
            {"type": "text", "text": "<system-reminder>\n# claudeMd\nNo unwrap in libraries.\n</system-reminder>\n"},
            {"type": "text", "text": "Fix the parser. <system-reminder>Today is Sunday.</system-reminder>"},
        ]});
        let ms = b["messages"].as_array_mut().unwrap();
        ms.insert(0, first);
        ms.insert(
            1,
            json!({"role": "assistant", "content": "x".repeat(50_000)}),
        );
        let map = b.clone();

        let t = transcript(&map, &[], 1_000_000);
        let memory = &t[t.find("<memory>").unwrap()..t.find("</memory>").unwrap()];
        assert!(memory.contains("No unwrap in libraries.") && memory.contains("Today is Sunday."));
        assert!(t.contains("<user>\nFix the parser. \n</user>"), "{t}");
        assert_eq!(t.matches("No unwrap").count(), 1, "not repeated");

        let t = transcript(&map, &[], 20_000);
        assert!(t.contains("earlier messages left out") && !t.contains("Fix the parser"));
        assert!(t.contains("No unwrap in libraries."), "the memory stays");

        assert_eq!(
            take_reminders("a<system-reminder>b</system-reminder>c<system-reminder>d"),
            ("ac<system-reminder>d".to_owned(), vec!["b".to_owned()])
        );
    }

    #[test]
    fn advice_and_blocks() {
        assert_eq!(
            advice_of(br#"{"content":[{"type":"thinking"},{"type":"text","text":" go "}]}"#),
            Some("go".into())
        );
        assert_eq!(advice_of(br#"{"content":[]}"#), None);
        assert_eq!(
            result_block("t", &Advice::Text("a".into()))["content"]["type"],
            "advisor_result"
        );
        assert_eq!(error_code(529), "overloaded");
    }
}
