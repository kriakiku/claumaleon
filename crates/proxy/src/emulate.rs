//! The advisor emulation: one request of Claude Code becomes as many provider requests as the
//! turn needs, plus one request to the advisor model per consultation.
//!
//! The provider streams its turn; the proxy passes it on, shows its call of the `advisor` tool
//! as Anthropic's `server_tool_use`, holds the end of the message, asks the advisor (sending
//! `ping`s while it waits, as the API does), adds the `advisor_tool_result` and continues the
//! provider's turn with the advice. Claude Code sees one message, as from Anthropic.

use std::sync::Arc;
use std::time::{Duration, Instant};

use claumaleon_route::advisor::{
    ADVISOR_NAME, Advice, AdvisorSpec, MAX_ADVISOR_CALLS, advice_of, advisor_body, continue_turn,
    error_code, result_block, server_tool_use_block,
};
use claumaleon_route::message::MessageBuilder;
use claumaleon_route::offload::advisor_prompt;
use claumaleon_route::sse::{Decoder, Event};
use claumaleon_route::{ANTHROPIC_HOST, Config, MAX_BODY_BYTES, Routed, Target, resolve, route};
use claumaleon_secrets::SecretStore;
use claumaleon_usage::{TaskKind, Tokens};
use hudsucker::Body;
use hudsucker::hyper::body::Bytes;
use hudsucker::hyper::{HeaderMap, Response, StatusCode, header};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::handler::error_response;
use crate::offload::{OFFLOAD_TARGET, OffloadJob, Offloader};
use crate::provider_key_name;
use crate::tap::{Pending, UsageSink, channel, now_ms, submit};

/// How often the stream gets a `ping` while the advisor works.
pub(crate) const PING_EVERY: Duration = Duration::from_secs(15);
/// How long one consultation may take.
const ADVISOR_TIMEOUT: Duration = Duration::from_secs(300);
/// The largest advisor response or upstream error body read, in bytes.
const MAX_SMALL_BODY: usize = 1024 * 1024;
/// Chunks buffered towards Claude Code.
const CHANNEL: usize = 64;
/// Provider requests per Claude Code request: the first and one per consultation.
const MAX_ITERATIONS: u32 = MAX_ADVISOR_CALLS + 1;

/// Everything one emulated request needs.
pub(crate) struct Emulation {
    pub(crate) client: reqwest::Client,
    pub(crate) config: Arc<Config>,
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) sink: UsageSink,
    /// Takes consultations when the configuration hands the advisor to Antigravity.
    pub(crate) offloader: Arc<dyn Offloader>,
    /// The request rewritten for the executor's provider.
    pub(crate) routed: Routed,
    pub(crate) spec: AdvisorSpec,
    /// Claude Code's headers: the subscription token, when the advisor runs there.
    pub(crate) original: HeaderMap,
    pub(crate) pending: Pending,
}

/// Why a turn ended early.
enum Stop {
    /// Claude Code went away: nothing more to send.
    ClientGone,
    /// Something upstream failed; Claude Code gets an `error` event.
    Upstream(String),
    /// The provider sent an `error` event, already passed on.
    Forwarded,
}

async fn read_bounded(mut res: reqwest::Response, max: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "upstream body failed".to_owned())?
    {
        if out.len() + chunk.len() > max {
            return Err("upstream body too large".to_owned());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn usage_json(t: &Tokens, iterations: &[Value]) -> Value {
    let mut u = json!({
        "input_tokens": t.input,
        "output_tokens": t.output,
        "cache_read_input_tokens": t.cache_read,
        "cache_creation_input_tokens": t.cache_write_5m + t.cache_write_1h,
        "cache_creation": {
            "ephemeral_5m_input_tokens": t.cache_write_5m,
            "ephemeral_1h_input_tokens": t.cache_write_1h,
        },
    });
    if iterations.len() > 1 {
        u["iterations"] = Value::Array(iterations.to_vec());
    }
    u
}

fn iteration(kind: &str, model: Option<&str>, t: &Tokens) -> Value {
    let mut v = usage_json(t, &[]);
    v["type"] = json!(kind);
    if let Some(m) = model {
        v["model"] = json!(m);
    }
    v
}

async fn send(tx: &mpsc::Sender<Bytes>, name: &str, data: &Value) -> Result<(), Stop> {
    let bytes = Event::new(name, data.to_string()).encode();
    tx.send(Bytes::from(bytes))
        .await
        .map_err(|_| Stop::ClientGone)
}

/// Waits for `work`, sending `tx` a `ping` every [`PING_EVERY`] meanwhile.
async fn pinging<F: Future>(work: F, tx: Option<&mpsc::Sender<Bytes>>) -> Result<F::Output, Stop> {
    tokio::pin!(work);
    let mut tick = tokio::time::interval(PING_EVERY);
    tick.tick().await;
    loop {
        tokio::select! {
            r = &mut work => return Ok(r),
            _ = tick.tick() => {
                if let Some(tx) = tx {
                    send(tx, "ping", &json!({"type": "ping"})).await?;
                }
            }
        }
    }
}

/// What the stream of one turn has produced so far.
#[derive(Default)]
struct Turn {
    tokens: Tokens,
    iterations: Vec<Value>,
    model: Option<String>,
    stop_reason: Option<String>,
}

impl Emulation {
    /// Answers the request: the provider's error as is, else the emulated turn.
    pub(crate) async fn run(self) -> Response<Body> {
        let first = match self.post(&self.routed.body).await {
            Ok(r) => r,
            Err(_) => {
                submit(
                    &self.sink,
                    self.pending
                        .record(self.pending.info.kind, None, Tokens::default(), 502, None),
                );
                return error_response(StatusCode::BAD_GATEWAY, "upstream request failed");
            }
        };
        let status = first.status();
        if status != StatusCode::OK {
            let content_type = first.headers().get(header::CONTENT_TYPE).cloned();
            let bytes = read_bounded(first, MAX_SMALL_BODY)
                .await
                .unwrap_or_default();
            submit(
                &self.sink,
                self.pending.record(
                    self.pending.info.kind,
                    None,
                    Tokens::default(),
                    status.as_u16(),
                    None,
                ),
            );
            let mut res = Response::new(Body::from(bytes));
            *res.status_mut() = status;
            if let Some(ct) = content_type {
                res.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            return res;
        }
        if self.pending.info.stream {
            let (tx, body) = channel(CHANNEL);
            tokio::spawn(async move { self.stream(first, tx).await });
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
        } else {
            match self.json(first).await {
                Ok(v) => {
                    let mut res = Response::new(Body::from(v.to_string()));
                    res.headers_mut().insert(
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_static("application/json"),
                    );
                    res
                }
                Err(message) => error_response(StatusCode::BAD_GATEWAY, &message),
            }
        }
    }

    async fn post(&self, body: &[u8]) -> Result<reqwest::Response, reqwest::Error> {
        self.client
            .post(self.routed.uri.to_string())
            .headers(self.routed.headers.clone())
            .body(body.to_vec())
            .send()
            .await
    }

    async fn stream(self, first: reqwest::Response, tx: mpsc::Sender<Bytes>) {
        let mut turn = Turn::default();
        let outcome = self.stream_turn(first, &tx, &mut turn).await;
        let status = match &outcome {
            Ok(()) => 200,
            Err(Stop::ClientGone) => 499,
            Err(Stop::Forwarded) => 502,
            Err(Stop::Upstream(message)) => {
                tracing::warn!(error = %message, "emulated turn failed");
                let _ = send(
                    &tx,
                    "error",
                    &json!({"type": "error", "error": {"type": "api_error", "message": format!("claumaleon: {message}")}}),
                )
                .await;
                502
            }
        };
        submit(
            &self.sink,
            self.pending.record(
                self.pending.info.kind,
                turn.model.as_deref(),
                turn.tokens,
                status,
                turn.stop_reason,
            ),
        );
    }

    async fn stream_turn(
        &self,
        first: reqwest::Response,
        tx: &mpsc::Sender<Bytes>,
        turn: &mut Turn,
    ) -> Result<(), Stop> {
        let mut res = first;
        let mut body = self.routed.body.clone();
        let mut offset = 0usize;
        let mut calls = 0u32;
        let mut iterations = 0u32;
        loop {
            iterations += 1;
            let mut builder = MessageBuilder::new();
            let mut decoder = Decoder::new();
            let mut advisor_index: Option<usize> = None;
            let mut blocks = 0usize;
            let mut held_delta: Option<Value> = None;
            let mut events = Vec::new();
            let mut done = false;
            while !done {
                let chunk = res
                    .chunk()
                    .await
                    .map_err(|_| Stop::Upstream("provider stream failed".into()))?;
                match &chunk {
                    Some(c) => decoder.push(c, &mut events),
                    None => {
                        done = true;
                        decoder.finish(&mut events)
                    }
                }
                .map_err(|e| Stop::Upstream(e.to_string()))?;
                for event in events.drain(..) {
                    let Ok(mut data) = serde_json::from_str::<Value>(&event.data) else {
                        continue;
                    };
                    builder
                        .apply(&data)
                        .map_err(|e| Stop::Upstream(e.to_string()))?;
                    let kind = data.get("type").and_then(Value::as_str).unwrap_or("");
                    let index = data
                        .get("index")
                        .and_then(Value::as_u64)
                        .and_then(|i| usize::try_from(i).ok());
                    match (kind, index) {
                        ("message_start", _) => {
                            if iterations == 1 {
                                turn.model = builder.model().map(str::to_owned);
                                send(tx, &event.event, &data).await?;
                            }
                        }
                        ("content_block_start", Some(i)) => {
                            blocks = blocks.max(i + 1);
                            let block = &data["content_block"];
                            if block["type"] == "tool_use" && block["name"] == ADVISOR_NAME {
                                advisor_index = Some(i);
                                let id = block["id"].as_str().unwrap_or("").to_owned();
                                data["content_block"] = server_tool_use_block(&id);
                            }
                            data["index"] = json!(offset + i);
                            send(tx, &event.event, &data).await?;
                        }
                        ("content_block_delta", Some(i)) if advisor_index == Some(i) => {}
                        ("content_block_delta" | "content_block_stop", Some(i)) => {
                            data["index"] = json!(offset + i);
                            send(tx, &event.event, &data).await?;
                        }
                        ("message_delta", _) => held_delta = Some(data),
                        ("message_stop", _) => {}
                        ("error", _) => {
                            send(tx, &event.event, &data).await?;
                            return Err(Stop::Forwarded);
                        }
                        _ => send(tx, &event.event, &data).await?,
                    }
                }
            }

            let used = Tokens::from_usage(&Value::Object(builder.usage.clone()));
            turn.tokens.add(&used);
            turn.iterations
                .push(iteration("message", builder.model(), &used));
            offset += blocks;
            let mut stop = builder.stop_reason.clone();

            if let Some(ai) = advisor_index {
                let calls_now = builder.tool_calls();
                let id = calls_now
                    .iter()
                    .find(|c| c.index == ai)
                    .map(|c| c.id.clone())
                    .unwrap_or_default();
                let others = calls_now.iter().any(|c| c.index != ai);
                calls += 1;
                let content = builder.content();
                let advice = if calls > self.spec.max_uses {
                    Advice::Error("max_uses_exceeded")
                } else {
                    self.consult(&body, &content, Some(tx), turn).await?
                };
                send(
                    tx,
                    "content_block_start",
                    &json!({"type": "content_block_start", "index": offset, "content_block": result_block(&id, &advice)}),
                )
                .await?;
                send(
                    tx,
                    "content_block_stop",
                    &json!({"type": "content_block_stop", "index": offset}),
                )
                .await?;
                offset += 1;
                let only_advisor = stop.as_deref() == Some("tool_use") && !others;
                if only_advisor && iterations < MAX_ITERATIONS {
                    body = continue_turn(&body, content, &id, &advice)
                        .map_err(|e| Stop::Upstream(e.to_string()))?;
                    res = self
                        .post(&body)
                        .await
                        .map_err(|_| Stop::Upstream("provider request failed".into()))?;
                    if res.status() != StatusCode::OK {
                        let status = res.status().as_u16();
                        let detail = read_bounded(res, MAX_SMALL_BODY).await.unwrap_or_default();
                        let detail = String::from_utf8_lossy(&detail);
                        return Err(Stop::Upstream(format!(
                            "provider answered {status} after the advisor: {}",
                            detail.chars().take(300).collect::<String>()
                        )));
                    }
                    continue;
                }
                if only_advisor {
                    stop = Some("end_turn".into());
                }
            }

            turn.stop_reason.clone_from(&stop);
            let mut delta = held_delta.unwrap_or_else(
                || json!({"type": "message_delta", "delta": {"stop_sequence": null}}),
            );
            delta["delta"]["stop_reason"] = stop.map_or(Value::Null, Value::String);
            delta["usage"] = usage_json(&turn.tokens, &turn.iterations);
            send(tx, "message_delta", &delta).await?;
            send(tx, "message_stop", &json!({"type": "message_stop"})).await?;
            return Ok(());
        }
    }

    async fn json(&self, first: reqwest::Response) -> Result<Value, String> {
        let mut res = first;
        let mut body = self.routed.body.clone();
        let mut turn = Turn::default();
        let mut content_out: Vec<Value> = Vec::new();
        let mut template: Option<Map<String, Value>> = None;
        let mut calls = 0u32;
        let mut iterations = 0u32;
        let result = loop {
            iterations += 1;
            let bytes = read_bounded(res, MAX_BODY_BYTES).await?;
            let msg: Map<String, Value> =
                serde_json::from_slice(&bytes).map_err(|_| "provider answer is not JSON")?;
            let used = Tokens::from_usage(msg.get("usage").unwrap_or(&Value::Null));
            turn.tokens.add(&used);
            let model = msg.get("model").and_then(Value::as_str);
            turn.iterations.push(iteration("message", model, &used));
            if template.is_none() {
                turn.model = model.map(str::to_owned);
                template = Some(msg.clone());
            }
            let blocks = msg
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut advisor_id = None;
            let mut others = false;
            for b in &blocks {
                if b["type"] == "tool_use" && b["name"] == ADVISOR_NAME {
                    let id = b["id"].as_str().unwrap_or("").to_owned();
                    content_out.push(server_tool_use_block(&id));
                    advisor_id = Some(id);
                } else {
                    others |= b["type"] == "tool_use";
                    content_out.push(b.clone());
                }
            }
            let mut stop = msg
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(id) = advisor_id {
                calls += 1;
                let advice = if calls > self.spec.max_uses {
                    Advice::Error("max_uses_exceeded")
                } else {
                    match self.consult(&body, &blocks, None, &mut turn).await {
                        Ok(a) => a,
                        Err(_) => Advice::Error("unavailable"),
                    }
                };
                content_out.push(result_block(&id, &advice));
                let only_advisor = stop.as_deref() == Some("tool_use") && !others;
                if only_advisor && iterations < MAX_ITERATIONS {
                    body = continue_turn(&body, blocks, &id, &advice).map_err(|e| e.to_string())?;
                    res = self
                        .post(&body)
                        .await
                        .map_err(|_| "provider request failed".to_owned())?;
                    if res.status() != StatusCode::OK {
                        break Err(format!(
                            "provider answered {} after the advisor",
                            res.status().as_u16()
                        ));
                    }
                    continue;
                }
                if only_advisor {
                    stop = Some("end_turn".into());
                }
            }
            turn.stop_reason = stop;
            let mut m = template.take().unwrap_or_default();
            m.insert(
                "content".into(),
                Value::Array(std::mem::take(&mut content_out)),
            );
            m.insert(
                "stop_reason".into(),
                turn.stop_reason.clone().map_or(Value::Null, Value::String),
            );
            m.insert("usage".into(), usage_json(&turn.tokens, &turn.iterations));
            break Ok(Value::Object(m));
        };
        let status = if result.is_ok() { 200 } else { 502 };
        submit(
            &self.sink,
            self.pending.record(
                self.pending.info.kind,
                turn.model.as_deref(),
                turn.tokens,
                status,
                turn.stop_reason.clone(),
            ),
        );
        result
    }

    /// Asks the advisor model about the turn so far. Pings `tx` while waiting; accounts the
    /// consultation. Failures are advice errors, as with Anthropic's advisor.
    async fn consult(
        &self,
        body: &[u8],
        in_progress: &[Value],
        tx: Option<&mpsc::Sender<Bytes>>,
        turn: &mut Turn,
    ) -> Result<Advice, Stop> {
        if self.config.antigravity.advisor
            && let Some(advice) = self
                .consult_antigravity(body, in_progress, tx, turn)
                .await?
        {
            return Ok(advice);
        }
        let at_ms = now_ms();
        let started = Instant::now();
        let target = resolve(&self.config, Some(&self.spec.model)).clone();
        let request = self.advisor_request(&target, body, in_progress).await;
        let work = async {
            let request = request?;
            let res = request.send().await.map_err(|_| "unavailable")?;
            let status = res.status().as_u16();
            let bytes = read_bounded(res, MAX_SMALL_BODY)
                .await
                .map_err(|_| "unavailable")?;
            Ok::<_, &'static str>((status, bytes))
        };
        let outcome = pinging(tokio::time::timeout(ADVISOR_TIMEOUT, work), tx).await?;

        let (advice, status, tokens, model) = match outcome {
            Err(_) => (
                Advice::Error("execution_time_exceeded"),
                504,
                Tokens::default(),
                None,
            ),
            Ok(Err(code)) => (Advice::Error(code), 502, Tokens::default(), None),
            Ok(Ok((status, bytes))) if status == 200 => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let tokens = Tokens::from_usage(v.get("usage").unwrap_or(&Value::Null));
                let model = v.get("model").and_then(Value::as_str).map(str::to_owned);
                let advice = advice_of(&bytes).map_or(Advice::Error("unavailable"), Advice::Text);
                (advice, status, tokens, model)
            }
            Ok(Ok((status, _))) => (
                Advice::Error(error_code(status)),
                status,
                Tokens::default(),
                None,
            ),
        };
        tracing::info!(
            advisor = %self.spec.model,
            target = %target,
            ok = matches!(advice, Advice::Text(_)),
            "advisor consulted"
        );
        turn.iterations.push(iteration(
            "advisor_message",
            Some(model.as_deref().unwrap_or(&self.spec.model)),
            &tokens,
        ));
        let renamed = target
            .provider()
            .and_then(|id| self.config.providers.get(id))
            .is_some_and(|p| p.models.contains_key(&self.spec.model));
        let mut info = self.pending.info.clone();
        info.model = Some(self.spec.model.clone());
        let pending = Pending {
            at_ms,
            started,
            target: target.to_string(),
            info,
            renamed,
        };
        let stop = (status == 200).then(|| "end_turn".to_owned());
        submit(
            &self.sink,
            pending.record(TaskKind::Advisor, model.as_deref(), tokens, status, stop),
        );
        Ok(advice)
    }

    /// Asks Antigravity instead of the advisor model; `None` when it did not answer (refused,
    /// not approved in time, failed), so the advisor model is asked after all.
    async fn consult_antigravity(
        &self,
        body: &[u8],
        in_progress: &[Value],
        tx: Option<&mpsc::Sender<Bytes>>,
        turn: &mut Turn,
    ) -> Result<Option<Advice>, Stop> {
        let files = self.config.antigravity.project_files && self.pending.info.project.is_some();
        let Ok(prompt) = advisor_prompt(body, in_progress, files) else {
            return Ok(None);
        };
        let at_ms = now_ms();
        let started = Instant::now();
        let job = OffloadJob {
            kind: TaskKind::Advisor,
            agent: None,
            format: None,
            session: self.pending.info.session.clone(),
            project: self.pending.info.project.clone(),
            workspace: self.pending.info.workspace.clone(),
            model: Some(self.spec.model.clone()),
            prompt,
            tools: Vec::new(),
        };
        let Some(answer) = pinging(self.offloader.offload(job), tx).await? else {
            return Ok(None);
        };
        tracing::info!(model = %answer.model, "advisor consultation handed to antigravity");
        turn.iterations.push(iteration(
            "advisor_message",
            Some(&answer.model),
            &answer.tokens,
        ));
        let mut info = self.pending.info.clone();
        info.model = Some(answer.model.clone());
        let pending = Pending {
            at_ms,
            started,
            target: OFFLOAD_TARGET.to_owned(),
            info,
            renamed: false,
        };
        submit(
            &self.sink,
            pending.record(
                TaskKind::Advisor,
                Some(&answer.model),
                answer.tokens,
                200,
                Some("end_turn".to_owned()),
            ),
        );
        Ok(Some(Advice::Text(answer.text)))
    }

    async fn advisor_request(
        &self,
        target: &Target,
        body: &[u8],
        in_progress: &[Value],
    ) -> Result<reqwest::RequestBuilder, &'static str> {
        match target {
            Target::Subscription => {
                let body =
                    advisor_body(body, in_progress, &self.spec, true).map_err(|_| "unavailable")?;
                let mut h = HeaderMap::new();
                for name in [
                    header::AUTHORIZATION.as_str(),
                    "anthropic-version",
                    header::USER_AGENT.as_str(),
                    "x-app",
                ] {
                    if let Some(v) = self.original.get(name) {
                        h.insert(
                            header::HeaderName::from_bytes(name.as_bytes())
                                .map_err(|_| "unavailable")?,
                            v.clone(),
                        );
                    }
                }
                let betas: Vec<&str> = self
                    .original
                    .get_all("anthropic-beta")
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|v| v.split(','))
                    .map(str::trim)
                    .filter(|t| t.starts_with("oauth-") || t.starts_with("claude-code-"))
                    .collect();
                if let Ok(v) = header::HeaderValue::from_str(&betas.join(","))
                    && !betas.is_empty()
                {
                    h.insert("anthropic-beta", v);
                }
                h.insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("application/json"),
                );
                h.insert(
                    header::ACCEPT_ENCODING,
                    header::HeaderValue::from_static("identity"),
                );
                Ok(self
                    .client
                    .post(format!("https://{ANTHROPIC_HOST}/v1/messages"))
                    .headers(h)
                    .body(body))
            }
            Target::Provider(id) => {
                let provider = self.config.providers.get(id).ok_or("model_not_found")?;
                let key = self
                    .secrets
                    .get(&provider_key_name(id))
                    .await
                    .map_err(|_| "unavailable")?
                    .ok_or("unavailable")?;
                let key = key.expose_str().ok_or("unavailable")?;
                let body = advisor_body(body, in_progress, &self.spec, false)
                    .map_err(|_| "unavailable")?;
                let routed = route(provider, key, "/v1/messages", &self.original, &body)
                    .map_err(|_| "unavailable")?;
                Ok(self
                    .client
                    .post(routed.uri.to_string())
                    .headers(routed.headers)
                    .body(routed.body))
            }
        }
    }
}
