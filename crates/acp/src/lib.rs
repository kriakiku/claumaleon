//! A minimal client of the Agent Client Protocol (ACP, protocol version 1): JSON-RPC 2.0, one
//! message per line, over any byte stream (the caller runs the agent, for example
//! `agy acp`, and hands over its stdout and stdin).
//!
//! It does exactly what handing a task to an agent needs: start, open a session, set its
//! options, send one text prompt and collect the agent's text. The client offers the agent no
//! file system and no terminal, and answers every permission request with the agent's own
//! "reject" option. What the agent may do without asking (Antigravity reads files in the
//! session's working directory) is its own; the answer counts the tool calls it made and
//! those that changed something, so the caller can refuse such an answer. Lines and the
//! collected answer are bounded.

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The ACP protocol version spoken.
pub const PROTOCOL_VERSION: u64 = 1;

/// The longest line accepted from the agent, in bytes.
pub const MAX_LINE: usize = 8 * 1024 * 1024;

/// The longest answer collected, in bytes.
pub const MAX_ANSWER: usize = 1024 * 1024;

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
    /// completed: none should, as every permission is denied.
    pub changed: u32,
    /// Where in `text` the last tool call started: what the agent wrote before it is
    /// narration ("let me read …"), not the answer.
    pub after_tools: usize,
}

/// Tool call kinds that change files or run commands.
pub const CHANGING_KINDS: &[&str] = &["edit", "delete", "move", "execute"];

impl Answer {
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
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Client<R, W> {
    /// A client over the agent's streams.
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 0,
        }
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
                &mut None,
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
        self.call("authenticate", json!({"methodId": method}), &mut None)
            .await
            .map(drop)
    }

    /// Signs out, forgetting the stored credentials (shared with the agent's other apps).
    pub async fn logout(&mut self) -> Result<(), AcpError> {
        self.call("logout", json!({}), &mut None).await.map(drop)
    }

    /// Opens a session working in `cwd` (an absolute path), without MCP servers.
    pub async fn new_session(&mut self, cwd: &str) -> Result<Session, AcpError> {
        let r = self
            .call(
                "session/new",
                json!({"cwd": cwd, "mcpServers": []}),
                &mut None,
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
            &mut None,
        )
        .await
        .map(drop)
    }

    /// Sends `text` as one prompt and waits for the end of the turn.
    pub async fn prompt(&mut self, session: &str, text: &str) -> Result<Answer, AcpError> {
        let mut answer = Some(Answer::default());
        let r = self
            .call(
                "session/prompt",
                json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]}),
                &mut answer,
            )
            .await?;
        let mut answer = answer.unwrap_or_default();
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
        self.call("session/close", json!({"sessionId": session}), &mut None)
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

    /// Sends a request and serves the agent until its answer arrives. Message chunks go to
    /// `answer` when it is `Some`.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        answer: &mut Option<Answer>,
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
                        && let Some(a) = answer.as_mut()
                    {
                        collect(a, &params)?;
                    }
                }
                Incoming::Request { id, method, params } => {
                    let reply = if method == "session/request_permission" {
                        if let Some(a) = answer.as_mut() {
                            a.denied += 1;
                        }
                        json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": deny(&params)}})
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

fn collect(answer: &mut Answer, params: &Value) -> Result<(), AcpError> {
    let Some(update) = params.get("update") else {
        return Ok(());
    };
    let kind = update.get("kind").and_then(Value::as_str).unwrap_or("");
    let changing = CHANGING_KINDS.contains(&kind);
    match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("agent_message_chunk") => {}
        Some(t @ ("tool_call" | "tool_call_update")) => {
            if t == "tool_call" {
                answer.tool_calls += 1;
                answer.after_tools = answer.text.len();
            }
            if changing && update.get("status").and_then(Value::as_str) == Some("completed") {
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
