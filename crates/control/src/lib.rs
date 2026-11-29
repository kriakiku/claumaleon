//! The control protocol between the daemon and its clients (the menu bar app, the CLI).
//!
//! One request per line, one response line back, over the daemon's Unix socket. Every frame
//! is a JSON object with `"v": 1`; requests carry an `op`:
//!
//! ```text
//! {"v":1,"op":"status"}
//! {"v":1,"op":"switch","target":"relay"}
//! {"v":1,"op":"put_provider","id":"relay","provider":{"url":"https://…","auth":"bearer"}}
//! {"v":1,"op":"remove_provider","id":"relay"}
//! {"v":1,"op":"set_routes","routes":[{"model":"claude-haiku-*","target":"subscription"}]}
//! {"v":1,"op":"set_key","id":"relay","key":"…"}
//! {"v":1,"op":"delete_key","id":"relay"}
//! {"v":1,"op":"connect_claude","enabled":true}
//! {"v":1,"op":"usage","since_ms":1764000000000}
//! {"v":1,"op":"set_antigravity","settings":{"compact":true,"advisor":false,"auto_approve":false}}
//! {"v":1,"op":"antigravity"}
//! {"v":1,"op":"decide_offload","id":7,"approve":true}
//! {"v":1,"op":"probe_antigravity"}
//! {"v":1,"op":"clear_offloads"}
//! {"v":1,"op":"sign_in_antigravity"}
//! {"v":1,"op":"sign_out_antigravity"}
//! {"v":1,"op":"set_gemini_key","key":"…"}
//! {"v":1,"op":"delete_gemini_key"}
//! {"v":1,"op":"chats","limit":50}
//! {"v":1,"op":"chat","session":"62bdecf0-…","agent":"a077efe30bd084670"}
//! ```
//!
//! Every response is `{"v":1,"ok":true,"status":{…}}`, `{"v":1,"ok":true,"usage":{…}}` (the
//! answer to `usage`), `{"v":1,"ok":true,"antigravity":{…}}` (the answer to `antigravity`,
//! `decide_offload`, `probe_antigravity`, `clear_offloads`, `sign_in_antigravity` and
//! `sign_out_antigravity`), `{"v":1,"ok":true,"chats":[…]}` (the answer to `chats`),
//! `{"v":1,"ok":true,"chat":{…}}` (the answer to `chat`) or `{"v":1,"ok":false,"error":{"code":"…","message":"…"}}`. Frames are at most [`MAX_FRAME`]
//! bytes. Keys only ever travel towards the daemon; no response carries one.

use std::fmt;

pub use claumaleon_acp::Step;
use claumaleon_route::{Antigravity, Provider, ProviderId, Route, Target};
pub use claumaleon_transcript::{
    AgentSummary, ChatDetail, ChatSummary, Item, Transcript, WorkflowSummary,
};
use claumaleon_usage::{Report, TaskKind, Tokens};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The protocol version every frame carries.
pub const VERSION: u32 = 1;

/// The largest frame, newline excluded, in bytes.
pub const MAX_FRAME: usize = 64 * 1024;

/// The largest response frame, newline excluded, in bytes: a status of the largest
/// configuration and a usage report of the longest period fit.
pub const MAX_RESPONSE_FRAME: usize = 4 * 1024 * 1024;

/// The longest API key, in bytes.
pub const MAX_KEY: usize = 4096;

/// Why a frame was refused. Never carries frame content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    /// The frame is larger than [`MAX_FRAME`] ([`MAX_RESPONSE_FRAME`] for responses).
    #[error("frame too large")]
    TooLarge,
    /// The frame is not a JSON object of a known shape.
    #[error("malformed frame")]
    Malformed,
    /// The frame carries another protocol version.
    #[error("unsupported protocol version {0}")]
    Version(u32),
}

/// An API key on its way to the daemon: 1 to [`MAX_KEY`] bytes of visible ASCII (so it can only
/// ever be one header value), wiped on drop, never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    /// Checks and wraps `value`; a refused value is wiped.
    pub fn new(value: String) -> Result<Self, ControlError> {
        let value = Zeroizing::new(value);
        let ok = !value.is_empty()
            && value.len() <= MAX_KEY
            && value.bytes().all(|b| b.is_ascii_graphic());
        if ok {
            Ok(Self(value))
        } else {
            Err(ControlError::Malformed)
        }
    }

    /// The key text. Callers hand it to the secret store and keep no copy.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ApiKey {
    type Error = ControlError;
    fn try_from(value: String) -> Result<Self, ControlError> {
        Self::new(value)
    }
}

impl From<ApiKey> for String {
    fn from(key: ApiKey) -> String {
        key.0.as_str().to_owned()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

/// A request to the daemon. Every mutating request is applied entirely or not at all, and the
/// configuration is on disk before the proxy uses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The current state.
    Status,
    /// Sends requests without a matching route to `target`. A provider target needs a key.
    Switch {
        /// The new default target.
        target: Target,
    },
    /// Adds or replaces a provider; its key, if any, is kept.
    PutProvider {
        /// The provider's id.
        id: ProviderId,
        /// The provider.
        provider: Provider,
    },
    /// Removes a provider that is no longer a target, and its key.
    RemoveProvider {
        /// The provider's id.
        id: ProviderId,
    },
    /// Replaces the per-model routes.
    SetRoutes {
        /// The new routes, tried in order.
        routes: Vec<Route>,
    },
    /// Stores the API key of an existing provider.
    SetKey {
        /// The provider's id.
        id: ProviderId,
        /// The key.
        key: ApiKey,
    },
    /// Deletes the key of a provider; missing is fine.
    DeleteKey {
        /// The provider's id.
        id: ProviderId,
    },
    /// Points Claude Code at the proxy (`enabled`) or removes that setting, in Claude Code's
    /// user settings; nothing else in the file changes.
    ConnectClaude {
        /// Whether Claude Code should use the proxy.
        enabled: bool,
    },
    /// Token usage and estimated cost since `since_ms` (milliseconds since the Unix epoch).
    /// Read-only; answered with [`Response::Usage`].
    Usage {
        /// The period's start.
        since_ms: u64,
    },
    /// Replaces what is handed to Antigravity.
    SetAntigravity {
        /// The new settings.
        settings: Box<Antigravity>,
    },
    /// The history of handed-over requests and what is known about the agent. Read-only;
    /// answered with [`Response::Antigravity`].
    Antigravity,
    /// Approves or refuses a request waiting for the user; answered with
    /// [`Response::Antigravity`]. Deciding one that no longer waits changes nothing.
    DecideOffload {
        /// The entry's id.
        id: u64,
        /// Run it (`true`) or send it the usual way.
        approve: bool,
    },
    /// Starts the agent once to learn its version, plan and models; answered with
    /// [`Response::Antigravity`].
    ProbeAntigravity,
    /// Forgets the finished entries of the history; answered with [`Response::Antigravity`].
    ClearOffloads,
    /// Starts Antigravity's browser sign-in with a Google account and answers at once with
    /// [`Response::Antigravity`]; [`AgentState::signing_in`] holds until it ends.
    SignInAntigravity,
    /// Signs Antigravity out (its credentials are shared with Gemini.app and `agy`); answered
    /// with [`Response::Antigravity`].
    SignOutAntigravity,
    /// Stores the Gemini API key Antigravity uses when `api_key` is set.
    SetGeminiKey {
        /// The key.
        key: ApiKey,
    },
    /// Deletes the stored Gemini API key.
    DeleteGeminiKey,
    /// Claude Code's chats, most recently changed first; answered with [`Response::Chats`].
    Chats {
        /// At most this many ([`MAX_CHATS`] when unset or larger).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// A chat with its subagents and the transcript of the chat or of one subagent; answered
    /// with [`Response::Chat`].
    Chat {
        /// Claude Code's session id.
        session: String,
        /// The subagent whose transcript to send; the chat's own when unset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
}

/// The most chats a [`Request::Chats`] answers with.
pub const MAX_CHATS: u32 = 200;

/// Where a handed-over request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OffloadState {
    /// Waiting for the user's approval.
    Pending,
    /// The agent is working on it.
    Running,
    /// Answered by the agent.
    Done,
    /// Refused by the user: sent the usual way.
    Rejected,
    /// Not approved in time: sent the usual way.
    Expired,
    /// The agent failed: sent the usual way.
    Failed,
}

/// Who let a request run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// The user, for this request.
    User,
    /// The auto-approve setting.
    Auto,
}

/// One request handed (or about to be handed) to Antigravity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadEntry {
    /// Its id, increasing.
    pub id: u64,
    /// When it arrived, milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// [`TaskKind::Compact`], [`TaskKind::Advisor`], [`TaskKind::Subagent`] or
    /// [`TaskKind::Utility`].
    pub kind: TaskKind,
    /// `Explore` or `Plan` for subagents; `title`, `name`, `branch`, `label` or `recap` for
    /// background requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Claude Code's session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The project the system prompt names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The model Claude Code asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The prompt's size in bytes.
    pub prompt_bytes: u64,
    /// The prompt's beginning and end.
    pub prompt_preview: String,
    /// Where it is.
    pub state: OffloadState,
    /// Who let it run, once it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    /// The agent's model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
    /// The project directory the agent could read, when project files were allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<String>,
    /// The other directories it could read (`/tmp`, Claude Code's folders, the user's
    /// picks), when it read files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_dirs: Vec<String>,
    /// How many tool calls (file reads, searches) the agent made.
    #[serde(default)]
    pub tool_calls: u32,
    /// The answer's size in bytes.
    #[serde(default)]
    pub answer_bytes: u64,
    /// The answer, cut at a bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The agent's token counts.
    #[serde(default)]
    pub tokens: Tokens,
    /// How long it waited for approval, in milliseconds.
    #[serde(default)]
    pub waited_ms: u64,
    /// How long the agent worked, in milliseconds.
    #[serde(default)]
    pub duration_ms: u64,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why a preferred model was passed over for a later one (its Antigravity limits ran
    /// low), for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// How the agent went about it: thoughts, tool calls, text (kept for the latest
    /// entries only; while it runs, as far as it got).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
}

/// A value an agent option can take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChoice {
    /// The value.
    pub value: String,
    /// Its name for people.
    pub name: String,
}

/// What the last start of the agent showed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    /// When it was checked, milliseconds since the Unix epoch.
    pub checked_ms: u64,
    /// The agent's executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Its version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The account's plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The models it offers.
    #[serde(default)]
    pub models: Vec<AgentChoice>,
    /// The `…-latest` aliases its models make; each choice's name is the model it stands for.
    #[serde(default)]
    pub aliases: Vec<AgentChoice>,
    /// The thinking levels it offers.
    #[serde(default)]
    pub thought_levels: Vec<AgentChoice>,
    /// Whether it is signed in; unknown until checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// A browser sign-in is under way.
    #[serde(default)]
    pub signing_in: bool,
    /// Why it could not be started or used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The answer to the Antigravity requests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityReport {
    /// Handed-over requests, newest first.
    pub entries: Vec<OffloadEntry>,
    /// The agent, once it was started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentState>,
}

/// A provider as clients see it: its configuration and whether it has a key, never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    /// The provider's id.
    pub id: ProviderId,
    /// The provider's configuration.
    #[serde(flatten)]
    pub provider: Provider,
    /// Whether the secret store holds a key for it.
    pub has_key: bool,
}

/// The daemon's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Where requests without a matching route go.
    pub active: Target,
    /// Per-model routes, in order.
    pub routes: Vec<Route>,
    /// Providers in id order.
    pub providers: Vec<ProviderStatus>,
    /// The proxy's listen address, as `HTTPS_PROXY` wants it.
    pub proxy_url: String,
    /// The path of the CA certificate, as `NODE_EXTRA_CA_CERTS` wants it.
    pub ca_cert: String,
    /// Whether Claude Code is pointed at this proxy.
    pub claude: ClaudeLink,
    /// The daemon's version; the app restarts a daemon older than itself after an update.
    #[serde(default)]
    pub version: String,
    /// What is handed to Antigravity.
    #[serde(default)]
    pub antigravity: Box<Antigravity>,
    /// Whether a Gemini API key for Antigravity is stored.
    #[serde(default)]
    pub gemini_key: bool,
    /// Handed-over requests waiting for the user's approval.
    #[serde(default)]
    pub offloads_pending: u32,
}

/// How Claude Code's user settings relate to the proxy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeLink {
    /// `HTTPS_PROXY` and `NODE_EXTRA_CA_CERTS` point at this proxy and its CA.
    pub connected: bool,
    /// Settings that make Claude Code bypass the proxy (`ANTHROPIC_BASE_URL` and friends).
    pub conflicts: Vec<String>,
    /// Why the settings could not be read, if they could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Stable error codes clients may branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The frame was refused (see [`ControlError`]).
    BadRequest,
    /// The resulting configuration is invalid.
    InvalidConfig,
    /// The provider does not exist.
    UnknownProvider,
    /// The provider is still a target.
    InUse,
    /// The provider has no key.
    NoKey,
    /// The secret store failed.
    Secrets,
    /// Reading or writing the configuration failed.
    Storage,
    /// The daemon is too busy to take the connection.
    Busy,
    /// Claude Code's settings could not be read or written.
    ClaudeSettings,
    /// The chat or subagent asked for does not exist.
    NotFound,
}

/// A refused request: a stable code and a message for people, which never carries a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// What went wrong.
    pub code: ErrorCode,
    /// Explanation for people.
    pub message: String,
}

/// The answer to one request: the state after it, or why it was refused (nothing changed).
#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    /// Done; the state afterwards.
    Ok(Status),
    /// The usage report a [`Request::Usage`] asked for.
    Usage(Box<Report>),
    /// The Antigravity history and agent.
    Antigravity(Box<AntigravityReport>),
    /// Claude Code's chats a [`Request::Chats`] asked for.
    Chats(Vec<ChatSummary>),
    /// The chat a [`Request::Chat`] asked for.
    Chat(Box<ChatDetail>),
    /// Refused.
    Err(Failure),
}

impl Response {
    /// A refusal with `code` and `message`.
    pub fn error(code: ErrorCode, message: impl fmt::Display) -> Self {
        Self::Err(Failure {
            code,
            message: message.to_string(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct RequestFrame {
    v: u32,
    #[serde(flatten)]
    request: Request,
}

#[derive(Serialize, Deserialize)]
struct ResponseFrame {
    v: u32,
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<Box<Report>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    antigravity: Option<Box<AntigravityReport>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chats: Option<Vec<ChatSummary>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<Box<ChatDetail>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
}

impl ResponseFrame {
    fn ok() -> Self {
        Self {
            v: VERSION,
            ok: true,
            status: None,
            usage: None,
            antigravity: None,
            chats: None,
            chat: None,
            error: None,
        }
    }
}

#[derive(Deserialize)]
struct Version {
    v: u32,
}

fn check_version(line: &[u8], max: usize) -> Result<(), ControlError> {
    if line.len() > max {
        return Err(ControlError::TooLarge);
    }
    let v: Version = serde_json::from_slice(line).map_err(|_| ControlError::Malformed)?;
    if v.v == VERSION {
        Ok(())
    } else {
        Err(ControlError::Version(v.v))
    }
}

/// Decodes one request line (without its newline).
pub fn decode_request(line: &[u8]) -> Result<Request, ControlError> {
    check_version(line, MAX_FRAME)?;
    let frame: RequestFrame = serde_json::from_slice(line).map_err(|_| ControlError::Malformed)?;
    Ok(frame.request)
}

/// Encodes one request line, newline included.
pub fn encode_request(request: &Request) -> Vec<u8> {
    let frame = RequestFrame {
        v: VERSION,
        request: request.clone(),
    };
    let mut out = serde_json::to_vec(&frame).unwrap_or_default();
    out.push(b'\n');
    out
}

/// Decodes one response line (without its newline).
pub fn decode_response(line: &[u8]) -> Result<Response, ControlError> {
    check_version(line, MAX_RESPONSE_FRAME)?;
    let frame: ResponseFrame = serde_json::from_slice(line).map_err(|_| ControlError::Malformed)?;
    let ResponseFrame {
        ok,
        status,
        usage,
        antigravity,
        chats,
        chat,
        error,
        ..
    } = frame;
    let given = [
        status.is_some(),
        usage.is_some(),
        antigravity.is_some(),
        chats.is_some(),
        chat.is_some(),
        error.is_some(),
    ];
    if given.iter().filter(|g| **g).count() != 1 || ok == error.is_some() {
        return Err(ControlError::Malformed);
    }
    let response = if let Some(s) = status {
        Response::Ok(s)
    } else if let Some(u) = usage {
        Response::Usage(u)
    } else if let Some(a) = antigravity {
        Response::Antigravity(a)
    } else if let Some(c) = chats {
        Response::Chats(c)
    } else if let Some(c) = chat {
        Response::Chat(c)
    } else if let Some(f) = error {
        Response::Err(f)
    } else {
        return Err(ControlError::Malformed);
    };
    Ok(response)
}

/// Encodes one response line, newline included.
pub fn encode_response(response: &Response) -> Vec<u8> {
    let mut frame = ResponseFrame::ok();
    match response {
        Response::Ok(s) => frame.status = Some(s.clone()),
        Response::Usage(u) => frame.usage = Some(u.clone()),
        Response::Antigravity(a) => frame.antigravity = Some(a.clone()),
        Response::Chats(c) => frame.chats = Some(c.clone()),
        Response::Chat(c) => frame.chat = Some(c.clone()),
        Response::Err(f) => {
            frame.ok = false;
            frame.error = Some(f.clone());
        }
    }
    let mut out = serde_json::to_vec(&frame).unwrap_or_default();
    out.push(b'\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_route::{AdvisorMode, AuthScheme, ModelPattern};
    use proptest::prelude::*;

    fn id(s: &str) -> ProviderId {
        ProviderId::parse(s).unwrap()
    }

    fn requests() -> Vec<Request> {
        vec![
            Request::Status,
            Request::Switch {
                target: Target::Subscription,
            },
            Request::Switch {
                target: Target::Provider(id("relay")),
            },
            Request::PutProvider {
                id: id("relay"),
                provider: Provider {
                    url: "https://relay.example.com".into(),
                    auth: AuthScheme::Bearer,
                    models: Default::default(),
                    drop_tools: vec!["advisor_".into()],
                    drop_betas: vec![],
                    advisor: AdvisorMode::Pass,
                    price_percent: 100,
                },
            },
            Request::RemoveProvider { id: id("relay") },
            Request::SetRoutes {
                routes: vec![Route {
                    model: ModelPattern::parse("claude-haiku-*").unwrap(),
                    target: Target::Subscription,
                }],
            },
            Request::SetKey {
                id: id("relay"),
                key: ApiKey::new("pk-1".into()).unwrap(),
            },
            Request::DeleteKey { id: id("relay") },
            Request::ConnectClaude { enabled: true },
            Request::Usage { since_ms: 1 },
            Request::Chats { limit: Some(20) },
            Request::Chats { limit: None },
            Request::Chat {
                session: "s-1".into(),
                agent: Some("a1".into()),
            },
            Request::SetAntigravity {
                settings: Box::new(Antigravity {
                    compact: true,
                    compact_model: Some("gemini-flash-latest".into()),
                    advisor_thought_level: Some("xhigh".into()),
                    min_left: Some(20),
                    ..Antigravity::default()
                }),
            },
            Request::Antigravity,
            Request::DecideOffload {
                id: 7,
                approve: true,
            },
            Request::ProbeAntigravity,
            Request::ClearOffloads,
            Request::SignInAntigravity,
            Request::SignOutAntigravity,
            Request::SetGeminiKey {
                key: ApiKey::new("AIza-test".into()).unwrap(),
            },
            Request::DeleteGeminiKey,
        ]
    }

    #[test]
    fn requests_round_trip() {
        for r in requests() {
            let line = encode_request(&r);
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(decode_request(&line[..line.len() - 1]).unwrap(), r);
        }
    }

    #[test]
    fn wire_shape_is_stable() {
        assert_eq!(
            decode_request(br#"{"v":1,"op":"status"}"#).unwrap(),
            Request::Status
        );
        assert_eq!(
            decode_request(br#"{"op":"switch","target":"subscription","v":1}"#).unwrap(),
            Request::Switch {
                target: Target::Subscription
            }
        );
    }

    #[test]
    fn responses_round_trip() {
        let status = Status {
            active: Target::Provider(id("relay")),
            routes: vec![],
            providers: vec![ProviderStatus {
                id: id("relay"),
                provider: Provider {
                    url: "https://relay.example.com".into(),
                    auth: AuthScheme::XApiKey,
                    models: [("a".to_owned(), "b".to_owned())].into(),
                    drop_tools: vec![],
                    drop_betas: vec![],
                    advisor: AdvisorMode::Pass,
                    price_percent: 100,
                },
                has_key: true,
            }],
            proxy_url: "http://127.0.0.1:8789".into(),
            ca_cert: "/tmp/ca.pem".into(),
            version: "0.1.0".into(),
            antigravity: Box::default(),
            gemini_key: true,
            offloads_pending: 2,
            claude: ClaudeLink {
                connected: false,
                conflicts: vec!["ANTHROPIC_BASE_URL".into()],
                problem: None,
            },
        };
        for r in [
            Response::Ok(status),
            Response::error(ErrorCode::NoKey, "no key"),
            Response::Usage(Box::new(Report {
                since_ms: 5,
                ..Report::default()
            })),
            Response::Chats(vec![ChatSummary {
                session: "s-1".into(),
                dir: "-Users-me-proj".into(),
                title: Some("Fix it".into()),
                updated_ms: 5,
                agents: 1,
                ..ChatSummary::default()
            }]),
            Response::Chat(Box::new(ChatDetail {
                agents: vec![AgentSummary {
                    id: "a1".into(),
                    agent_type: Some("Explore".into()),
                    ..AgentSummary::default()
                }],
                transcript: Transcript {
                    items: vec![Item::Tool {
                        id: "t1".into(),
                        name: "Bash".into(),
                        summary: "ls".into(),
                        input: "{}".into(),
                        result: Some("ok".into()),
                        error: false,
                        agent: None,
                        at_ms: Some(1),
                    }],
                    earlier: 3,
                },
                ..ChatDetail::default()
            })),
            Response::Antigravity(Box::new(AntigravityReport {
                entries: vec![OffloadEntry {
                    id: 1,
                    at_ms: 2,
                    kind: TaskKind::Utility,
                    agent: Some("title".into()),
                    session: Some("s".into()),
                    project: None,
                    model: Some("claude-sonnet-5".into()),
                    prompt_bytes: 10,
                    prompt_preview: "Summarize".into(),
                    state: OffloadState::Done,
                    approval: Some(Approval::Auto),
                    agent_model: Some("gemini-4-neon".into()),
                    files: Some("/Users/me/proj".into()),
                    read_dirs: vec!["/private/tmp".into()],
                    tool_calls: 2,
                    answer_bytes: 3,
                    answer: Some("ok.".into()),
                    tokens: Tokens::default(),
                    waited_ms: 0,
                    duration_ms: 5,
                    error: None,
                    fallback: Some("Claude and GPT models: 10% left this week".into()),
                    steps: vec![
                        Step::Thought {
                            text: "Look.".into(),
                        },
                        Step::Tool {
                            id: "c1".into(),
                            title: "File a.rs".into(),
                            kind: "read".into(),
                            status: "completed".into(),
                            paths: vec!["/Users/me/proj/a.rs".into()],
                            denied: false,
                        },
                        Step::Cut,
                    ],
                }],
                agent: Some(AgentState::default()),
            })),
        ] {
            let line = encode_response(&r);
            assert_eq!(decode_response(&line[..line.len() - 1]).unwrap(), r);
        }
    }

    #[test]
    fn refuses_hostile_frames() {
        assert_eq!(
            decode_request(br#"{"v":2,"op":"status"}"#),
            Err(ControlError::Version(2))
        );
        assert_eq!(
            decode_request(br#"{"op":"status"}"#),
            Err(ControlError::Malformed)
        );
        assert_eq!(
            decode_request(br#"{"v":1,"op":"format_disk"}"#),
            Err(ControlError::Malformed)
        );
        assert_eq!(
            decode_request(br#"{"v":1,"op":"switch","target":"../etc"}"#),
            Err(ControlError::Malformed)
        );
        assert_eq!(
            decode_request(br#"{"v":1,"op":"set_key","id":"relay","key":"a\r\nx: y"}"#),
            Err(ControlError::Malformed)
        );
        assert_eq!(
            decode_request(br#"{"v":1,"op":"set_key","id":"relay","key":""}"#),
            Err(ControlError::Malformed)
        );
        let big = format!(r#"{{"v":1,"op":"status","x":"{}"}}"#, "a".repeat(MAX_FRAME));
        assert_eq!(decode_request(big.as_bytes()), Err(ControlError::TooLarge));
        assert_eq!(
            decode_response(br#"{"v":1,"ok":true}"#),
            Err(ControlError::Malformed)
        );
    }

    #[test]
    fn keys_never_show_in_debug() {
        let r = Request::SetKey {
            id: id("relay"),
            key: ApiKey::new("pk-secret".into()).unwrap(),
        };
        assert!(!format!("{r:?}").contains("pk-secret"));
    }

    proptest! {
        #[test]
        fn decoders_never_panic(line in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = decode_request(&line);
            let _ = decode_response(&line);
        }

        #[test]
        fn accepted_keys_are_single_header_values(key in ".{0,64}") {
            if let Ok(k) = ApiKey::new(key) {
                prop_assert!(k.expose().bytes().all(|b| b.is_ascii_graphic()));
            }
        }
    }
}
