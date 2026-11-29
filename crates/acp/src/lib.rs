//! A minimal client of the Agent Client Protocol (ACP, protocol version 1): JSON-RPC 2.0, one
//! message per line, over any byte stream (the caller runs the agent, for example
//! `agy acp`, and hands over its stdout and stdin).
//!
//! It does exactly what handing a task to an agent needs: start, open a session, set its
//! options, send one text prompt and collect the agent's text. The client offers the agent no
//! file system and no terminal, and answers permission requests with the agent's own
//! "reject" option, except, when its [`Permissions`] say so, a shell command that only reads
//! ([`commands::is_read_only`]) and does not ask to leave the agent's sandbox. What the agent
//! may do without asking (Antigravity reads files in the session's working directory and
//! searches the web) is its own; the answer counts the tool calls it made and those that
//! changed something without being allowed, so the caller can refuse such an answer. Lines
//! and the collected answer are bounded.

pub mod commands;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The ACP protocol version spoken.
pub const PROTOCOL_VERSION: u64 = 1;

/// The longest line accepted from the agent, in bytes.
pub const MAX_LINE: usize = 8 * 1024 * 1024;

/// The longest answer collected, in bytes.
pub const MAX_ANSWER: usize = 1024 * 1024;

/// The most steps a turn's trace keeps.
pub const MAX_STEPS: usize = 300;

/// The most thought and message text a turn's trace keeps, in bytes.
pub const MAX_TRACE_TEXT: usize = 32 * 1024;

/// The longest tool title or path kept, in bytes.
pub const MAX_STEP_LABEL: usize = 512;

/// The most paths kept per tool call.
pub const MAX_STEP_PATHS: usize = 8;

/// The most commands allowed in one turn; later ones are refused.
pub const MAX_ALLOWED: usize = 200;

/// Which permission requests the client grants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Permissions {
    /// None: every request gets the agent's "reject" option.
    #[default]
    Deny,
    /// Shell commands that only read ([`commands::is_read_only`]) and do not ask to bypass
    /// the agent's sandbox (Antigravity's `BypassSandbox`) run once each; everything else is
    /// refused. Meant for an agent started sandboxed (`agy acp --sandbox`), so that even a
    /// command the check misjudges cannot write the project or reach the network.
    ReadCommands,
}

/// One step of the agent's turn, as it showed it: what it thought, what it wrote and which
/// tools it called. Tool output (file contents) is not kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    /// Thinking it showed (consecutive chunks joined).
    Thought {
        /// The text.
        text: String,
    },
    /// Text it wrote (consecutive chunks joined).
    Message {
        /// The text.
        text: String,
    },
    /// A tool call.
    Tool {
        /// The agent's id for it.
        id: String,
        /// What it does, for people (`File main.rs`, `ls -la`).
        title: String,
        /// Its kind (`read`, `search`, `execute`, …).
        kind: String,
        /// Its last status (`pending`, `in_progress`, `completed`, `failed`).
        status: String,
        /// The files it named.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
        /// The client refused the agent's permission request for it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        denied: bool,
    },
    /// The trace reached [`MAX_STEPS`] or [`MAX_TRACE_TEXT`]; later steps are not kept.
    Cut,
}

fn label(s: &str) -> String {
    let mut end = s.len().min(MAX_STEP_LABEL);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// The JSON-RPC error code ACP agents answer with when they need a sign-in first.
pub const AUTH_REQUIRED: i64 = -32000;

/// Antigravity's sign-in methods (`authenticate`).
pub mod auth {
    /// A browser sign-in with a personal Google account; the agent opens the browser and
    /// listens on a loopback port for the redirect.
    pub const GOOGLE: &str = "oauth-personal";
    /// The key in the agent's `GEMINI_API_KEY` environment variable.
    pub const GEMINI_API_KEY: &str = "gemini-api-key";
}

/// JSON-RPC's "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

/// Why a conversation with the agent failed. Never carries prompt or answer text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AcpError {
    /// Reading from or writing to the agent failed.
    #[error("the agent's stream failed")]
    Io,
    /// The agent closed its output.
    #[error("the agent exited")]
    Closed,
    /// A line or the answer grew over its bound.
    #[error("the agent's output is too large")]
    TooLarge,
    /// A line is not a JSON-RPC message, or a result lacks what it must carry.
    #[error("the agent sent a malformed message")]
    Malformed,
    /// The agent answered a request with an error.
    #[error("the agent refused: {message} ({code})")]
    Remote {
        /// The JSON-RPC error code.
        code: i64,
        /// The agent's message, at most 300 characters.
        message: String,
    },
}

/// One message from the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The answer to one of our requests.
    Response {
        /// The id of our request.
        id: Value,
        /// Its result, or the agent's error as [`AcpError::Remote`].
        result: Result<Value, AcpError>,
    },
    /// A request of the agent to the client.
    Request {
        /// Its id, echoed in the answer.
        id: Value,
        /// The method.
        method: String,
        /// The parameters (`null` when absent).
        params: Value,
    },
    /// A notification of the agent.
    Notification {
        /// The method.
        method: String,
        /// The parameters (`null` when absent).
        params: Value,
    },
}

/// Decodes one line (without its newline).
pub fn decode(line: &[u8]) -> Result<Incoming, AcpError> {
    if line.len() > MAX_LINE {
        return Err(AcpError::TooLarge);
    }
    let Value::Object(mut m) = serde_json::from_slice(line).map_err(|_| AcpError::Malformed)?
    else {
        return Err(AcpError::Malformed);
    };
    let params = m.remove("params").unwrap_or(Value::Null);
    let method = match m.remove("method") {
        Some(Value::String(s)) => Some(s),
        Some(_) => return Err(AcpError::Malformed),
        None => None,
    };
    match (m.remove("id"), method) {
        (Some(id), Some(method)) => Ok(Incoming::Request { id, method, params }),
        (None, Some(method)) => Ok(Incoming::Notification { method, params }),
        (Some(id), None) => {
            let result = match (m.remove("result"), m.remove("error")) {
                (Some(r), None) => Ok(r),
                (None, Some(e)) => Err(remote(&e)),
                _ => return Err(AcpError::Malformed),
            };
            Ok(Incoming::Response { id, result })
        }
        (None, None) => Err(AcpError::Malformed),
    }
}

fn remote(e: &Value) -> AcpError {
    AcpError::Remote {
        code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(300)
            .collect(),
    }
}

/// Who the agent is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentInfo {
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// One choice of a session option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The value to set.
    pub value: String,
    /// Its name for people.
    pub name: String,
}

/// A session option the agent offers (`model`, `thought_level`, …).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOption {
    /// Its id.
    pub id: String,
    /// The value in force.
    pub current: String,
    /// What it can be set to.
    pub choices: Vec<Choice>,
}

/// An open session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Its id.
    pub id: String,
    /// The options it offers.
    pub options: Vec<SessionOption>,
    /// The account's plan, when the agent says (Antigravity's `_meta.antigravity.tier.name`).
    pub plan: Option<String>,
}

impl Session {
    /// The value in force of option `id`.
    pub fn current(&self, id: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.current.as_str())
    }
}

/// Token counts the agent reports for a prompt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Prompt tokens not read from a cache.
    pub input: u64,
    /// Generated tokens without thinking.
    pub output: u64,
    /// Thinking tokens.
    pub thought: u64,
    /// Prompt tokens read from a cache.
    pub cache_read: u64,
}

/// The agent's answer to a prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    /// Its text: the message chunks joined.
    pub text: String,
    /// Why the turn ended (`end_turn`, `max_tokens`, `refusal`, `cancelled`, …).
    pub stop_reason: String,
    /// Token counts.
    pub usage: Usage,
    /// How many permission requests (tool calls) were denied.
    pub denied: u32,
    /// How many tool calls the agent started.
    pub tool_calls: u32,
    /// How many tool calls that change things (kinds `edit`, `delete`, `move`, `execute`)
    /// completed without being allowed: none should.
    pub changed: u32,
    /// How many permission requests (read-only commands) were allowed.
    pub allowed: u32,
    /// Where in `text` the last tool call started: what the agent wrote before it is
    /// narration ("let me read …"), not the answer.
    pub after_tools: usize,
    /// The turn step by step, bounded ([`MAX_STEPS`], [`MAX_TRACE_TEXT`]).
    pub steps: Vec<Step>,
    trace_text: usize,
    /// The tool calls allowed, by id: their completion changes nothing.
    allowed_ids: Vec<String>,
}

impl Answer {
    fn cut(&self) -> bool {
        matches!(self.steps.last(), Some(Step::Cut))
    }

    /// Appends thought or message text, joined to the previous step of the same sort.
    fn trace_text(&mut self, thought: bool, text: &str) {
        if self.cut() || text.is_empty() {
            return;
        }
        let room = MAX_TRACE_TEXT.saturating_sub(self.trace_text);
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let part = &text[..end];
        self.trace_text += part.len();
        if !part.is_empty() {
            let full = self.steps.len() + 1 >= MAX_STEPS;
            match self.steps.last_mut() {
                Some(Step::Thought { text }) if thought => text.push_str(part),
                Some(Step::Message { text }) if !thought => text.push_str(part),
                _ if full => self.steps.push(Step::Cut),
                _ => {
                    let text = part.to_owned();
                    self.steps.push(if thought {
                        Step::Thought { text }
                    } else {
                        Step::Message { text }
                    });
                }
            }
        }
        if end < text.len() && !self.cut() {
            self.steps.push(Step::Cut);
        }
    }

    /// Adds or updates the tool call `update` describes.
    fn trace_tool(&mut self, update: &Value) {
        let s = |k: &str| update.get(k).and_then(Value::as_str);
        let id = s("toolCallId").unwrap_or("");
        let found = self.steps.iter_mut().rev().find_map(|step| match step {
            Step::Tool { id: i, .. } if !id.is_empty() && i == id => Some(step),
            _ => None,
        });
        let paths = || -> Vec<String> {
            update
                .get("locations")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|l| l.get("path").and_then(Value::as_str))
                .take(MAX_STEP_PATHS)
                .map(label)
                .collect()
        };
        if let Some(Step::Tool {
            title,
            kind,
            status,
            paths: p,
            ..
        }) = found
        {
            if let Some(t) = s("title") {
                *title = label(t);
            }
            if let Some(k) = s("kind") {
                *kind = label(k);
            }
            if let Some(st) = s("status") {
                *status = label(st);
            }
            let more = paths();
            if !more.is_empty() {
                *p = more;
            }
            return;
        }
        if self.cut() {
            return;
        }
        if self.steps.len() + 1 >= MAX_STEPS {
            self.steps.push(Step::Cut);
            return;
        }
        self.steps.push(Step::Tool {
            id: label(id),
            title: label(s("title").unwrap_or("")),
            kind: label(s("kind").unwrap_or("")),
            status: label(s("status").unwrap_or("")),
            paths: paths(),
            denied: false,
        });
    }

    fn trace_denied(&mut self, params: &Value) {
        let Some(call) = params.get("toolCall") else {
            return;
        };
        self.trace_tool(call);
        let id = call.get("toolCallId").and_then(Value::as_str).unwrap_or("");
        if let Some(Step::Tool { denied, .. }) = self
            .steps
            .iter_mut()
            .rev()
            .find(|s| matches!(s, Step::Tool { id: i, .. } if i == id))
        {
            *denied = true;
        }
    }
}

/// Sees the trace while the turn goes on.
pub type Observer<'a> = &'a mut (dyn FnMut(&[Step]) + Send);

/// What a call collects: the answer, and who follows its trace.
struct Turn<'a, 'b> {
    answer: &'a mut Answer,
    observe: Option<Observer<'b>>,
}

/// Tool call kinds that change files or run commands.
pub const CHANGING_KINDS: &[&str] = &["edit", "delete", "move", "execute"];

impl Answer {
    /// How many of its tool calls got nothing: refused or failed (a read outside the
    /// sandbox fails without asking). Counted from the kept steps.
    pub fn blocked(&self) -> u32 {
        let n = self
            .steps
            .iter()
            .filter(
                |s| matches!(s, Step::Tool { status, denied, .. } if *denied || status == "failed"),
            )
            .count();
        u32::try_from(n).unwrap_or(u32::MAX).max(self.denied)
    }

    /// Adds a later turn of the same session: its text and steps after these, the counts
    /// summed. The steps stay within [`MAX_STEPS`].
    pub fn and_then(&mut self, later: Answer) {
        let base = self.text.len();
        self.text.push_str(&later.text);
        self.after_tools = base + later.after_tools;
        self.stop_reason = later.stop_reason;
        self.usage.input += later.usage.input;
        self.usage.output += later.usage.output;
        self.usage.thought += later.usage.thought;
        self.usage.cache_read += later.usage.cache_read;
        self.denied += later.denied;
        self.tool_calls += later.tool_calls;
        self.changed += later.changed;
        self.allowed += later.allowed;
        self.allowed_ids.extend(later.allowed_ids);
        for step in later.steps {
            if self.cut() {
                break;
            }
            if self.steps.len() + 1 >= MAX_STEPS {
                self.steps.push(Step::Cut);
                break;
            }
            self.steps.push(step);
        }
    }

    /// The answer proper: the text after the last tool call, or all of it when that part is
    /// empty.
    pub fn final_text(&self) -> &str {
        let tail = self.text.get(self.after_tools..).unwrap_or("");
        if tail.trim().is_empty() {
            &self.text
        } else {
            tail
        }
    }
}

/// A client talking to one agent over `reader` (its output) and `writer` (its input).
pub struct Client<R, W> {
    reader: BufReader<R>,
    writer: W,
    next_id: u64,
    permissions: Permissions,
    mcp_tools: Option<String>,
}

/// An MCP server the agent starts for a session (stdio transport).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// Its name; the agent names its tools after it (Antigravity: `mcp_<name>_<tool>`).
    pub name: String,
    /// The program to run.
    pub command: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Environment variables set for it.
    pub env: Vec<(String, String)>,
}

impl McpServer {
    fn to_json(&self) -> Value {
        let env: Vec<Value> = self
            .env
            .iter()
            .map(|(k, v)| json!({"name": k, "value": v}))
            .collect();
        json!({"name": self.name, "command": self.command, "args": self.args, "env": env})
    }
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Client<R, W> {
    /// A client over the agent's streams.
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 0,
            permissions: Permissions::Deny,
            mcp_tools: None,
        }
    }

    /// The client, also granting (once each) the calls of tools whose name starts with
    /// `prefix`: the tools of an MCP server the caller offered with
    /// [`Client::new_session_with`] and serves itself (Antigravity names them
    /// `mcp_<server>_<tool>`). Such calls are not limited by [`MAX_ALLOWED`]: the server
    /// decides about each.
    pub fn with_mcp_tools(mut self, prefix: impl Into<String>) -> Self {
        self.mcp_tools = Some(prefix.into()).filter(|p: &String| !p.is_empty());
        self
    }

    /// The client, granting `permissions`.
    pub fn with_permissions(mut self, permissions: Permissions) -> Self {
        self.permissions = permissions;
        self
    }

    /// Starts the protocol, offering no file system and no terminal.
    pub async fn initialize(&mut self) -> Result<AgentInfo, AcpError> {
        let r = self
            .call(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
                    "clientInfo": {"name": "claumaleon", "version": env!("CARGO_PKG_VERSION")},
                }),
                None,
            )
            .await?;
        let info = r.get("agentInfo");
        let text = |k: &str| {
            info.and_then(|i| i.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        Ok(AgentInfo {
            name: text("name"),
            version: text("version"),
        })
    }

    /// Signs in with `method` (see [`auth`]). A browser sign-in answers only once the user
    /// finished it in the browser, so callers bound it with a timeout.
    pub async fn authenticate(&mut self, method: &str) -> Result<(), AcpError> {
        self.call("authenticate", json!({"methodId": method}), None)
            .await
            .map(drop)
    }

    /// Signs out, forgetting the stored credentials (shared with the agent's other apps).
    pub async fn logout(&mut self) -> Result<(), AcpError> {
        self.call("logout", json!({}), None).await.map(drop)
    }

    /// Opens a session working in `cwd` (an absolute path), without MCP servers.
    pub async fn new_session(&mut self, cwd: &str) -> Result<Session, AcpError> {
        self.new_session_with(cwd, &[]).await
    }

    /// Opens a session working in `cwd` (an absolute path), whose agent starts `servers`.
    pub async fn new_session_with(
        &mut self,
        cwd: &str,
        servers: &[McpServer],
    ) -> Result<Session, AcpError> {
        let servers: Vec<Value> = servers.iter().map(McpServer::to_json).collect();
        let r = self
            .call(
                "session/new",
                json!({"cwd": cwd, "mcpServers": servers}),
                None,
            )
            .await?;
        let id = r
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or(AcpError::Malformed)?
            .to_owned();
        let plan = r
            .pointer("/_meta/antigravity/tier/name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(Session {
            id,
            options: options(&r),
            plan,
        })
    }

    /// Sets option `option` of `session` to `value`.
    pub async fn set_option(
        &mut self,
        session: &str,
        option: &str,
        value: &str,
    ) -> Result<(), AcpError> {
        self.call(
            "session/set_config_option",
            json!({"sessionId": session, "configId": option, "value": value}),
            None,
        )
        .await
        .map(drop)
    }

    /// Sends `text` as one prompt and waits for the end of the turn.
    pub async fn prompt(&mut self, session: &str, text: &str) -> Result<Answer, AcpError> {
        self.prompt_observed(session, text, None).await
    }

    /// [`Client::prompt`], showing `observe` the trace ([`Answer::steps`]) after every
    /// change.
    pub async fn prompt_observed(
        &mut self,
        session: &str,
        text: &str,
        observe: Option<Observer<'_>>,
    ) -> Result<Answer, AcpError> {
        let mut answer = Answer::default();
        let r = self
            .call(
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]}),
                Some(Turn {
                    answer: &mut answer,
                    observe,
                }),
            )
            .await?;
        answer.stop_reason = r
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let n = |k: &str| r.pointer(&format!("/usage/{k}")).and_then(Value::as_u64);
        answer.usage = Usage {
            input: n("inputTokens").unwrap_or(0),
            output: n("outputTokens").unwrap_or(0),
            thought: n("thoughtTokens").unwrap_or(0),
            cache_read: n("cachedReadTokens").unwrap_or(0),
        };
        Ok(answer)
    }

    /// Closes `session`.
    pub async fn close(&mut self, session: &str) -> Result<(), AcpError> {
        self.call("session/close", json!({"sessionId": session}), None)
            .await
            .map(drop)
    }

    async fn write(&mut self, message: &Value) -> Result<(), AcpError> {
        let mut line = serde_json::to_vec(message).map_err(|_| AcpError::Malformed)?;
        line.push(b'\n');
        self.writer
            .write_all(&line)
            .await
            .map_err(|_| AcpError::Io)?;
        self.writer.flush().await.map_err(|_| AcpError::Io)
    }

    async fn read(&mut self) -> Result<Incoming, AcpError> {
        loop {
            let mut line = Vec::new();
            let limit = MAX_LINE as u64 + 1;
            let n = (&mut self.reader)
                .take(limit)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| AcpError::Io)?;
            if n == 0 {
                return Err(AcpError::Closed);
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            } else if line.len() > MAX_LINE {
                return Err(AcpError::TooLarge);
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            return decode(&line);
        }
    }

    /// Sends a request and serves the agent until its answer arrives. Session updates go to
    /// `turn` when it is `Some`.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        mut turn: Option<Turn<'_, '_>>,
    ) -> Result<Value, AcpError> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        loop {
            match self.read().await? {
                Incoming::Response { id: got, result } if got.as_u64() == Some(id) => {
                    return result;
                }
                Incoming::Response { .. } => {}
                Incoming::Notification { method, params } => {
                    if method == "session/update"
                        && let Some(t) = turn.as_mut()
                    {
                        let before = (t.answer.steps.len(), t.answer.trace_text);
                        collect(t.answer, &params)?;
                        let changed = before != (t.answer.steps.len(), t.answer.trace_text)
                            || is_tool_update(&params);
                        if changed && let Some(o) = t.observe.as_mut() {
                            o(&t.answer.steps);
                        }
                    }
                }
                Incoming::Request { id, method, params } => {
                    let reply = if method == "session/request_permission" {
                        let mcp = turn
                            .is_some()
                            .then(|| grant_mcp(self.mcp_tools.as_deref(), &params))
                            .flatten();
                        let granted = turn.as_ref().filter(|_| mcp.is_none()).and_then(|t| {
                            (t.answer.allowed_ids.len() < MAX_ALLOWED)
                                .then(|| grant(self.permissions, &params))
                                .flatten()
                        });
                        if let Some(t) = turn.as_mut() {
                            if mcp.is_some() {
                                t.answer.allowed += 1;
                                t.answer
                                    .trace_tool(params.get("toolCall").unwrap_or(&Value::Null));
                            } else if granted.is_some() {
                                t.answer.allowed += 1;
                                let call = params.get("toolCall").unwrap_or(&Value::Null);
                                t.answer.trace_tool(call);
                                let id = call.get("toolCallId").and_then(Value::as_str);
                                t.answer.allowed_ids.push(id.unwrap_or("").to_owned());
                            } else {
                                t.answer.denied += 1;
                                t.answer.trace_denied(&params);
                            }
                            if let Some(o) = t.observe.as_mut() {
                                o(&t.answer.steps);
                            }
                        }
                        let outcome = mcp.or(granted).unwrap_or_else(|| deny(&params));
                        json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": id, "error": {"code": METHOD_NOT_FOUND, "message": "not offered by this client"}})
                    };
                    self.write(&reply).await?;
                }
            }
        }
    }
}

/// The outcome that denies a permission request: the agent's first "reject" option, else
/// cancelling the request.
fn deny(params: &Value) -> Value {
    let reject = params
        .get("options")
        .and_then(Value::as_array)
        .and_then(|os| {
            os.iter().find(|o| {
                o.get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| k.starts_with("reject"))
            })
        })
        .and_then(|o| o.get("optionId"))
        .and_then(Value::as_str);
    match reject {
        Some(id) => json!({"outcome": "selected", "optionId": id}),
        None => json!({"outcome": "cancelled"}),
    }
}

/// The outcome that grants a permission request when `permissions` allow it: the agent's
/// "allow once" option; `None` to deny it.
fn grant(permissions: Permissions, params: &Value) -> Option<Value> {
    if permissions != Permissions::ReadCommands {
        return None;
    }
    let call = params.get("toolCall")?;
    if call.get("kind").and_then(Value::as_str) != Some("execute") {
        return None;
    }
    let id = call.get("toolCallId").and_then(Value::as_str)?;
    if id.is_empty() {
        return None;
    }
    let input = call.get("rawInput")?.as_object()?;
    // Antigravity asks for this after the sandbox stopped a command: never.
    if input
        .get("BypassSandbox")
        .is_some_and(|b| b != &Value::Bool(false))
    {
        return None;
    }
    let line = input.get("CommandLine").and_then(Value::as_str)?;
    if !commands::is_read_only(line) {
        return None;
    }
    allow_once(params)
}

/// The outcome that grants a call of a tool named with `prefix` (see
/// [`Client::with_mcp_tools`]): the agent's "allow once" option; `None` otherwise.
fn grant_mcp(prefix: Option<&str>, params: &Value) -> Option<Value> {
    let prefix = prefix?;
    let call = params.get("toolCall")?;
    let name = call.get("name").and_then(Value::as_str)?;
    if !name.starts_with(prefix) || name.len() == prefix.len() {
        return None;
    }
    allow_once(params)
}

fn allow_once(params: &Value) -> Option<Value> {
    let option = params
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"))?
        .get("optionId")
        .and_then(Value::as_str)?;
    Some(json!({"outcome": "selected", "optionId": option}))
}

fn is_tool_update(params: &Value) -> bool {
    params
        .pointer("/update/sessionUpdate")
        .and_then(Value::as_str)
        == Some("tool_call_update")
}

fn collect(answer: &mut Answer, params: &Value) -> Result<(), AcpError> {
    let Some(update) = params.get("update") else {
        return Ok(());
    };
    let kind = update.get("kind").and_then(Value::as_str).unwrap_or("");
    let changing = CHANGING_KINDS.contains(&kind);
    match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("agent_message_chunk") => {}
        Some("agent_thought_chunk") => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str) {
                answer.trace_text(true, text);
            }
            return Ok(());
        }
        Some(t @ ("tool_call" | "tool_call_update")) => {
            answer.trace_tool(update);
            if t == "tool_call" {
                answer.tool_calls += 1;
                answer.after_tools = answer.text.len();
            }
            let id = update.get("toolCallId").and_then(Value::as_str);
            let allowed = id.is_some_and(|id| answer.allowed_ids.iter().any(|a| a == id));
            if changing
                && !allowed
                && update.get("status").and_then(Value::as_str) == Some("completed")
            {
                answer.changed += 1;
            }
            return Ok(());
        }
        _ => return Ok(()),
    }
    let content = update.get("content");
    if content.and_then(|c| c.get("type")).and_then(Value::as_str) != Some("text") {
        return Ok(());
    }
    let text = content
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if answer.text.len() + text.len() > MAX_ANSWER {
        return Err(AcpError::TooLarge);
    }
    answer.text.push_str(text);
    answer.trace_text(false, text);
    Ok(())
}

fn options(session: &Value) -> Vec<SessionOption> {
    let Some(list) = session.get("configOptions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let s = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_default()
    };
    list.iter()
        .filter_map(Value::as_object)
        .map(|o| SessionOption {
            id: s(o, "id"),
            current: s(o, "currentValue"),
            choices: o
                .get("options")
                .and_then(Value::as_array)
                .map(|cs| {
                    cs.iter()
                        .filter_map(Value::as_object)
                        .map(|c| Choice {
                            value: s(c, "value"),
                            name: s(c, "name"),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .filter(|o| !o.id.is_empty())
        .collect()
}

#[cfg(test)]
mod tests;
