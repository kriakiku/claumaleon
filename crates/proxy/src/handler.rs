//! The per-request decision.

use std::sync::Arc;
use std::time::Instant;

use claumaleon_route::offload::{AnswerUsage, compact_prompt, message, message_events};
use claumaleon_route::{
    ANTHROPIC_HOST, Config, Credential, MAX_BODY_BYTES, ProviderId, RouteError, Target, credential,
    emulate_advisor, is_inference, resolve, route, strip_client_betas, threads_refusal,
};
use claumaleon_secrets::SecretStore;
use claumaleon_usage::{RequestInfo, TaskKind, describe};
use http_body_util::{BodyExt, Limited};
use hudsucker::hyper::{Method, Request, Response, StatusCode, Version, header};
use hudsucker::{Body, HttpContext, HttpHandler, RequestOrResponse};

use crate::emulate::Emulation;
use crate::offload::{OFFLOAD_TARGET, OffloadJob, Offloader};
use crate::tap::{Pending, UsageSink, now_ms, submit, tap};
use crate::{Routing, provider_key_name};

/// The path whose responses carry usage (`count_tokens` below it does not).
const MESSAGES_PATH: &str = "/v1/messages";

/// Why a request that had to be routed was answered with an error instead.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    #[error("request body larger than {MAX_BODY_BYTES} bytes")]
    TooLarge,
    #[error("request body could not be read")]
    Body,
    #[error("provider {0} is not configured")]
    UnknownProvider(ProviderId),
    #[error("no key for provider {0}; add it in the menu or with `claumaleon key set {0}`")]
    NoKey(ProviderId),
    #[error("the key of provider {0} is not text")]
    KeyNotText(ProviderId),
    #[error("secret store failed")]
    Secrets,
    #[error(transparent)]
    Route(#[from] RouteError),
}

impl Refusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::TooLarge | Self::Route(RouteError::TooLarge) => StatusCode::PAYLOAD_TOO_LARGE,
            _ => StatusCode::BAD_GATEWAY,
        }
    }
}

/// An error in the shape of an Anthropic API error, so Claude Code shows the message.
/// Whether requests must carry the whole conversation: a provider or Antigravity never saw
/// what a Message Thread leaves out (only Anthropic keeps it).
fn needs_whole_requests(config: &Config, info: &RequestInfo) -> bool {
    config.antigravity.compact
        || config.antigravity.advisor
        || matches!(resolve(config, info.model.as_deref()), Target::Provider(_))
}

/// The 400 after which Claude Code drops the Message Threads beta for the session and sends
/// the request again with every message.
fn threads_refused() -> Response<Body> {
    let body = serde_json::json!({
        "type": "error",
        "error": {"type": "invalid_request_error", "message": threads_refusal()},
    });
    let mut res = Response::new(Body::from(body.to_string()));
    *res.status_mut() = StatusCode::BAD_REQUEST;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    res
}

pub(crate) fn error_response(status: StatusCode, message: &str) -> Response<Body> {
    let body = serde_json::json!({
        "type": "error",
        "error": {"type": "api_error", "message": format!("claumaleon: {message}")},
    });
    let mut res = Response::new(Body::from(body.to_string()));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    res
}

/// Cloned for every request by hudsucker, so `pending` belongs to one request: set by
/// `handle_request`, taken by `handle_response`.
#[derive(Clone)]
pub(crate) struct Handler {
    routing: Arc<Routing>,
    secrets: Arc<dyn SecretStore>,
    client: reqwest::Client,
    sink: UsageSink,
    offloader: Arc<dyn Offloader>,
    pending: Option<Pending>,
}

impl Handler {
    pub(crate) fn new(
        routing: Arc<Routing>,
        secrets: Arc<dyn SecretStore>,
        client: reqwest::Client,
        sink: UsageSink,
        offloader: Arc<dyn Offloader>,
    ) -> Self {
        Self {
            routing,
            secrets,
            client,
            sink,
            offloader,
            pending: None,
        }
    }

    /// Hands a compaction to the offloader; `None` sends it the usual way.
    async fn compact(
        &self,
        bytes: &[u8],
        info: &RequestInfo,
        project_files: bool,
        at_ms: u64,
        started: Instant,
    ) -> Option<Response<Body>> {
        let prompt = compact_prompt(bytes, project_files && info.project.is_some()).ok()?;
        let job = OffloadJob {
            kind: TaskKind::Compact,
            session: info.session.clone(),
            project: info.project.clone(),
            model: info.model.clone(),
            prompt,
        };
        let answer = self.offloader.offload(job).await?;
        tracing::info!(model = %answer.model, "compaction handed to antigravity");
        let pending = Pending {
            at_ms,
            started,
            target: OFFLOAD_TARGET.to_owned(),
            info: info.clone(),
            renamed: false,
        };
        submit(
            &self.sink,
            pending.record(
                TaskKind::Compact,
                Some(&answer.model),
                answer.tokens,
                200,
                Some("end_turn".to_owned()),
            ),
        );
        let id = format!("msg_claumaleon_{at_ms}");
        let model = info.model.as_deref().unwrap_or(&answer.model);
        let usage = AnswerUsage {
            input: answer.tokens.input,
            output: answer.tokens.output,
            cache_read: answer.tokens.cache_read,
        };
        let (body, content_type) = if info.stream {
            (
                message_events(&id, model, &answer.text, usage),
                "text/event-stream",
            )
        } else {
            (
                message(&id, model, &answer.text, usage)
                    .to_string()
                    .into_bytes(),
                "application/json",
            )
        };
        let mut res = Response::new(Body::from(body));
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static(content_type),
        );
        Some(res)
    }

    async fn decide(&mut self, req: Request<Body>) -> Result<RequestOrResponse, Refusal> {
        let (mut parts, body) = req.into_parts();
        if credential(&parts.headers) == Credential::Other {
            strip_client_betas(&mut parts.headers);
            return Ok(Request::from_parts(parts, body).into());
        }
        if !is_inference(&parts.method, parts.uri.path()) {
            return Ok(Request::from_parts(parts, body).into());
        }
        let config = self.routing.current();
        let at_ms = now_ms();
        let started = Instant::now();
        let accounted = parts.uri.path() == MESSAGES_PATH;
        // Usage is read from the response, which therefore must not be compressed.
        parts.headers.insert(
            header::ACCEPT_ENCODING,
            header::HeaderValue::from_static("identity"),
        );

        let bytes = Limited::new(body, MAX_BODY_BYTES)
            .collect()
            .await
            .map_err(|e| {
                if e.is::<http_body_util::LengthLimitError>() {
                    Refusal::TooLarge
                } else {
                    Refusal::Body
                }
            })?
            .to_bytes();
        let info = describe(&parts.headers, &bytes);
        if accounted && info.threaded && needs_whole_requests(&config, &info) {
            tracing::info!("a Message Thread request; Claude Code is asked to send it whole");
            return Ok(threads_refused().into());
        }
        if accounted
            && info.kind == TaskKind::Compact
            && config.antigravity.compact
            && let Some(res) = self
                .compact(
                    &bytes,
                    &info,
                    config.antigravity.project_files,
                    at_ms,
                    started,
                )
                .await
        {
            return Ok(res.into());
        }
        let target = resolve(&config, info.model.as_deref());
        let mut pending = Pending {
            at_ms,
            started,
            target: target.to_string(),
            info,
            renamed: false,
        };
        let Target::Provider(id) = target else {
            // The subscription runs its advisor itself unless Antigravity takes the advice.
            let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
            if accounted
                && config.antigravity.advisor
                && let Ok(Some(mut routed)) = emulate_advisor(path, &parts.headers, &bytes)
                && let Some(spec) = routed.advisor.take()
            {
                tracing::info!(advisor = %spec.model, "subscription, advisor emulated");
                let emulation = Emulation {
                    client: self.client.clone(),
                    config: config.clone(),
                    secrets: self.secrets.clone(),
                    sink: self.sink.clone(),
                    offloader: self.offloader.clone(),
                    routed,
                    spec,
                    original: parts.headers,
                    pending,
                };
                return Ok(emulation.run().await.into());
            }
            self.pending = accounted.then_some(pending);
            return Ok(Request::from_parts(parts, Body::from(bytes)).into());
        };

        let provider = config
            .providers
            .get(id)
            .ok_or_else(|| Refusal::UnknownProvider(id.clone()))?;
        let key = self
            .secrets
            .get(&provider_key_name(id))
            .await
            .map_err(|_| Refusal::Secrets)?
            .ok_or_else(|| Refusal::NoKey(id.clone()))?;
        let key_text = key
            .expose_str()
            .ok_or_else(|| Refusal::KeyNotText(id.clone()))?;
        let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        let mut routed = route(provider, key_text, path, &parts.headers, &bytes)?;
        pending.renamed = pending
            .info
            .model
            .as_ref()
            .is_some_and(|m| provider.models.contains_key(m));

        if accounted && let Some(spec) = routed.advisor.take() {
            tracing::info!(provider = %id, advisor = %spec.model, "routed, advisor emulated");
            let emulation = Emulation {
                client: self.client.clone(),
                config: config.clone(),
                secrets: self.secrets.clone(),
                sink: self.sink.clone(),
                offloader: self.offloader.clone(),
                routed,
                spec,
                original: parts.headers,
                pending,
            };
            return Ok(emulation.run().await.into());
        }
        self.pending = accounted.then_some(pending);

        let mut out = Request::new(Body::from(routed.body));
        *out.method_mut() = parts.method;
        *out.uri_mut() = routed.uri;
        *out.version_mut() = Version::HTTP_11;
        *out.headers_mut() = routed.headers;
        tracing::info!(provider = %id, "routed");
        Ok(out.into())
    }
}

impl HttpHandler for Handler {
    async fn handle_request(
        &mut self,
        _ctx: &HttpContext,
        req: Request<Body>,
    ) -> RequestOrResponse {
        if req.method() == Method::CONNECT || req.uri().host() != Some(ANTHROPIC_HOST) {
            return req.into();
        }
        match self.decide(req).await {
            Ok(out) => out,
            Err(refusal) => {
                tracing::warn!(error = %refusal, "refused");
                error_response(refusal.status(), &refusal.to_string()).into()
            }
        }
    }

    async fn handle_response(&mut self, _ctx: &HttpContext, res: Response<Body>) -> Response<Body> {
        let status = res.status().as_u16();
        if !res.status().is_success() {
            tracing::info!(status, "upstream answered with an error");
        }
        let Some(pending) = self.pending.take() else {
            return res;
        };
        let stream = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let (parts, body) = res.into_parts();
        let body = tap(body, stream, pending, status, self.sink.clone());
        Response::from_parts(parts, body)
    }

    async fn handle_error(
        &mut self,
        _ctx: &HttpContext,
        _err: hudsucker::hyper_util::client::legacy::Error,
    ) -> Response<Body> {
        tracing::warn!("upstream request failed");
        if let Some(p) = self.pending.take() {
            crate::tap::submit(
                &self.sink,
                p.record(
                    p.info.kind,
                    None,
                    claumaleon_usage::Tokens::default(),
                    502,
                    None,
                ),
            );
        }
        error_response(StatusCode::BAD_GATEWAY, "upstream request failed")
    }

    async fn should_intercept_connect(&mut self, _ctx: &HttpContext, req: &Request<Body>) -> bool {
        req.uri().host() == Some(ANTHROPIC_HOST)
    }
}
