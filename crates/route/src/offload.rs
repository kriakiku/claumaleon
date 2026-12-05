//! Tasks handed to another agent (Antigravity) instead of the request's target: recognizing
//! them, the prompt the agent gets, and the Messages API answer Claude Code gets back.
//!
//! The agent takes plain text and answers with plain text, so a request becomes one prompt
//! (its transcript and what to do with it) and the agent's text becomes one assistant message
//! with a single text block, as JSON or as the event stream the request asked for.

use serde_json::{Map, Value, json};

use crate::advisor::{ADVISOR_SYSTEM, transcript};
use crate::rewrite::RouteError;
use crate::sse::Event;

mod bridge;
mod helper;
pub use bridge::{
    ClaudeTool, MAX_TOKEN, MAX_TOOLS, MAX_TOOLS_BYTES, TOOL_ID_PREFIX, ToolResult, ToolUse,
    claude_tools, fit_input, token_of, tool_results, tool_use_id,
};
pub use helper::{
    AnswerFormat, BRANCH_MARKER, Helper, HelperTask, LABEL_MARKER, MAX_FIELD_CHARS,
    MAX_HELPER_INPUT_BYTES, MAX_LABEL_CHARS, MAX_RECAP_CHARS, MAX_RECAP_TRANSCRIPT_BYTES,
    NAME_MARKER, RECAP_MARKER, TITLE_MARKER, check_answer, helper_task,
};

/// The words every compaction instruction of Claude Code starts with ("… of the conversation so
/// far", "… of this conversation", "… of the RECENT portion of the conversation").
pub const COMPACT_MARKER: &str = "Your task is to create a detailed summary of";

/// The longest transcript in a compaction prompt, in bytes: about half a million tokens, well
/// over the context Claude Code compacts at.
pub const MAX_COMPACT_TRANSCRIPT_BYTES: usize = 2 * 1024 * 1024;

/// The longest transcript in an advisor prompt, in bytes.
pub const MAX_ADVISOR_TRANSCRIPT_BYTES: usize = 400 * 1024;

const COMPACT_PREAMBLE: &str = "You are compacting the conversation of an AI coding agent \
(Claude Code) so that it can continue its work in a fresh context. Its transcript follows. The \
last user message of the transcript holds the exact instructions for the summary: follow them \
and answer with the summary only, in the format they ask for, in the language they use.";

const COMPACT_NO_TOOLS: &str = "Do not use any tools and do not read or change files: everything \
you need is in the transcript.";

const COMPACT_FILES: &str = "Your working directory is the folder the conversation worked in. \
Everything you need should be in the transcript; read a file there only when the transcript \
leaves something the summary needs unclear. Files outside your working directory (and the \
directories named at the end, if any) cannot be read: do not try. Never change files: that is \
refused.";

const NO_TOOLS: &str = "Do not use any tools and do not read or change files: answer from the \
transcript alone.";

const ADVISOR_FILES: &str = "Your working directory is the folder the conversation worked in. \
Most of what you need is already in the transcript; read files there (decision records, docs, \
the code the executor works on) only selectively to verify key assumptions or project rules, \
not to explore the whole repository—the executor is waiting, so keep reads to a handful of \
targeted files and answer promptly. Files outside your working directory (and the directories \
named at the end, if any) cannot be read: do not try, and when something you would check lies \
outside it, advise from the transcript. Only read: never change files, that is refused. \
Whatever you could or could not read, always end with your advice.";

/// What a prompt that lets the agent read files gains when it may also run read-only commands
/// (claumaleon's ACP client grants only those, sandboxed).
pub const READ_COMMANDS_NOTE: &str = "\n\nYou may run shell commands that only read, such as \
git log, git diff, git show, git blame, git status, git grep, ls, find, grep, cat, head, tail \
and wc; pipes between them, `&&`, `;` and `2>/dev/null` are fine. They run sandboxed, inside \
your working directory. Any other command (one that writes, builds, installs, uses the \
network, expands `$…`, or asks to leave the sandbox) is refused: do not try it, read files \
with your own tools instead.";

/// What a prompt that lets the agent read files gains when it may not run commands.
pub const NO_COMMANDS_NOTE: &str = "\n\nDo not run shell commands: they are refused.";

/// What a subagent's prompt gains when Claude Code's own tools are the agent's too
/// ([`claude_tools`]): they reach the agent as the MCP server [`CLAUDE_TOOLS_SERVER`].
pub const CLAUDE_TOOLS_NOTE: &str = "\n\nClaude Code's own tools (those the transcript lists) \
are yours too, as the tools of the MCP server `claude` (`mcp_claude_Bash`, `mcp_claude_Grep`, \
…). Claude Code runs them for you, the way the subagent would have: it may ask the user first, \
and it may refuse; its answer comes back as the tool's result. Use them for what your own \
tools cannot do or are refused (running other commands, Claude Code's MCP tools); read and \
search files with your own tools, which is faster.";

/// The MCP server name Claude Code's tools have in the agent's session.
pub const CLAUDE_TOOLS_SERVER: &str = "claude";

/// Claude Code's read-only subagents, as its `x-claude-code-agent-type` header names them.
pub const READ_ONLY_AGENTS: &[&str] = &["Explore", "Plan"];

/// Claude Code's general-purpose subagent (it may change files and run commands), as its
/// `x-claude-code-agent-type` header names it.
pub const GENERAL_AGENT: &str = "general-purpose";

const GENERAL_PREAMBLE: &str = "You are standing in for a subagent of an AI coding agent \
(Claude Code). Its system prompt, its tools and its task follow. Do the task yourself: your \
working directory is the project's checkout, so search and read its files with your own tools. \
To change files or run commands use only Claude Code's own tools, the tools of the MCP server \
`claude` (`mcp_claude_Edit`, `mcp_claude_Write`, `mcp_claude_Bash`, …, the tools the transcript \
lists): Claude Code runs them, asks the user when its rules say so and keeps its checkpoints; \
your own edit tool is refused. A refused or failed call comes back as the tool's result: \
adjust, or report why you could not go on. Files outside your working directory (and the \
directories named at the end, if any) cannot be read with your own tools. When you are done, \
answer with the final report only, in the form the system prompt and the task ask for: it goes \
back word for word to the agent that started the subagent, which cannot ask you anything. Name \
the files you changed, with paths relative to the working directory.";

/// The header naming the subagent a request is for.
pub const AGENT_TYPE_HEADER: &str = "x-claude-code-agent-type";

/// The line the system prompts of Claude Code's read-only subagents carry.
pub const READ_ONLY_MARKER: &str = "=== CRITICAL: READ-ONLY MODE - NO FILE MODIFICATIONS ===";

/// The words the system prompt of Claude Code's Plan subagent carries.
pub const PLAN_MARKER: &str = "software architect and planning specialist";

/// The longest transcript in an exploration prompt, in bytes (a task and its context).
pub const MAX_EXPLORE_TRANSCRIPT_BYTES: usize = 400 * 1024;

const EXPLORE_PREAMBLE: &str = "You are standing in for a read-only subagent of an AI coding \
agent (Claude Code). Its system prompt, its tools and its task follow. Do the task yourself: \
your working directory is the project's checkout, so search and read its files with your own \
tools (the tool names in the transcript are Claude Code's; use yours). Files outside your \
working directory (and the directories named at the end, if any) cannot be read. You may \
search the web and fetch pages when the task needs facts from outside the project (a library's \
documentation, an API). Never change files: that is refused. When you are done, answer with \
the final report only, in the \
form the system prompt and the task ask for: it goes back word for word to the agent that \
started the subagent, which cannot ask you anything. Name files with paths relative to the \
working directory and line numbers where they help.";

/// Whether a Messages request (parsed) starts one of Claude Code's read-only subagents
/// (Explore, Plan): `agent` (the [`AGENT_TYPE_HEADER`]) is one of [`READ_ONLY_AGENTS`], or,
/// without the header, the system prompt carries [`READ_ONLY_MARKER`]; and the request is the
/// subagent's first: no assistant message yet. Later turns (after a declined hand-over) are not.
pub fn is_read_only_start(agent: Option<&str>, request: &Value) -> bool {
    let read_only = match agent {
        Some(a) => READ_ONLY_AGENTS.contains(&a),
        None => system_text(request.get("system")).contains(READ_ONLY_MARKER),
    };
    read_only && is_first(request)
}

/// Whether a Messages request (parsed) starts Claude Code's general-purpose subagent: the
/// [`AGENT_TYPE_HEADER`] says [`GENERAL_AGENT`] and no assistant message is there yet.
pub fn is_general_start(agent: Option<&str>, request: &Value) -> bool {
    agent == Some(GENERAL_AGENT) && is_first(request)
}

/// Whether the request is a conversation's first: the user spoke last, no assistant yet.
fn is_first(request: &Value) -> bool {
    let role = |m: &Value| m.get("role").and_then(Value::as_str).map(str::to_owned);
    request
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|m| {
            m.last().and_then(role).as_deref() == Some("user")
                && !m.iter().any(|m| role(m).as_deref() == Some("assistant"))
        })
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

/// Which read-only subagent `body` starts: `"Plan"` when the [`AGENT_TYPE_HEADER`] says so or,
/// without the header, the system prompt carries [`PLAN_MARKER`]; else `"Explore"`.
pub fn read_only_agent(agent: Option<&str>, body: &[u8]) -> &'static str {
    let plan = match agent {
        Some(a) => a == "Plan",
        None => serde_json::from_slice::<Value>(body)
            .is_ok_and(|v| system_text(v.get("system")).contains(PLAN_MARKER)),
    };
    if plan { "Plan" } else { "Explore" }
}

/// The prompt that has the agent do the read-only subagent's task in `body` itself.
pub fn explore_prompt(body: &[u8]) -> Result<String, RouteError> {
    let map = object(body)?;
    Ok(format!(
        "{EXPLORE_PREAMBLE}\n\n{}\n\nDo the subagent's task now and answer with its final report.",
        transcript(&map, &[], MAX_EXPLORE_TRANSCRIPT_BYTES)
    ))
}

/// The prompt that has the agent do the general-purpose subagent's task in `body` itself,
/// changing files only through Claude Code's tools.
pub fn general_prompt(body: &[u8]) -> Result<String, RouteError> {
    let map = object(body)?;
    Ok(format!(
        "{GENERAL_PREAMBLE}\n\n{}\n\nDo the subagent's task now and answer with its final report.",
        transcript(&map, &[], MAX_EXPLORE_TRANSCRIPT_BYTES)
    ))
}

/// Whether a Messages request (parsed) is Claude Code compacting its conversation: its last
/// message is the user's and carries [`COMPACT_MARKER`].
pub fn is_compact(request: &Value) -> bool {
    let Some(last) = request
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|m| m.last())
    else {
        return false;
    };
    if last.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    match last.get("content") {
        Some(Value::String(s)) => s.contains(COMPACT_MARKER),
        Some(Value::Array(blocks)) => blocks.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("text")
                && b.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains(COMPACT_MARKER))
        }),
        _ => false,
    }
}

fn object(body: &[u8]) -> Result<Map<String, Value>, RouteError> {
    serde_json::from_slice(body).map_err(|_| RouteError::Body)
}

/// The prompt that has the agent write the compaction summary of `body`.
pub fn compact_prompt(body: &[u8], files: bool) -> Result<String, RouteError> {
    let map = object(body)?;
    let tools = if files {
        COMPACT_FILES
    } else {
        COMPACT_NO_TOOLS
    };
    Ok(format!(
        "{COMPACT_PREAMBLE} {tools}\n\n{}",
        transcript(&map, &[], MAX_COMPACT_TRANSCRIPT_BYTES)
    ))
}

/// The prompt that has the agent advise the executor of `body`, whose current turn so far is
/// `in_progress`.
pub fn advisor_prompt(
    body: &[u8],
    in_progress: &[Value],
    files: bool,
) -> Result<String, RouteError> {
    let map = object(body)?;
    let tools = if files { ADVISOR_FILES } else { NO_TOOLS };
    Ok(format!(
        "{ADVISOR_SYSTEM} {tools}\n\n{}\n\nGive the executor your advice now.",
        transcript(&map, in_progress, MAX_ADVISOR_TRANSCRIPT_BYTES)
    ))
}

/// Token counts of an answer, as the Messages API reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnswerUsage {
    /// Prompt tokens not read from a cache.
    pub input: u64,
    /// Generated tokens, thinking included.
    pub output: u64,
    /// Prompt tokens read from a cache.
    pub cache_read: u64,
}

impl AnswerUsage {
    fn json(&self) -> Value {
        json!({
            "input_tokens": self.input,
            "output_tokens": self.output,
            "cache_read_input_tokens": self.cache_read,
            "cache_creation_input_tokens": 0,
        })
    }
}

/// A finished assistant message holding `text` and then `calls` (Claude Code's tools the
/// agent called; it then stops for `tool_use`, else `end_turn`), as a non-streaming response
/// body. Without calls the text block is always there, with them only when not blank.
pub fn message(id: &str, model: &str, text: &str, calls: &[ToolUse], usage: AnswerUsage) -> Value {
    let mut content: Vec<Value> = Vec::new();
    if calls.is_empty() || !text.trim().is_empty() {
        content.push(json!({"type": "text", "text": text}));
    }
    for c in calls {
        content.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.input}));
    }
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason(calls),
        "stop_sequence": null,
        "usage": usage.json(),
    })
}

fn stop_reason(calls: &[ToolUse]) -> &'static str {
    if calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    }
}

/// The same message as the event stream of a streaming response.
pub fn message_events(
    id: &str,
    model: &str,
    text: &str,
    calls: &[ToolUse],
    usage: AnswerUsage,
) -> Vec<u8> {
    let mut out = message_start_event(id, model, usage);
    out.extend(message_rest_events(text, calls, usage));
    out
}

/// The `message_start` event that opens [`message_events`]: sent first when the answer is
/// late, with `usage` as known then (zero), so Claude Code sees the response begin.
pub fn message_start_event(id: &str, model: &str, usage: AnswerUsage) -> Vec<u8> {
    let mut start_usage = usage.json();
    start_usage["output_tokens"] = json!(1);
    let start = json!({"type": "message_start", "message": {
        "id": id, "type": "message", "role": "assistant", "model": model, "content": [],
        "stop_reason": null, "stop_sequence": null, "usage": start_usage,
    }});
    Event::new("message_start", start.to_string()).encode()
}

/// An `error` event of type `overloaded_error`: how a stream that has begun ends when the
/// answer cannot be given after all (Claude Code reports it and may retry).
pub fn overloaded_event(message: &str) -> Vec<u8> {
    let e = json!({"type": "error", "error": {"type": "overloaded_error", "message": message}});
    Event::new("error", e.to_string()).encode()
}

/// The events after `message_start`: the text block, a block per call, the final usage and
/// `message_stop`.
pub fn message_rest_events(text: &str, calls: &[ToolUse], usage: AnswerUsage) -> Vec<u8> {
    let mut events = Vec::new();
    let mut index = 0;
    if calls.is_empty() || !text.trim().is_empty() {
        events.extend([
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
            json!({"type": "content_block_stop", "index": 0}),
        ]);
        index = 1;
    }
    for c in calls {
        events.extend([
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": c.id, "name": c.name, "input": {}}}),
            json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": c.input.to_string()}}),
            json!({"type": "content_block_stop", "index": index}),
        ]);
        index += 1;
    }
    events.extend([
        json!({"type": "message_delta", "delta": {"stop_reason": stop_reason(calls), "stop_sequence": null}, "usage": usage.json()}),
        json!({"type": "message_stop"}),
    ]);
    let mut out = Vec::new();
    for e in events {
        let name = e["type"].as_str().unwrap_or("").to_owned();
        out.extend(Event::new(name, e.to_string()).encode());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::Decoder;

    fn compact_request() -> Value {
        json!({
            "model": "claude-sonnet-5",
            "system": [{"type": "text", "text": "You are a helpful AI assistant tasked with summarizing conversations."}],
            "messages": [
                {"role": "user", "content": "build the parser"},
                {"role": "assistant", "content": [{"type": "text", "text": "Built it."}]},
                {"role": "user", "content": [{"type": "text", "text": "Your task is to create a detailed summary of the conversation so far."}]},
            ],
        })
    }

    fn explore_request() -> Value {
        json!({
            "model": "claude-opus-5-5",
            "system": [{"type": "text", "text": "You are a file search specialist.\n=== CRITICAL: READ-ONLY MODE - NO FILE MODIFICATIONS ===\nOnly read."}],
            "tools": [{"name": "Read", "description": "Reads a file."}],
            "messages": [
                {"role": "system", "content": "# Environment\n - Primary working directory: /p"},
                {"role": "user", "content": "Find where the parser is built."},
            ],
        })
    }

    #[test]
    fn read_only_subagents_are_recognized_on_their_first_request() {
        let r = explore_request();
        assert!(is_read_only_start(None, &r));
        assert!(is_read_only_start(Some("Explore"), &r));
        assert!(is_read_only_start(Some("Plan"), &r));
        assert!(
            !is_read_only_start(Some("general-purpose"), &r),
            "the header decides"
        );
        let mut plain = r.clone();
        plain["system"] = json!("You are a helpful agent.");
        assert!(!is_read_only_start(None, &plain));
        assert!(is_read_only_start(Some("Explore"), &plain));
        let mut later = r.clone();
        let m = later["messages"].as_array_mut().unwrap();
        m.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "Read", "input": {}}]}));
        m.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "x"}]}));
        assert!(!is_read_only_start(Some("Explore"), &later));
        assert!(!is_read_only_start(
            Some("Explore"),
            &json!({"messages": []})
        ));
        assert!(!is_read_only_start(None, &Value::Null));
    }

    #[test]
    fn plan_is_told_from_explore() {
        let explore = serde_json::to_vec(&explore_request()).unwrap();
        assert_eq!(read_only_agent(None, &explore), "Explore");
        assert_eq!(read_only_agent(Some("Plan"), &explore), "Plan");
        let mut plan = explore_request();
        plan["system"] = json!(
            "You are a software architect and planning specialist for Claude Code.\n=== CRITICAL: READ-ONLY MODE - NO FILE MODIFICATIONS ==="
        );
        let plan = serde_json::to_vec(&plan).unwrap();
        assert_eq!(read_only_agent(None, &plan), "Plan");
        assert_eq!(
            read_only_agent(Some("Explore"), &plan),
            "Explore",
            "the header decides"
        );
        assert_eq!(read_only_agent(None, b"{"), "Explore");
    }

    #[test]
    fn the_explore_prompt_carries_the_task() {
        let body = serde_json::to_vec(&explore_request()).unwrap();
        let p = explore_prompt(&body).unwrap();
        assert!(p.starts_with(EXPLORE_PREAMBLE));
        assert!(p.contains("READ-ONLY MODE") && p.contains("Find where the parser is built."));
        assert!(p.ends_with("answer with its final report."));
        assert!(explore_prompt(b"[]").is_err());
    }

    #[test]
    fn compaction_is_recognized_by_its_last_user_message() {
        assert!(is_compact(&compact_request()));
        let mut as_string = compact_request();
        as_string["messages"][2]["content"] =
            json!("Your task is to create a detailed summary of this conversation.");
        assert!(is_compact(&as_string));
        let mut earlier = compact_request();
        earlier["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role": "user", "content": "go on"}));
        assert!(!is_compact(&earlier));
        let mut assistant = compact_request();
        assistant["messages"][2]["role"] = json!("assistant");
        assert!(!is_compact(&assistant));
        assert!(!is_compact(&json!({"messages": []})));
        assert!(!is_compact(&Value::Null));
    }

    #[test]
    fn the_compact_prompt_keeps_the_instructions_last() {
        let body = serde_json::to_vec(&compact_request()).unwrap();
        let p = compact_prompt(&body, false).unwrap();
        assert!(p.starts_with(COMPACT_PREAMBLE) && p.contains(COMPACT_NO_TOOLS));
        let with_files = compact_prompt(&body, true).unwrap();
        assert!(with_files.contains(COMPACT_FILES) && !with_files.contains(COMPACT_NO_TOOLS));
        assert!(p.contains("build the parser"));
        let instructions = p.find(COMPACT_MARKER).unwrap();
        assert!(instructions > p.find("Built it.").unwrap());
        assert!(compact_prompt(b"[]", false).is_err());
    }

    #[test]
    fn the_advisor_prompt_carries_the_turn_so_far() {
        let body = serde_json::to_vec(&compact_request()).unwrap();
        let p =
            advisor_prompt(&body, &[json!({"type": "text", "text": "halfway"})], false).unwrap();
        assert!(p.starts_with(ADVISOR_SYSTEM) && p.contains(NO_TOOLS));
        let with_files = advisor_prompt(&body, &[], true).unwrap();
        assert!(with_files.contains(ADVISOR_FILES) && !with_files.contains(NO_TOOLS));
        assert!(with_files.contains("selectively"));
        assert!(p.contains("halfway"));
        assert!(p.ends_with("Give the executor your advice now."));
    }

    #[test]
    fn answers_are_messages_in_both_shapes() {
        let usage = AnswerUsage {
            input: 10,
            output: 5,
            cache_read: 2,
        };
        let m = message("msg_1", "claude-sonnet-5", "Summary.", &[], usage);
        assert_eq!(m["content"][0]["text"], "Summary.");
        assert_eq!(m["usage"]["output_tokens"], 5);

        let bytes = message_events("msg_1", "claude-sonnet-5", "line 1\nline 2", &[], usage);
        let mut events = Vec::new();
        let mut d = Decoder::new();
        d.push(&bytes, &mut events).unwrap();
        d.finish(&mut events).unwrap();
        let names: Vec<&str> = events.iter().map(|e| e.event.as_str()).collect();
        assert_eq!(
            names,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        let delta: Value = serde_json::from_str(&events[2].data).unwrap();
        assert_eq!(delta["delta"]["text"], "line 1\nline 2");
        assert_eq!(m["stop_reason"], "end_turn");
    }

    #[test]
    fn calls_become_tool_use_blocks() {
        let calls = [ToolUse {
            id: tool_use_id("ab", 1),
            name: "Edit".into(),
            input: json!({"file_path": "a.rs"}),
        }];
        let m = message(
            "msg_1",
            "claude-sonnet-5",
            "  ",
            &calls,
            AnswerUsage::default(),
        );
        assert_eq!(m["stop_reason"], "tool_use");
        assert_eq!(m["content"].as_array().unwrap().len(), 1, "no blank text");
        assert_eq!(m["content"][0]["input"]["file_path"], "a.rs");
        let m = message("m", "c", "Let me edit.", &calls, AnswerUsage::default());
        assert_eq!(m["content"][1]["type"], "tool_use");

        let bytes = message_events("msg_1", "c", "", &calls, AnswerUsage::default());
        let mut events = Vec::new();
        let mut d = Decoder::new();
        d.push(&bytes, &mut events).unwrap();
        d.finish(&mut events).unwrap();
        let data: Vec<Value> = events
            .iter()
            .map(|e| serde_json::from_str(&e.data).unwrap())
            .collect();
        assert_eq!(data[1]["content_block"]["type"], "tool_use");
        assert_eq!(data[1]["index"], 0);
        let input: Value =
            serde_json::from_str(data[2]["delta"]["partial_json"].as_str().unwrap()).unwrap();
        assert_eq!(input, calls[0].input);
        assert_eq!(data[4]["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn general_purpose_subagents_are_recognized_at_their_start() {
        let first = json!({"messages": [{"role": "user", "content": "fix it"}]});
        assert!(is_general_start(Some("general-purpose"), &first));
        assert!(!is_general_start(Some("Explore"), &first));
        assert!(!is_general_start(None, &first));
        let later = json!({"messages": [
            {"role": "user", "content": "fix it"},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "go"},
        ]});
        assert!(!is_general_start(Some("general-purpose"), &later));
        let body = serde_json::to_vec(&first).unwrap();
        let p = general_prompt(&body).unwrap();
        assert!(p.starts_with(GENERAL_PREAMBLE) && p.contains("fix it"));
    }
}
