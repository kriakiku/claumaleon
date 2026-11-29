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
//! ```
//!
//! Every response is `{"v":1,"ok":true,"status":{…}}`, `{"v":1,"ok":true,"usage":{…}}` (the
//! answer to `usage`) or `{"v":1,"ok":false,"error":{"code":"…","message":"…"}}`. Frames are at most [`MAX_FRAME`]
//! bytes. Keys only ever travel towards the daemon; no response carries one.

use std::fmt;

use claumaleon_route::{Provider, ProviderId, Route, Target};
use claumaleon_usage::Report;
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
    error: Option<Failure>,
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
    match (frame.ok, frame.status, frame.usage, frame.error) {
        (true, Some(status), None, None) => Ok(Response::Ok(status)),
        (true, None, Some(usage), None) => Ok(Response::Usage(usage)),
        (false, None, None, Some(failure)) => Ok(Response::Err(failure)),
        _ => Err(ControlError::Malformed),
    }
}

/// Encodes one response line, newline included.
pub fn encode_response(response: &Response) -> Vec<u8> {
    let frame = match response {
        Response::Ok(s) => ResponseFrame {
            v: VERSION,
            ok: true,
            status: Some(s.clone()),
            usage: None,
            error: None,
        },
        Response::Usage(u) => ResponseFrame {
            v: VERSION,
            ok: true,
            status: None,
            usage: Some(u.clone()),
            error: None,
        },
        Response::Err(f) => ResponseFrame {
            v: VERSION,
            ok: false,
            status: None,
            usage: None,
            error: Some(f.clone()),
        },
    };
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
