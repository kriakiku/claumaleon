//! Claude Code's chat transcripts, read for people: which chats there are, their subagents,
//! and what each said and did.
//!
//! Claude Code keeps every chat as JSON lines in `~/.claude/projects/<dir>/<session>.jsonl`;
//! a chat's subagents are in `<session>/subagents/agent-<id>.jsonl` (workflow runs' in
//! `<session>/subagents/workflows/<run>/`), each with an `agent-<id>.meta.json` (its type,
//! description, model), and workflow runs are described in `<session>/workflows/<run>.json`.
//! The format is Claude Code's own and undocumented, so everything here is lenient: lines and
//! blocks of an unknown shape are skipped, never an error.
//!
//! Pure: the caller reads the files. [`TranscriptBuilder`] takes a transcript's lines as they
//! are appended and keeps the latest [`MAX_KEPT_ITEMS`] items, each cut to a size fit for a
//! screen ([`MAX_TEXT`], [`MAX_INPUT`], [`MAX_RESULT`]); [`TranscriptBuilder::view`] gives the
//! newest of them within a byte budget.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

#[cfg(test)]
mod tests;

/// The most text kept of one message or thought, in bytes.
pub const MAX_TEXT: usize = 32 * 1024;
/// The most of a tool call's input kept (pretty JSON), in bytes.
pub const MAX_INPUT: usize = 4 * 1024;
/// The most of a tool call's result kept, in bytes.
pub const MAX_RESULT: usize = 8 * 1024;
/// The longest one-line summary of a tool call, in bytes.
pub const MAX_SUMMARY: usize = 240;
/// Items a builder keeps; older ones are counted in [`Transcript::earlier`].
pub const MAX_KEPT_ITEMS: usize = 3000;
/// Lines longer than this (Claude Code also logs whole API requests) are skipped unread.
pub const MAX_LINE: usize = 16 * 1024 * 1024;
/// The longest title, prompt preview or name kept, in bytes.
pub const MAX_NAME: usize = 512;
/// The longest session, agent or workflow id accepted.
pub const MAX_ID: usize = 80;

/// One chat in the list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSummary {
    /// Claude Code's session id (the transcript's file name).
    pub session: String,
    /// Claude Code's project directory (`-Users-me-proj`) the transcript is in.
    pub dir: String,
    /// The working directory the chat ran in, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The chat's title (set by the user or Claude Code), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The user's latest prompt, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt: Option<String>,
    /// When the transcript last changed, milliseconds since the Unix epoch.
    pub updated_ms: u64,
    /// The transcript's size.
    pub bytes: u64,
    /// How many subagents it started.
    pub agents: u32,
    /// Whether it changed in the last moments (Claude Code is probably working on it).
    pub active: bool,
}

/// One subagent of a chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSummary {
    /// Its id (`agent-<id>.jsonl`).
    pub id: String,
    /// `Explore`, `general-purpose`, `workflow-subagent`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// What it was asked to do, in a few words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The model it ran on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The workflow run it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// The chat's tool call that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// Whether Claude Code marked it finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<bool>,
    /// When its transcript last changed, milliseconds since the Unix epoch.
    pub updated_ms: u64,
    /// Its transcript's size.
    pub bytes: u64,
    /// Whether it changed in the last moments.
    pub active: bool,
}

/// One workflow run of a chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSummary {
    /// Its run id (`wf_…`).
    pub id: String,
    /// The workflow's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What it is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// `running`, `completed`, `killed`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// How many agents it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_count: Option<u32>,
    /// How long it took, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// One thing in a transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    /// What the user (or, for a subagent, the chat that started it) wrote.
    User {
        /// The text.
        text: String,
        /// When, milliseconds since the Unix epoch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    /// What the model wrote.
    Assistant {
        /// The text.
        text: String,
        /// When.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    /// The model's thinking; empty when Claude Code did not keep it.
    Thinking {
        /// The text.
        text: String,
    },
    /// A tool call and, once it came, its result.
    Tool {
        /// The call's id.
        id: String,
        /// The tool.
        name: String,
        /// One line about what it does: the command, file, pattern, …
        summary: String,
        /// The input, as pretty JSON.
        input: String,
        /// The result's text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        /// Whether the result is an error.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        error: bool,
        /// The subagent it started.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        /// When it was called.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<u64>,
    },
    /// Something Claude Code added: reminders, harness texts, compaction.
    Note {
        /// The text.
        text: String,
    },
}

impl Item {
    /// About how many bytes it takes to send.
    fn weight(&self) -> usize {
        64 + match self {
            Self::User { text, .. }
            | Self::Assistant { text, .. }
            | Self::Thinking { text }
            | Self::Note { text } => text.len(),
            Self::Tool {
                id,
                name,
                summary,
                input,
                result,
                ..
            } => {
                id.len()
                    + name.len()
                    + summary.len()
                    + input.len()
                    + result.as_ref().map_or(0, String::len)
            }
        }
    }
}

/// The items to show, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    /// The newest items.
    pub items: Vec<Item>,
    /// How many items came before them and are not shown.
    pub earlier: u64,
}

/// A chat or subagent with its transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDetail {
    /// The chat.
    pub chat: ChatSummary,
    /// Its subagents, newest first.
    pub agents: Vec<AgentSummary>,
    /// Its workflow runs, newest first.
    pub workflows: Vec<WorkflowSummary>,
    /// The subagent whose transcript this is; the chat's own when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The transcript.
    pub transcript: Transcript,
}

/// What the lines say about the chat besides its items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatInfo {
    /// The title the user or Claude Code set (`custom-title`), latest first.
    pub title: Option<String>,
    /// The chat's name (`agent-name`).
    pub name: Option<String>,
    /// The title Claude Code generated (`ai-title`).
    pub ai_title: Option<String>,
    /// An older Claude Code's summary line.
    pub summary: Option<String>,
    /// The user's latest prompt (`last-prompt`).
    pub last_prompt: Option<String>,
    /// The user's first prompt.
    pub first_prompt: Option<String>,
    /// The working directory.
    pub cwd: Option<String>,
}

impl ChatInfo {
    /// The best title: the set one, the name, the generated one, then the summary.
    pub fn best_title(&self) -> Option<String> {
        self.title
            .clone()
            .or_else(|| self.name.clone())
            .or_else(|| self.ai_title.clone())
            .or_else(|| self.summary.clone())
    }

    /// Fills what `self` lacks from `other`.
    pub fn or(mut self, other: ChatInfo) -> ChatInfo {
        self.title = self.title.or(other.title);
        self.name = self.name.or(other.name);
        self.ai_title = self.ai_title.or(other.ai_title);
        self.summary = self.summary.or(other.summary);
        self.last_prompt = self.last_prompt.or(other.last_prompt);
        self.first_prompt = self.first_prompt.or(other.first_prompt);
        self.cwd = self.cwd.or(other.cwd);
        self
    }
}

/// Whether `id` can be a session, agent or workflow id (and so a safe file name part):
/// 1 to [`MAX_ID`] ASCII letters, digits, `-` and `_`.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `s` cut to at most `max` bytes on a character boundary, with `…` when cut.
pub fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

fn one_line(s: &str, max: usize) -> String {
    let line: String = s.split_whitespace().take(200).collect::<Vec<_>>().join(" ");
    cut(&line, max)
}

/// The text of a `custom-title.json` beside a transcript.
pub fn custom_title(bytes: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let t = v.get("customTitle")?.as_str()?.trim();
    (!t.is_empty()).then(|| one_line(t, MAX_NAME))
}

fn text_field(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| one_line(s, MAX_NAME))
}

/// Fills `agent` from its `agent-<id>.meta.json`.
pub fn agent_meta(bytes: &[u8], agent: &mut AgentSummary) {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    agent.agent_type = text_field(&v, "agentType");
    agent.description = text_field(&v, "description");
    agent.model = text_field(&v, "model");
    agent.tool_use_id = text_field(&v, "toolUseId").filter(|t| is_id(t));
    agent.finished = v.get("finished").and_then(Value::as_bool);
}

/// A workflow run from its `<run>.json`.
pub fn workflow(id: &str, bytes: &[u8]) -> WorkflowSummary {
    let mut w = WorkflowSummary {
        id: id.to_owned(),
        ..WorkflowSummary::default()
    };
    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
        w.name = text_field(&v, "workflowName");
        w.summary = text_field(&v, "summary");
        w.status = text_field(&v, "status");
        w.agent_count = v
            .get("agentCount")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        w.duration_ms = v.get("durationMs").and_then(Value::as_u64);
    }
    w
}

/// The one line that says most about a tool call.
pub fn tool_summary(input: &Value) -> String {
    const KEYS: &[&str] = &[
        "command",
        "file_path",
        "notebook_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
        "skill",
        "prompt",
        "message",
    ];
    let picked = KEYS
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .or_else(|| {
            input
                .as_object()
                .and_then(|o| o.values().find_map(Value::as_str))
        })
        .unwrap_or_default();
    one_line(picked, MAX_SUMMARY)
}

/// The text of a tool result's `content` (a string, or text and image blocks).
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => cut(s, MAX_RESULT),
        Some(Value::Array(blocks)) => {
            let mut out = String::new();
            for b in blocks {
                if out.len() > MAX_RESULT {
                    break;
                }
                let part = match b.get("type").and_then(Value::as_str) {
                    Some("text") => b.get("text").and_then(Value::as_str).unwrap_or_default(),
                    Some("image") => "[image]",
                    _ => continue,
                };
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(part);
            }
            cut(&out, MAX_RESULT)
        }
        Some(other @ Value::Object(_)) => cut(&other.to_string(), MAX_RESULT),
        _ => String::new(),
    }
}

/// Texts Claude Code itself puts in the user's place.
fn is_note(text: &str) -> bool {
    let t = text.trim_start();
    [
        "<system-reminder",
        "<local-command",
        "<command-",
        "<task-notification",
        "<agent-message",
        "[Workflow harness",
        "[handback",
        "[Subagent hand-back",
        "Caveat: ",
        "The coordinator sent a message",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "isSidechain", default)]
    sidechain: bool,
    #[serde(rename = "isMeta", default)]
    meta: bool,
    #[serde(rename = "isCompactSummary", default)]
    compact_summary: bool,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(borrow, default)]
    message: Option<&'a RawValue>,
    #[serde(rename = "toolUseResult", borrow, default)]
    tool_use_result: Option<&'a RawValue>,
    #[serde(rename = "customTitle", default)]
    custom_title: Option<String>,
    #[serde(rename = "agentName", default)]
    agent_name: Option<String>,
    #[serde(rename = "aiTitle", default)]
    ai_title: Option<String>,
    #[serde(rename = "lastPrompt", default)]
    last_prompt: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.map(|s| one_line(&s, MAX_NAME)).filter(|s| !s.is_empty())
}

/// Builds a transcript from its lines as they are appended.
#[derive(Debug, Clone)]
pub struct TranscriptBuilder {
    sidechain: bool,
    items: VecDeque<Item>,
    /// Items dropped from the front.
    dropped: u64,
    /// Tool calls waiting for their result: id → absolute index.
    open: HashMap<String, u64>,
    info: ChatInfo,
}

impl TranscriptBuilder {
    /// A builder for a chat's transcript, or with `sidechain` a subagent's (a chat's own
    /// transcript skips the subagent lines older Claude Code versions wrote into it).
    pub fn new(sidechain: bool) -> Self {
        Self {
            sidechain,
            items: VecDeque::new(),
            dropped: 0,
            open: HashMap::new(),
            info: ChatInfo::default(),
        }
    }

    /// What the lines said about the chat.
    pub fn info(&self) -> &ChatInfo {
        &self.info
    }

    /// Items seen so far, kept or not.
    pub fn total(&self) -> u64 {
        self.dropped + self.items.len() as u64
    }

    /// Reads the complete lines of `bytes`; returns how many bytes that was (up to the last
    /// newline), so the caller can pass the rest again with what follows.
    pub fn push(&mut self, bytes: &[u8]) -> usize {
        let Some(last) = bytes.iter().rposition(|b| *b == b'\n') else {
            return 0;
        };
        for line in bytes[..last].split(|b| *b == b'\n') {
            self.line(line);
        }
        last + 1
    }

    /// Reads one line (without its newline).
    pub fn line(&mut self, line: &[u8]) {
        if line.len() > MAX_LINE || line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let Ok(l) = serde_json::from_slice::<Line<'_>>(line) else {
            return;
        };
        match l.kind.as_str() {
            "custom-title" => {
                if let Some(t) = nonempty(l.custom_title) {
                    self.info.title = Some(t);
                }
            }
            "ai-title" => {
                if let Some(t) = nonempty(l.ai_title) {
                    self.info.ai_title = Some(t);
                }
            }
            "agent-name" => {
                if let Some(t) = nonempty(l.agent_name) {
                    self.info.name = Some(t);
                }
            }
            "summary" => {
                if let Some(t) = nonempty(l.summary) {
                    self.info.summary = Some(t);
                }
            }
            "last-prompt" => {
                if let Some(t) = nonempty(l.last_prompt) {
                    self.info.last_prompt = Some(t);
                }
            }
            "system" if l.subtype.as_deref() == Some("compact_boundary") => {
                self.add(Item::Note {
                    text: "Conversation compacted".to_owned(),
                });
            }
            "user" | "assistant" => self.message(&l),
            _ => {}
        }
    }

    fn message(&mut self, l: &Line<'_>) {
        if l.sidechain && !self.sidechain {
            return;
        }
        if let Some(cwd) = l.cwd.as_deref().filter(|c| !c.is_empty()) {
            self.info.cwd = Some(cut(cwd, MAX_NAME));
        }
        let Some(message) = l
            .message
            .and_then(|m| serde_json::from_str::<Value>(m.get()).ok())
        else {
            return;
        };
        let at_ms = l.timestamp.as_deref().and_then(claumaleon_usage::time_ms);
        let user = l.kind == "user";
        let agent = l
            .tool_use_result
            .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
            .and_then(|r| r.get("agentId")?.as_str().map(str::to_owned))
            .filter(|a| is_id(a));
        match message.get("content") {
            Some(Value::String(text)) => self.text(user, text, l, at_ms),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    self.block(user, b, l, at_ms, agent.as_deref());
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, user: bool, text: &str, l: &Line<'_>, at_ms: Option<u64>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let item = if !user {
            Item::Assistant {
                text: cut(text, MAX_TEXT),
                at_ms,
            }
        } else if l.compact_summary {
            Item::Note {
                text: cut(&format!("Compaction summary:\n{text}"), MAX_TEXT),
            }
        } else if l.meta || is_note(text) {
            Item::Note {
                text: cut(text, MAX_TEXT),
            }
        } else {
            if self.info.first_prompt.is_none() {
                self.info.first_prompt = Some(one_line(text, MAX_NAME));
            }
            Item::User {
                text: cut(text, MAX_TEXT),
                at_ms,
            }
        };
        self.add(item);
    }

    fn block(
        &mut self,
        user: bool,
        b: &Value,
        l: &Line<'_>,
        at_ms: Option<u64>,
        agent: Option<&str>,
    ) {
        let kind = b.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "text" => {
                let text = b.get("text").and_then(Value::as_str).unwrap_or_default();
                self.text(user, text, l, at_ms);
            }
            "image" if user => self.add(Item::User {
                text: "[image]".to_owned(),
                at_ms,
            }),
            "thinking" | "redacted_thinking" if !user => {
                let text = b
                    .get("thinking")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.add(Item::Thinking {
                    text: cut(text.trim(), MAX_TEXT),
                });
            }
            "tool_use" | "server_tool_use" if !user => {
                let Some(id) = b.get("id").and_then(Value::as_str) else {
                    return;
                };
                let input = b.get("input").cloned().unwrap_or(Value::Null);
                let pretty = serde_json::to_string_pretty(&input).unwrap_or_default();
                let index = self.total();
                self.add(Item::Tool {
                    id: cut(id, MAX_ID),
                    name: cut(
                        b.get("name").and_then(Value::as_str).unwrap_or("tool"),
                        MAX_NAME,
                    ),
                    summary: tool_summary(&input),
                    input: cut(&pretty, MAX_INPUT),
                    result: None,
                    error: false,
                    agent: None,
                    at_ms,
                });
                self.open.insert(cut(id, MAX_ID), index);
                if self.open.len() > MAX_KEPT_ITEMS * 2 {
                    let dropped = self.dropped;
                    self.open.retain(|_, i| *i >= dropped);
                }
            }
            k if k == "tool_result" || k.ends_with("_tool_result") => {
                let Some(id) = b.get("tool_use_id").and_then(Value::as_str) else {
                    return;
                };
                let Some(index) = self.open.remove(id) else {
                    return;
                };
                let Some(at) = index.checked_sub(self.dropped) else {
                    return;
                };
                let text = result_text(b.get("content"));
                let failed = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                if let Some(Item::Tool {
                    result,
                    error,
                    agent: started,
                    ..
                }) = usize::try_from(at).ok().and_then(|i| self.items.get_mut(i))
                {
                    *result = Some(text);
                    *error = failed;
                    if let Some(a) = agent {
                        *started = Some(a.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    fn add(&mut self, item: Item) {
        self.items.push_back(item);
        while self.items.len() > MAX_KEPT_ITEMS {
            self.items.pop_front();
            self.dropped += 1;
        }
    }

    /// The newest items, at most `max_items` of them and about `max_bytes` (at least one).
    pub fn view(&self, max_items: usize, max_bytes: usize) -> Transcript {
        let mut used = 0;
        let mut take = 0;
        for item in self.items.iter().rev().take(max_items) {
            used += item.weight();
            if take > 0 && used > max_bytes {
                break;
            }
            take += 1;
        }
        let start = self.items.len() - take;
        Transcript {
            items: self.items.iter().skip(start).cloned().collect(),
            earlier: self.dropped + start as u64,
        }
    }
}

impl Transcript {
    /// Links the tool calls that started the `agents` (by their `tool_use_id`) to them.
    pub fn link_agents(&mut self, agents: &[AgentSummary]) {
        let by_call: HashMap<&str, &str> = agents
            .iter()
            .filter_map(|a| Some((a.tool_use_id.as_deref()?, a.id.as_str())))
            .collect();
        for item in &mut self.items {
            if let Item::Tool { id, agent, .. } = item
                && agent.is_none()
                && let Some(a) = by_call.get(id.as_str())
            {
                *agent = Some((*a).to_owned());
            }
        }
    }
}
