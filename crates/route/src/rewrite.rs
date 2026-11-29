//! What leaves the machine: the decision per request and the rewrite for a provider.

use http::header::{self, HeaderMap, HeaderName, HeaderValue};
use http::{Method, Uri};
use serde_json::{Map, Value};

use crate::advisor::{self, ADVISOR_BETA_PREFIX, AdvisorSpec};
use crate::beta::{filter_betas, is_claude_code_beta};
use crate::config::{AdvisorMode, AuthScheme, Config, Provider, Target};

/// The only host whose traffic is decrypted and routed.
pub const ANTHROPIC_HOST: &str = "api.anthropic.com";

/// The largest request body that is read and rewritten, in bytes.
pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;

/// The prefix of the subscription's OAuth access tokens.
const OAUTH_TOKEN_PREFIX: &str = "sk-ant-oat";

/// Request fields that only identify the account or the session to Anthropic.
const ID_FIELDS: [&str; 2] = ["data_flow", "diagnostics"];

/// Headers that tell a provider the request comes from Claude Code; they never reach one.
/// Checked live: Anthropic's API refuses an API key's request carrying Claude Code's
/// `user-agent` (`claude-cli/…`) with "credit balance too low", whatever the balance.
const CLIENT_HEADERS: [&str; 2] = ["user-agent", "x-app"];

/// The prefix of Claude Code's own headers (`x-claude-code-session-id`, …-agent-type).
const CLIENT_HEADER_PREFIX: &str = "x-claude-code-";

/// The `system` block Claude Code signs its requests with (its version, entry point and a
/// check value); a provider never gets it.
const BILLING_BLOCK_PREFIX: &str = "x-anthropic-billing-header:";

/// How Claude Code's system prompt starts, in a block of its own (also "…, running within the
/// Claude Agent SDK."). Checked live: Anthropic's API refuses an API key's request whose
/// `system` is or starts with exactly such a block, as with the `user-agent`; the same words
/// followed by more text in one block pass.
const IDENTITY_PREFIX: &str = "You are Claude Code, Anthropic's official CLI for Claude";

/// Headers that never reach a provider: credentials of the subscription and of the client, and
/// framing the HTTP client recomputes.
const DROPPED_HEADERS: [HeaderName; 7] = [
    header::AUTHORIZATION,
    header::PROXY_AUTHORIZATION,
    header::COOKIE,
    header::HOST,
    header::CONTENT_LENGTH,
    header::TRANSFER_ENCODING,
    header::CONNECTION,
];

/// Why a request could not be rewritten. The proxy answers with an error instead of forwarding
/// anything: a request is never sent half-rewritten.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    /// The body is larger than [`MAX_BODY_BYTES`].
    #[error("request body larger than {MAX_BODY_BYTES} bytes")]
    TooLarge,
    /// The body is compressed and cannot be inspected.
    #[error("compressed request body")]
    Encoded,
    /// The body is not a JSON object.
    #[error("request body is not a JSON object")]
    Body,
    /// The key cannot be sent in a header.
    #[error("provider key is not a valid header value")]
    Key,
    /// The provider URL and the request path do not form a URL.
    #[error("cannot build the provider url")]
    Uri,
}

/// Which credential the client sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential {
    /// A subscription OAuth token: the request may be routed.
    Subscription,
    /// Anything else (an API key, nothing): the request stays with Anthropic.
    Other,
}

/// The subscription's OAuth token from the first `Authorization: Bearer` header that carries
/// one.
pub fn subscription_token(headers: &HeaderMap) -> Option<&str> {
    headers.get_all(header::AUTHORIZATION).iter().find_map(|v| {
        let v = v.to_str().ok()?;
        let token = v
            .get(..7)
            .filter(|s| s.eq_ignore_ascii_case("bearer "))
            .map(|_| v[7..].trim())?;
        token.starts_with(OAUTH_TOKEN_PREFIX).then_some(token)
    })
}

/// Classifies the request's credential: [`Credential::Subscription`] when any `Authorization`
/// header carries a bearer token with the subscription's prefix.
pub fn credential(headers: &HeaderMap) -> Credential {
    if subscription_token(headers).is_some() {
        Credential::Subscription
    } else {
        Credential::Other
    }
}

/// Whether the request is inference: `POST /v1/messages` or below it (`count_tokens`).
/// `path` excludes the query.
pub fn is_inference(method: &Method, path: &str) -> bool {
    method == Method::POST
        && path
            .strip_prefix("/v1/messages")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The `model` field of a request body, when the body is a JSON object that has one.
/// Bodies over [`MAX_BODY_BYTES`] give `None`.
pub fn request_model(body: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Model {
        model: Option<String>,
    }
    if body.len() > MAX_BODY_BYTES {
        return None;
    }
    serde_json::from_slice::<Model>(body).ok()?.model
}

/// Where a request for `model` goes: the first matching route, else the default.
pub fn resolve<'a>(config: &'a Config, model: Option<&str>) -> &'a Target {
    model
        .and_then(|m| config.routes.iter().find(|r| r.model.matches(m)))
        .map_or(&config.default, |r| &r.target)
}

/// Removes the `claude-code-*` beta tokens, for requests that stay with Anthropic on an API key.
pub fn strip_client_betas(headers: &mut HeaderMap) {
    filter_beta_header(headers, is_claude_code_beta);
}

/// A request rewritten for a provider.
#[derive(Clone)]
pub struct Routed {
    /// The provider URL followed by the original path and query.
    pub uri: Uri,
    /// The original headers without credentials, cookies, host and framing, with the provider's
    /// key (marked sensitive) and the filtered `anthropic-beta`.
    pub headers: HeaderMap,
    /// The sanitized body, compact JSON; empty when the original was empty.
    pub body: Vec<u8>,
    /// The advisor the proxy has to run, when the provider emulates it and the request has one.
    pub advisor: Option<AdvisorSpec>,
}

impl std::fmt::Debug for Routed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Routed")
            .field("headers", &self.headers.len())
            .field("body", &self.body.len())
            .field("advisor", &self.advisor)
            .finish_non_exhaustive()
    }
}

/// Rewrites a subscription inference request for `provider`, signed with `key`.
///
/// Guarantees: no `Authorization`, `x-api-key`, `Cookie` or `Proxy-Authorization` of the original
/// survives; nor do the headers naming Claude Code (`user-agent`, `x-app`, `x-claude-code-*`);
/// `anthropic-beta` loses `claude-code-*`, `oauth-*` and the provider's `drop_betas`;
/// the body loses `metadata.user_id`, `data_flow`, `diagnostics`, Claude Code's signature block
/// in `system` (its opening line merged into the next block) and the provider's `drop_tools`
/// with their history blocks, and gets the provider's model rename. The advisor tool is
/// converted ([`AdvisorMode::Emulate`]) or removed ([`AdvisorMode::Drop`]) with its beta.
/// Anything it cannot inspect
/// (compressed, not a JSON object, too large) is an error, never a pass-through.
pub fn route(
    provider: &Provider,
    key: &str,
    path_and_query: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Routed, RouteError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(RouteError::TooLarge);
    }
    if headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(RouteError::Encoded);
    }

    let mut out = headers.clone();
    for name in DROPPED_HEADERS {
        out.remove(name);
    }
    out.remove("x-api-key");
    out.remove(header::CONTENT_ENCODING);
    for name in CLIENT_HEADERS {
        out.remove(name);
    }
    let own: Vec<HeaderName> = out
        .keys()
        .filter(|n| n.as_str().starts_with(CLIENT_HEADER_PREFIX))
        .cloned()
        .collect();
    for name in own {
        out.remove(name);
    }
    let no_advisor = provider.advisor != AdvisorMode::Pass;
    filter_beta_header(&mut out, |t| {
        is_claude_code_beta(t)
            || t.starts_with("oauth-")
            || (no_advisor && t.starts_with(ADVISOR_BETA_PREFIX))
            || provider
                .drop_betas
                .iter()
                .any(|p| t.starts_with(p.as_str()))
    });
    let (name, value) = match provider.auth {
        AuthScheme::Bearer => (header::AUTHORIZATION, format!("Bearer {key}")),
        AuthScheme::XApiKey => (HeaderName::from_static("x-api-key"), key.to_owned()),
    };
    let mut value = HeaderValue::from_str(&value).map_err(|_| RouteError::Key)?;
    if key.is_empty() || key.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(RouteError::Key);
    }
    value.set_sensitive(true);
    out.insert(name, value);

    let mut spec = None;
    let body = if body.is_empty() {
        Vec::new()
    } else {
        let mut map: Map<String, Value> =
            serde_json::from_slice(body).map_err(|_| RouteError::Body)?;
        match provider.advisor {
            AdvisorMode::Pass => {}
            AdvisorMode::Emulate => spec = advisor::emulate(&mut map),
            AdvisorMode::Drop => advisor::drop_advisor(&mut map),
        }
        sanitize(&mut map, provider);
        serde_json::to_vec(&map).map_err(|_| RouteError::Body)?
    };

    if !path_and_query.starts_with('/') {
        return Err(RouteError::Uri);
    }
    let uri: Uri = format!("{}{path_and_query}", provider.url.trim_end_matches('/'))
        .parse()
        .map_err(|_| RouteError::Uri)?;
    Ok(Routed {
        uri,
        headers: out,
        body,
        advisor: spec,
    })
}

/// Rewrites a subscription request so the proxy runs its advisor (the request stays with
/// Anthropic on the subscription's own credentials): the advisor tool becomes an ordinary
/// tool as in [`AdvisorMode::Emulate`] and its beta is removed. `None` when the request has no
/// advisor tool, so it can go on untouched. Errors as [`route`].
pub fn emulate_advisor(
    path_and_query: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Option<Routed>, RouteError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(RouteError::TooLarge);
    }
    if headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(RouteError::Encoded);
    }
    let mut map: Map<String, Value> = serde_json::from_slice(body).map_err(|_| RouteError::Body)?;
    let Some(spec) = advisor::emulate(&mut map) else {
        return Ok(None);
    };
    let mut out = headers.clone();
    for name in [
        header::HOST,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::CONNECTION,
        header::CONTENT_ENCODING,
        header::PROXY_AUTHORIZATION,
    ] {
        out.remove(name);
    }
    filter_beta_header(&mut out, |t| t.starts_with(ADVISOR_BETA_PREFIX));
    if !path_and_query.starts_with('/') {
        return Err(RouteError::Uri);
    }
    let uri: Uri = format!("https://{ANTHROPIC_HOST}{path_and_query}")
        .parse()
        .map_err(|_| RouteError::Uri)?;
    Ok(Some(Routed {
        uri,
        headers: out,
        body: serde_json::to_vec(&map).map_err(|_| RouteError::Body)?,
        advisor: Some(spec),
    }))
}

fn filter_beta_header(headers: &mut HeaderMap, drop: impl Fn(&str) -> bool) {
    let name = HeaderName::from_static("anthropic-beta");
    if !headers.contains_key(&name) {
        return;
    }
    let values: Vec<String> = headers
        .get_all(&name)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    headers.remove(&name);
    if let Some(kept) = filter_betas(values.iter().map(String::as_str), drop)
        && let Ok(v) = HeaderValue::from_str(&kept)
    {
        headers.insert(name, v);
    }
}

fn type_of(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

fn sanitize(body: &mut Map<String, Value>, provider: &Provider) {
    if let Some(Value::Object(meta)) = body.get_mut("metadata") {
        meta.remove("user_id");
        if meta.is_empty() {
            body.remove("metadata");
        }
    }
    for field in ID_FIELDS {
        body.remove(field);
    }
    if let Some(system) = body.get_mut("system") {
        hide_client(system);
    }
    for field in ["system", "tools", "messages"] {
        if let Some(v) = body.get_mut(field) {
            unscope_caches(v);
        }
    }

    if !provider.drop_tools.is_empty() {
        let dropped_type = |t: &str| {
            provider
                .drop_tools
                .iter()
                .any(|p| t.starts_with(p.as_str()))
        };
        let mut dropped_names: Vec<String> = Vec::new();
        if let Some(Value::Array(tools)) = body.get_mut("tools") {
            tools.retain(|t| {
                if !dropped_type(type_of(t)) {
                    return true;
                }
                if let Some(name) = t.get("name").and_then(Value::as_str) {
                    dropped_names.push(name.to_owned());
                }
                false
            });
            if tools.is_empty() {
                body.remove("tools");
            }
        }
        let drop_block = |b: &Value| {
            let ty = type_of(b);
            let name = b.get("name").and_then(Value::as_str);
            dropped_type(ty)
                || (ty == "server_tool_use"
                    && name.is_some_and(|n| dropped_names.iter().any(|d| d == n)))
                || (ty.ends_with("_tool_result")
                    && ty != "tool_result"
                    && dropped_names
                        .iter()
                        .any(|n| !n.is_empty() && ty.starts_with(n.as_str())))
        };
        if let Some(Value::Array(messages)) = body.get_mut("messages") {
            for message in messages {
                if let Some(Value::Array(content)) = message.get_mut("content") {
                    content.retain(|b| !drop_block(b));
                    if content.is_empty() {
                        content.push(serde_json::json!({"type": "text", "text": "."}));
                    }
                }
            }
        }
    }

    let rename = match body.get("model") {
        Some(Value::String(model)) => provider.models.get(model).cloned(),
        _ => None,
    };
    if let Some(model) = rename {
        body.insert("model".to_owned(), Value::String(model));
    }
}

/// Removes `scope` from every `cache_control` in `v` (blocks, tools, messages' content).
/// Claude Code marks its system prompt `scope: "global"`; checked live, an API key's request
/// is refused for it, once the opening block is no longer Claude Code's ("only valid when
/// every preceding block is also globally scoped"; tools come first), and without Claude
/// Code's beta at all. The default scope caches the same prefix for the key's own account.
fn unscope_caches(v: &mut Value) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(unscope_caches),
        Value::Object(o) => {
            if let Some(Value::Object(cache)) = o.get_mut("cache_control") {
                cache.remove("scope");
            }
            if let Some(content) = o.get_mut("content") {
                unscope_caches(content);
            }
        }
        _ => {}
    }
}

fn is_identity(text: &str) -> bool {
    text.starts_with(IDENTITY_PREFIX) && !text.contains('\n')
}

/// Takes Claude Code's signature out of `system` and its opening line out of a block of its
/// own: merged into the next text block, or else followed by a line break. What the model
/// reads stays the same.
fn hide_client(system: &mut Value) {
    match system {
        Value::String(text) => {
            if text.starts_with(BILLING_BLOCK_PREFIX) {
                *text = text
                    .split_once('\n')
                    .map_or("", |(_, rest)| rest)
                    .to_owned();
            }
            if is_identity(text) {
                text.push('\n');
            }
        }
        Value::Array(blocks) => {
            blocks.retain(|b| {
                !b.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.starts_with(BILLING_BLOCK_PREFIX))
            });
            let identity = |b: &Value| {
                type_of(b) == "text"
                    && b.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(is_identity)
            };
            if !blocks.first().is_some_and(identity) {
                return;
            }
            let first = blocks.remove(0);
            let line = first.get("text").and_then(Value::as_str).unwrap_or("");
            match blocks.first_mut() {
                Some(next) if type_of(next) == "text" => {
                    let rest = next.get("text").and_then(Value::as_str).unwrap_or("");
                    next["text"] = Value::String(format!("{line}\n\n{rest}"));
                    if next.get("cache_control").is_none()
                        && let Some(cache) = first.get("cache_control")
                    {
                        next["cache_control"] = cache.clone();
                    }
                }
                _ => {
                    let mut first = first.clone();
                    first["text"] = Value::String(format!("{line}\n"));
                    blocks.insert(0, first);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subscription_advisor_is_emulated_on_its_own_credentials() {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-ant-oat01-x"),
        );
        h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("10"));
        h.insert(
            "anthropic-beta",
            HeaderValue::from_static("oauth-2025-04-20,advisor-tool-2026-03-01"),
        );
        let body = serde_json::json!({
            "model": "claude-sonnet-5",
            "tools": [{"type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-5"}],
            "messages": [{"role": "user", "content": "hi"}],
        });
        let r = emulate_advisor(
            "/v1/messages?beta=true",
            &h,
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(r.uri, "https://api.anthropic.com/v1/messages?beta=true");
        assert_eq!(r.headers[header::AUTHORIZATION], "Bearer sk-ant-oat01-x");
        assert!(r.headers.get(header::CONTENT_LENGTH).is_none());
        assert_eq!(r.headers["anthropic-beta"], "oauth-2025-04-20");
        assert_eq!(r.advisor.unwrap().model, "claude-opus-5-5");
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(v["tools"][0]["name"], "advisor");
        assert!(v["tools"][0].get("type").is_none());

        let plain = serde_json::json!({"model": "m", "messages": []});
        let none = emulate_advisor("/v1/messages", &h, &serde_json::to_vec(&plain).unwrap());
        assert!(none.unwrap().is_none());
        assert!(emulate_advisor("/v1/messages", &h, b"[]").is_err());
    }
    use crate::config::{ModelPattern, ProviderId, Route};
    use proptest::prelude::*;
    use serde_json::json;

    const SUB: &str = "Bearer sk-ant-oat01-test-token";

    fn provider(auth: AuthScheme) -> Provider {
        Provider {
            url: "https://relay.example.com/base/".into(),
            auth,
            models: [("claude-opus-5-5".to_owned(), "vendor/opus".to_owned())].into(),
            drop_tools: vec!["advisor_".into()],
            drop_betas: vec!["advisor-tool-".into()],
            advisor: AdvisorMode::Pass,
            price_percent: 100,
        }
    }

    fn sub_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_static(SUB));
        h.insert("x-api-key", HeaderValue::from_static("sk-ant-api-client"));
        h.insert(header::COOKIE, HeaderValue::from_static("session=abc"));
        h.insert(header::HOST, HeaderValue::from_static(ANTHROPIC_HOST));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from_static("10"));
        h.append(
            "anthropic-beta",
            HeaderValue::from_static(
                "claude-code-20250219,oauth-2025-04-20,advisor-tool-2026-03-01",
            ),
        );
        h.append(
            "anthropic-beta",
            HeaderValue::from_static("effort-2025-11-24"),
        );
        h.insert("user-agent", HeaderValue::from_static("claude-cli/1.0"));
        h
    }

    fn body() -> Vec<u8> {
        serde_json::to_vec(&json!({
            "model": "claude-opus-5-5",
            "metadata": {"user_id": "account-1"},
            "data_flow": {"session": "s"},
            "diagnostics": {"previous_message_id": "m"},
            "tools": [
                {"type": "advisor_20260301", "name": "advisor"},
                {"name": "Bash", "input_schema": {}},
            ],
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "server_tool_use", "name": "advisor", "id": "1"},
                    {"type": "advisor_tool_result", "tool_use_id": "1"},
                ]},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "ok"},
                    {"type": "tool_use", "name": "Bash", "id": "2"},
                ]},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn credential_needs_the_oauth_bearer() {
        assert_eq!(credential(&sub_headers()), Credential::Subscription);
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer  sk-ant-oat9"),
        );
        assert_eq!(credential(&h), Credential::Subscription);
        assert_eq!(subscription_token(&h), Some("sk-ant-oat9"));
        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer sk-ant-api03"),
        );
        assert_eq!(credential(&h), Credential::Other);
        h.clear();
        h.insert("x-api-key", HeaderValue::from_static("sk-ant-oat01"));
        assert_eq!(credential(&h), Credential::Other);
        assert_eq!(credential(&HeaderMap::new()), Credential::Other);
    }

    #[test]
    fn inference_paths() {
        assert!(is_inference(&Method::POST, "/v1/messages"));
        assert!(is_inference(&Method::POST, "/v1/messages/count_tokens"));
        assert!(!is_inference(&Method::GET, "/v1/messages"));
        assert!(!is_inference(&Method::POST, "/v1/messagesx"));
        assert!(!is_inference(&Method::POST, "/api/event_logging/v2/batch"));
    }

    #[test]
    fn routes_pick_the_first_match() {
        let mut c = Config::default();
        let relay = ProviderId::parse("relay").unwrap();
        c.providers
            .insert(relay.clone(), provider(AuthScheme::Bearer));
        c.routes.push(Route {
            model: ModelPattern::parse("claude-haiku-*").unwrap(),
            target: Target::Provider(relay.clone()),
        });
        c.routes.push(Route {
            model: ModelPattern::parse("*").unwrap(),
            target: Target::Subscription,
        });
        c.default = Target::Provider(relay.clone());
        assert_eq!(
            resolve(&c, Some("claude-haiku-5-5")),
            &Target::Provider(relay.clone())
        );
        assert_eq!(resolve(&c, Some("claude-opus-5-5")), &Target::Subscription);
        assert_eq!(resolve(&c, None), &Target::Provider(relay));
        assert_eq!(
            request_model(br#"{"model":"m","x":[1]}"#).as_deref(),
            Some("m")
        );
        assert_eq!(request_model(b"[1]"), None);
        assert_eq!(request_model(b"{}"), None);
    }

    #[test]
    fn subscription_token_never_reaches_a_provider() {
        for auth in [AuthScheme::Bearer, AuthScheme::XApiKey] {
            let r = route(
                &provider(auth),
                "pk-1",
                "/v1/messages?beta=true",
                &sub_headers(),
                &body(),
            )
            .unwrap();
            for (name, value) in &r.headers {
                let v = value.to_str().unwrap();
                assert!(!v.contains("sk-ant-oat"), "{name}");
                assert!(!v.contains("sk-ant-api-client"), "{name}");
            }
            assert!(r.headers.get(header::COOKIE).is_none());
            assert!(r.headers.get(header::HOST).is_none());
            assert!(r.headers.get(header::CONTENT_LENGTH).is_none());
            match auth {
                AuthScheme::Bearer => {
                    assert_eq!(r.headers[header::AUTHORIZATION], "Bearer pk-1");
                    assert!(r.headers.get("x-api-key").is_none());
                }
                AuthScheme::XApiKey => {
                    assert_eq!(r.headers["x-api-key"], "pk-1");
                    assert!(r.headers.get(header::AUTHORIZATION).is_none());
                }
            }
            assert!(r.headers.values().any(|v| v.is_sensitive()));
        }
    }

    #[test]
    fn rewrites_url_betas_and_body() {
        let r = route(
            &provider(AuthScheme::Bearer),
            "pk-1",
            "/v1/messages?beta=true",
            &sub_headers(),
            &body(),
        )
        .unwrap();
        assert_eq!(
            r.uri,
            "https://relay.example.com/base/v1/messages?beta=true"
        );
        assert_eq!(r.headers["anthropic-beta"], "effort-2025-11-24");
        assert!(r.headers.get("user-agent").is_none());
        let b: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(
            b,
            json!({
                "model": "vendor/opus",
                "tools": [{"name": "Bash", "input_schema": {}}],
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": [{"type": "text", "text": "."}]},
                    {"role": "assistant", "content": [
                        {"type": "text", "text": "ok"},
                        {"type": "tool_use", "name": "Bash", "id": "2"},
                    ]},
                ],
            })
        );
    }

    #[test]
    fn claude_code_is_not_named_to_a_provider() {
        let mut h = sub_headers();
        h.insert("x-app", HeaderValue::from_static("cli"));
        h.insert("x-claude-code-session-id", HeaderValue::from_static("s-1"));
        h.insert("x-stainless-lang", HeaderValue::from_static("js"));
        let identity = "You are Claude Code, Anthropic's official CLI for Claude.";
        let body = json!({"model": "m", "system": [
            {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.331; cc_entrypoint=cli; cch=0;"},
            {"type": "text", "text": identity, "cache_control": {"type": "ephemeral"}},
            {"type": "text", "text": "You help with code."},
        ], "messages": []});
        let r = route(
            &provider(AuthScheme::XApiKey),
            "pk-1",
            "/v1/messages",
            &h,
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        for name in ["user-agent", "x-app", "x-claude-code-session-id"] {
            assert!(r.headers.get(name).is_none(), "{name}");
        }
        assert_eq!(r.headers["x-stainless-lang"], "js");
        let b: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(
            b["system"],
            json!([{"type": "text", "text": format!("{identity}\n\nYou help with code."), "cache_control": {"type": "ephemeral"}}])
        );

        let mut scoped = json!({"system": [{"type": "text", "text": "a", "cache_control": {"type": "ephemeral", "scope": "global"}}],
            "tools": [{"name": "t", "cache_control": {"type": "ephemeral", "scope": "global", "ttl": "1h"}}],
            "messages": [{"role": "user", "content": [{"type": "tool_result", "content": [{"type": "text", "text": "x", "cache_control": {"scope": "global"}}]}]}]});
        sanitize(
            scoped.as_object_mut().unwrap(),
            &provider(AuthScheme::XApiKey),
        );
        assert!(!scoped.to_string().contains("scope"), "{scoped}");
        assert_eq!(
            scoped["tools"][0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );

        let mut alone = json!([{"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."}]);
        hide_client(&mut alone);
        assert!(alone[0]["text"].as_str().unwrap().ends_with("SDK.\n"));
        let mut text = json!(format!("x-anthropic-billing-header: v;\n{identity}"));
        hide_client(&mut text);
        assert_eq!(text, json!(format!("{identity}\n")));
        let mut other =
            json!([{"type": "text", "text": "Be brief."}, {"type": "text", "text": identity}]);
        let before = other.clone();
        hide_client(&mut other);
        assert_eq!(other, before, "only an opening block is a signature");
    }

    #[test]
    fn keeps_metadata_without_the_user_id_and_drops_emptied_tools() {
        let body = json!({"metadata": {"user_id": "u", "x": 1}, "tools": [{"type": "advisor_1", "name": "a"}]});
        let r = route(
            &provider(AuthScheme::Bearer),
            "k",
            "/v1/messages",
            &HeaderMap::new(),
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        let b: Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(b, json!({"metadata": {"x": 1}}));
    }

    #[test]
    fn refuses_what_it_cannot_inspect() {
        let p = provider(AuthScheme::Bearer);
        let h = sub_headers();
        assert_eq!(
            route(&p, "k", "/v1/messages", &h, b"not json").unwrap_err(),
            RouteError::Body
        );
        assert_eq!(
            route(&p, "k", "/v1/messages", &h, b"[1,2]").unwrap_err(),
            RouteError::Body
        );
        let deep = format!("{{\"a\":{}{}}}", "[".repeat(10_000), "]".repeat(10_000));
        assert_eq!(
            route(&p, "k", "/v1/messages", &h, deep.as_bytes()).unwrap_err(),
            RouteError::Body
        );
        let mut gz = h.clone();
        gz.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert_eq!(
            route(&p, "k", "/v1/messages", &gz, b"{}").unwrap_err(),
            RouteError::Encoded
        );
        let big = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(
            route(&p, "k", "/v1/messages", &h, &big).unwrap_err(),
            RouteError::TooLarge
        );
        assert_eq!(
            route(&p, "k", "v1/messages", &h, b"{}").unwrap_err(),
            RouteError::Uri
        );
        assert_eq!(
            route(&p, "k", "/a b", &h, b"{}").unwrap_err(),
            RouteError::Uri
        );
    }

    #[test]
    fn refuses_keys_that_could_inject_headers() {
        let p = provider(AuthScheme::XApiKey);
        for bad in ["", "a\r\nx-evil: 1", "a b", "ключ"] {
            assert_eq!(
                route(&p, bad, "/v1/messages", &sub_headers(), b"{}").unwrap_err(),
                RouteError::Key,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn strips_only_the_claude_code_beta_for_api_keys() {
        let mut h = sub_headers();
        strip_client_betas(&mut h);
        assert_eq!(
            h["anthropic-beta"],
            "oauth-2025-04-20,advisor-tool-2026-03-01,effort-2025-11-24"
        );
        let mut h = HeaderMap::new();
        h.insert(
            "anthropic-beta",
            HeaderValue::from_static("claude-code-20250219"),
        );
        strip_client_betas(&mut h);
        assert!(h.get("anthropic-beta").is_none());
    }

    proptest! {
        #[test]
        fn hostile_bodies_never_panic_or_leak(
            body in proptest::collection::vec(any::<u8>(), 0..512),
            extra in "[ -~]{0,64}",
        ) {
            let mut h = sub_headers();
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer sk-ant-oat{extra}")) {
                h.append(header::AUTHORIZATION, v);
            }
            let _ = request_model(&body);
            if let Ok(r) = route(&provider(AuthScheme::Bearer), "k", "/v1/messages", &h, &body) {
                for v in r.headers.values() {
                    prop_assert!(!v.as_bytes().windows(10).any(|w| w == b"sk-ant-oat"));
                }
            }
        }

        #[test]
        fn json_bodies_lose_every_identifier(user in "[a-z]{1,10}", text in ".{0,40}") {
            let body = json!({"metadata": {"user_id": user}, "data_flow": 1, "diagnostics": 2,
                "messages": [{"role": "user", "content": [{"type": "text", "text": text}]}]});
            let r = route(&provider(AuthScheme::Bearer), "k", "/v1/messages", &HeaderMap::new(),
                &serde_json::to_vec(&body).unwrap()).unwrap();
            let b: Value = serde_json::from_slice(&r.body).unwrap();
            prop_assert!(b.get("metadata").is_none());
            prop_assert!(b.get("data_flow").is_none());
            prop_assert!(b.get("diagnostics").is_none());
        }
    }
}
