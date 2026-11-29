//! The per-request decision.

use std::sync::Arc;
use std::time::{Duration, Instant};

use claumaleon_route::offload::{
    AnswerFormat, AnswerUsage, CLAUDE_TOOLS_NOTE, ClaudeTool, GENERAL_AGENT, TOOL_ID_PREFIX,
    ToolResult, claude_tools, compact_prompt, explore_prompt, general_prompt, helper_task,
    is_general_start, message, message_events, message_rest_events, message_start_event,
    overloaded_event, read_only_agent, tool_results,
};
use claumaleon_route::sse::Event;
use claumaleon_route::{
    ANTHROPIC_HOST, Config, Credential, MAX_BODY_BYTES, ProviderId, RouteError, Target, credential,
    emulate_advisor, is_inference, resolve, route, strip_client_betas, subscription_token,
    threads_refusal,
};
use claumaleon_secrets::SecretStore;
use claumaleon_usage::{RequestInfo, TaskKind, claude_limits_from_headers, describe};
use http_body_util::{BodyExt, Limited};
use hudsucker::hyper::body::Bytes;
use hudsucker::hyper::{Method, Request, Response, StatusCode, Version, header};
use hudsucker::{Body, HttpContext, HttpHandler, RequestOrResponse};
use serde_json::Value;

use crate::emulate::{Emulation, PING_EVERY};
use crate::offload::{OFFLOAD_TARGET, OffloadAnswer, OffloadJob, Offloader};
use crate::tap::{Pending, UsageSink, channel, now_ms, submit, tap};
use crate::{Routing, provider_key_name};

/// How long a handed-over request waits for its answer before the response begins: Claude
/// Code gives up on a response whose headers have not come within three minutes.
const HEADERS_WITHIN: Duration = Duration::from_secs(150);

/// Chunks buffered towards Claude Code for a late answer.
const LATE_CHANNEL: usize = 16;

/// The report a read-only subagent gets when Antigravity fails after the response began.
const EXPLORE_FAILED: &str = "This subagent ran on Antigravity (through claumaleon), which \
did not finish the task. Nothing was found: do the search yourself or try again.";

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn answer_usage(answer: &OffloadAnswer) -> AnswerUsage {
    AnswerUsage {
        input: answer.tokens.input,
        output: answer.tokens.output,
        cache_read: answer.tokens.cache_read,
    }
}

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
    /// The request went to Anthropic on the subscription: its response may carry limits.
    on_subscription: bool,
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
            on_subscription: false,
        }
    }

    /// Keeps the subscription limits on the response to a request that went to Anthropic on the
    /// subscription.
    fn observe(&mut self, headers: &header::HeaderMap) {
        if std::mem::take(&mut self.on_subscription) {
            self.routing
                .saw_limits(claude_limits_from_headers(headers), now_ms());
        }
    }

    /// Hands a compaction (`kind` [`TaskKind::Compact`]), a read-only subagent
    /// ([`TaskKind::Subagent`], `agent` Explore or Plan) or a background request
    /// ([`TaskKind::Utility`], with the answer's `format`) to the offloader and answers with its
    /// text as the whole response; `None` sends the request the usual way. An answer not ready
    /// within [`HEADERS_WITHIN`] is streamed late (see [`Handler::late`]), but for background
    /// requests, whose answer must be checked before anything is sent.
    /// A subagent given Claude Code's `tools` may answer with calls of them: they go to
    /// Claude Code as `tool_use`, and its next request goes on with [`Handler::resume`].
    #[allow(clippy::too_many_arguments)] // the task and the request it stands for
    async fn hand_over(
        &self,
        kind: TaskKind,
        agent: Option<&str>,
        format: Option<AnswerFormat>,
        prompt: String,
        tools: Vec<ClaudeTool>,
        info: &RequestInfo,
        at_ms: u64,
        started: Instant,
    ) -> Option<Response<Body>> {
        let job = OffloadJob {
            kind,
            agent: agent.map(str::to_owned),
            format,
            session: info.session.clone(),
            project: info.project.clone(),
            workspace: info.workspace.clone(),
            model: info.model.clone(),
            prompt,
            tools,
        };
        let offloader = self.offloader.clone();
        let work = tokio::spawn(async move { offloader.offload(job).await });
        self.respond(kind, info, work, at_ms, started).await
    }

    /// Goes on with the subagent whose calls of Claude Code's tools `results` answer; `None`
    /// when none waits, and the request goes the usual way (the model there carries on).
    async fn resume(
        &self,
        results: Vec<ToolResult>,
        info: &RequestInfo,
        at_ms: u64,
        started: Instant,
    ) -> Option<Response<Body>> {
        let offloader = self.offloader.clone();
        let work = tokio::spawn(async move { offloader.resume(results).await });
        self.respond(TaskKind::Subagent, info, work, at_ms, started)
            .await
    }

    /// The response for the answer `work` gives: at once, or late (see [`Handler::late`]).
    async fn respond(
        &self,
        kind: TaskKind,
        info: &RequestInfo,
        mut work: tokio::task::JoinHandle<Option<OffloadAnswer>>,
        at_ms: u64,
        started: Instant,
    ) -> Option<Response<Body>> {
        let answer = match tokio::time::timeout(HEADERS_WITHIN, &mut work).await {
            Ok(done) => done.ok()??,
            Err(_) if !info.stream || kind == TaskKind::Utility => work.await.ok()??,
            Err(_) => return Some(self.late(kind, info.clone(), work, at_ms, started)),
        };
        self.account(kind, info, &answer, at_ms, started);
        let id = format!("msg_claumaleon_{at_ms}");
        let model = info.model.as_deref().unwrap_or(&answer.model);
        let usage = answer_usage(&answer);
        let (body, content_type) = if info.stream {
            (
                message_events(&id, model, &answer.text, &answer.calls, usage),
                "text/event-stream",
            )
        } else {
            (
                message(&id, model, &answer.text, &answer.calls, usage)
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

    /// The usage record of a handed-over request.
    fn account(
        &self,
        kind: TaskKind,
        info: &RequestInfo,
        answer: &OffloadAnswer,
        at_ms: u64,
        started: Instant,
    ) {
        tracing::info!(model = %answer.model, ?kind, "handed to antigravity");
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
                kind,
                Some(&answer.model),
                answer.tokens,
                200,
                Some("end_turn".to_owned()),
            ),
        );
    }

    /// A streamed answer that is late: `message_start` at once and a `ping` every
    /// [`PING_EVERY`], so Claude Code keeps waiting, then the text. The request can no
    /// longer go the usual way, so a task that fails now ends the stream: a subagent with a
    /// report saying so (the agent that started it can search itself), a compaction with an
    /// `overloaded_error` (Claude Code keeps the conversation and may try again).
    fn late(
        &self,
        kind: TaskKind,
        info: RequestInfo,
        work: tokio::task::JoinHandle<Option<OffloadAnswer>>,
        at_ms: u64,
        started: Instant,
    ) -> Response<Body> {
        let (tx, body) = channel(LATE_CHANNEL);
        let this = self.clone();
        tokio::spawn(async move {
            let id = format!("msg_claumaleon_{at_ms}");
            let model = info
                .model
                .clone()
                .unwrap_or_else(|| OFFLOAD_TARGET.to_owned());
            let start = message_start_event(&id, &model, AnswerUsage::default());
            if tx.send(Bytes::from(start)).await.is_err() {
                return;
            }
            tokio::pin!(work);
            let mut tick = tokio::time::interval(PING_EVERY);
            tick.tick().await;
            let ping = Event::new("ping", r#"{"type":"ping"}"#.to_owned()).encode();
            let outcome = loop {
                tokio::select! {
                    done = &mut work => break done.ok().flatten(),
                    _ = tick.tick() => {
                        if tx.send(Bytes::from(ping.clone())).await.is_err() {
                            return;
                        }
                    }
                }
            };
            let end = match outcome {
                Some(answer) => {
                    this.account(kind, &info, &answer, at_ms, started);
                    message_rest_events(&answer.text, &answer.calls, answer_usage(&answer))
                }
                None if kind == TaskKind::Subagent => {
                    message_rest_events(EXPLORE_FAILED, &[], AnswerUsage::default())
                }
                None => overloaded_event("claumaleon: Antigravity did not answer; try again"),
            };
            let _ = tx.send(Bytes::from(end)).await;
        });
        let mut res = Response::new(body);
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/event-stream"),
        );
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        );
        res
    }

    async fn decide(&mut self, req: Request<Body>) -> Result<RequestOrResponse, Refusal> {
        let (mut parts, body) = req.into_parts();
        if credential(&parts.headers) == Credential::Other {
            strip_client_betas(&mut parts.headers);
            return Ok(Request::from_parts(parts, body).into());
        }
        if let Some(token) = subscription_token(&parts.headers) {
            self.routing.saw_token(token);
        }
        if !is_inference(&parts.method, parts.uri.path()) {
            self.on_subscription = true;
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
        // The results of Claude Code's tools a handed-over subagent called.
        if accounted
            && contains(&bytes, TOOL_ID_PREFIX.as_bytes())
            && let Ok(request) = serde_json::from_slice::<Value>(&bytes)
            && let Some(results) = tool_results(&request)
        {
            if let Some(res) = self.resume(results, &info, at_ms, started).await {
                return Ok(res.into());
            }
            tracing::info!("no handed-over subagent waits for these tool results");
        }
        if accounted
            && info.kind == TaskKind::Compact
            && config.antigravity.compact
            && let Ok(prompt) = compact_prompt(
                &bytes,
                config.antigravity.project_files && info.project.is_some(),
            )
            && let Some(res) = self
                .hand_over(
                    TaskKind::Compact,
                    None,
                    None,
                    prompt,
                    Vec::new(),
                    &info,
                    at_ms,
                    started,
                )
                .await
        {
            return Ok(res.into());
        }
        // A read-only subagent needs the project to read; without one it stays.
        if accounted && info.read_only_start && info.project.is_some() {
            let agent = read_only_agent(info.agent.as_deref(), &bytes);
            let wanted = match agent {
                "Plan" => config.antigravity.plan,
                _ => config.antigravity.explore,
            };
            let tools = if config.antigravity.claude_tools {
                serde_json::from_slice::<Value>(&bytes)
                    .map(|r| claude_tools(&r))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if wanted
                && let Ok(mut prompt) = explore_prompt(&bytes)
                && let Some(res) = {
                    if !tools.is_empty() {
                        prompt.push_str(CLAUDE_TOOLS_NOTE);
                    }
                    self.hand_over(
                        TaskKind::Subagent,
                        Some(agent),
                        None,
                        prompt,
                        tools,
                        &info,
                        at_ms,
                        started,
                    )
                    .await
                }
            {
                return Ok(res.into());
            }
        }
        // A general-purpose subagent changes files only through Claude Code's tools.
        if accounted
            && config.antigravity.general
            && info.project.is_some()
            && info.agent.as_deref() == Some(GENERAL_AGENT)
            && let Ok(request) = serde_json::from_slice::<Value>(&bytes)
            && is_general_start(info.agent.as_deref(), &request)
            && let Some(tools) = Some(claude_tools(&request)).filter(|t| !t.is_empty())
            && let Ok(prompt) = general_prompt(&bytes)
            && let Some(res) = self
                .hand_over(
                    TaskKind::Subagent,
                    Some(GENERAL_AGENT),
                    None,
                    prompt,
                    tools,
                    &info,
                    at_ms,
                    started,
                )
                .await
        {
            return Ok(res.into());
        }
        // Titles, labels and recaps whose answer format is known.
        if accounted
            && config.antigravity.utility
            && let Some(task) = helper_task(&bytes)
            && let Some(res) = self
                .hand_over(
                    TaskKind::Utility,
                    Some(task.helper.name()),
                    Some(task.format),
                    task.prompt,
                    Vec::new(),
                    &info,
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
            self.on_subscription = true;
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
        self.observe(res.headers());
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

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_route::message::MessageBuilder;
    use claumaleon_route::sse::Decoder;
    use claumaleon_secrets_memory::MemoryStore;
    use claumaleon_usage::Tokens;

    /// Answers after `after`, or not at all.
    struct Slow {
        after: Duration,
        answer: Option<&'static str>,
    }

    #[async_trait::async_trait]
    impl Offloader for Slow {
        async fn offload(&self, _job: OffloadJob) -> Option<OffloadAnswer> {
            tokio::time::sleep(self.after).await;
            self.answer.map(|text| OffloadAnswer {
                text: text.to_owned(),
                model: "gemini-4-neon".to_owned(),
                tokens: Tokens::default(),
                calls: Vec::new(),
            })
        }
    }

    fn info(stream: bool) -> RequestInfo {
        RequestInfo {
            model: Some("claude-opus-5-5".into()),
            session: None,
            project: Some("/tmp/proj".into()),
            workspace: Some("/tmp/proj".into()),
            kind: TaskKind::Subagent,
            stream,
            threaded: false,
            agent: Some("Explore".into()),
            read_only_start: true,
        }
    }

    fn handler(after: Duration, answer: Option<&'static str>) -> Handler {
        let (sink, _usage) = tokio::sync::mpsc::channel(8);
        Handler::new(
            Arc::new(Routing::new(Config::default())),
            Arc::new(MemoryStore::new()),
            reqwest::Client::new(),
            sink,
            Arc::new(Slow { after, answer }),
        )
    }

    async fn events(res: Response<Body>) -> Vec<(String, serde_json::Value)> {
        let wire = res.into_body().collect().await.unwrap().to_bytes();
        let mut events = Vec::new();
        let mut d = Decoder::new();
        d.push(&wire, &mut events).unwrap();
        d.finish(&mut events).unwrap();
        events
            .into_iter()
            .map(|e| (e.event, serde_json::from_str(&e.data).unwrap()))
            .collect()
    }

    #[tokio::test]
    async fn the_subscription_token_and_limits_are_kept() {
        let mut h = handler(Duration::ZERO, None);
        let req = Request::builder()
            .method(Method::GET)
            .uri("https://api.anthropic.com/api/oauth/profile")
            .header(header::AUTHORIZATION, "Bearer sk-ant-oat01-abc")
            .body(Body::empty())
            .unwrap();
        assert!(matches!(
            h.decide(req).await,
            Ok(RequestOrResponse::Request(_))
        ));
        let token = h.routing.subscription_token().unwrap();
        assert_eq!(token.expose_str(), Some("sk-ant-oat01-abc"));

        let mut headers = header::HeaderMap::new();
        headers.insert(
            "anthropic-ratelimit-unified-7d-utilization",
            header::HeaderValue::from_static("0.5"),
        );
        h.observe(&headers);
        let (limits, _) = h.routing.subscription_limits().unwrap();
        assert_eq!(limits[0].used, 0.5);

        // Only after a request that went to Anthropic on the subscription.
        headers.insert(
            "anthropic-ratelimit-unified-7d-utilization",
            header::HeaderValue::from_static("0.9"),
        );
        h.observe(&headers);
        assert_eq!(h.routing.subscription_limits().unwrap().0[0].used, 0.5);
    }

    #[tokio::test(start_paused = true)]
    async fn late_answers_stream_with_pings() {
        let h = handler(Duration::from_secs(200), Some("Found it."));
        let res = h
            .hand_over(
                TaskKind::Subagent,
                None,
                None,
                "p".into(),
                Vec::new(),
                &info(true),
                1,
                Instant::now(),
            )
            .await
            .unwrap();
        let events = events(res).await;
        assert_eq!(events[0].0, "message_start");
        let pings = events.iter().filter(|(n, _)| n == "ping").count();
        assert!(pings >= 3, "{pings} pings over the 50 late seconds");
        let mut m = MessageBuilder::new();
        for (_, data) in &events {
            m.apply(data).unwrap();
        }
        assert_eq!(
            m.content(),
            vec![serde_json::json!({"type": "text", "text": "Found it."})]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn late_failures_end_the_stream() {
        let h = handler(Duration::from_secs(200), None);
        let res = h
            .hand_over(
                TaskKind::Subagent,
                None,
                None,
                "p".into(),
                Vec::new(),
                &info(true),
                1,
                Instant::now(),
            )
            .await
            .unwrap();
        let mut m = MessageBuilder::new();
        for (_, data) in &events(res).await {
            m.apply(data).unwrap();
        }
        assert_eq!(m.content()[0]["text"], EXPLORE_FAILED);

        let res = h
            .hand_over(
                TaskKind::Compact,
                None,
                None,
                "p".into(),
                Vec::new(),
                &info(true),
                1,
                Instant::now(),
            )
            .await
            .unwrap();
        let events = events(res).await;
        let (name, data) = events.last().unwrap();
        assert_eq!(name, "error");
        assert_eq!(data["error"]["type"], "overloaded_error");
    }

    #[tokio::test(start_paused = true)]
    async fn early_failures_go_the_usual_way() {
        let h = handler(Duration::from_secs(10), None);
        assert!(
            h.hand_over(
                TaskKind::Subagent,
                None,
                None,
                "p".into(),
                Vec::new(),
                &info(true),
                1,
                Instant::now()
            )
            .await
            .is_none()
        );
        let h = handler(Duration::from_secs(200), None);
        assert!(
            h.hand_over(
                TaskKind::Subagent,
                None,
                None,
                "p".into(),
                Vec::new(),
                &info(false),
                1,
                Instant::now()
            )
            .await
            .is_none(),
            "a response that does not stream just waits"
        );
        assert!(
            h.hand_over(
                TaskKind::Utility,
                Some("title"),
                None,
                "p".into(),
                Vec::new(),
                &info(true),
                1,
                Instant::now()
            )
            .await
            .is_none(),
            "a background request waits even when it streams"
        );
    }
}
