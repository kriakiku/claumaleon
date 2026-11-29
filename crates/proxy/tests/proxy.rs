//! End to end through the proxy on loopback: a client that trusts the generated CA sends
//! `CONNECT api.anthropic.com:443` and a subscription request; the proxy decrypts it and routes
//! it to a fake provider on 127.0.0.1. Nothing leaves the machine: the routed requests go to the
//! fake, refused ones are answered by the proxy itself.

use std::sync::{Arc, Mutex};

use claumaleon_proxy::{
    CaMaterial, NoOffload, OffloadAnswer, OffloadJob, Offloader, Routing, provider_key_name, serve,
};
use claumaleon_route::message::MessageBuilder;
use claumaleon_route::sse::Decoder;
use claumaleon_route::{Config, ProviderId};
use claumaleon_secrets::{Secret, SecretStore};
use claumaleon_secrets_memory::MemoryStore;
use claumaleon_usage::{Record, TaskKind, Tokens};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// How the fake provider answers a request body: content type and body.
type Responder = fn(&[u8]) -> (&'static str, String);

fn plain(_: &[u8]) -> (&'static str, String) {
    ("text/event-stream", SSE.to_owned())
}

const SSE: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// What the fake provider saw: the request head (lowercased) and the body.
type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn fake_provider(respond: Responder) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = sock.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |v| v.trim().parse().unwrap());
                while buf.len() < head_end + len {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = buf[head_end..head_end + len].to_vec();
                let (content_type, answer) = respond(&body);
                log.lock().unwrap().push((head, body));
                let res = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                sock.write_all(res.as_bytes()).await.unwrap();
            });
        }
    });
    (port, seen)
}

struct Setup {
    client: reqwest::Client,
    seen: Seen,
    secrets: Arc<MemoryStore>,
    usage: mpsc::Receiver<Record>,
    _stop: tokio::sync::oneshot::Sender<()>,
}

async fn setup(default: &str) -> Setup {
    setup_with(
        default,
        "drop_tools = [\"advisor_\"]\ndrop_betas = [\"advisor-tool-\"]\n",
        plain,
    )
    .await
}

async fn setup_with(default: &str, provider_extra: &str, respond: Responder) -> Setup {
    setup_full(default, "", provider_extra, respond, Arc::new(NoOffload)).await
}

async fn setup_full(
    default: &str,
    top: &str,
    provider_extra: &str,
    respond: Responder,
    offloader: Arc<dyn Offloader>,
) -> Setup {
    let (port, seen) = fake_provider(respond).await;
    let config = Config::parse(&format!(
        "default = \"{default}\"\n{top}\n\
         [providers.relay]\nurl = \"http://127.0.0.1:{port}/base\"\nauth = \"bearer\"\n\
         {provider_extra}"
    ))
    .unwrap();
    let (usage_tx, usage) = mpsc::channel(64);
    let secrets = Arc::new(MemoryStore::new());
    let ca = CaMaterial::generate(2026).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let routing = Arc::new(Routing::new(config));
    let store: Arc<dyn SecretStore> = secrets.clone();
    let ca2 = ca.clone();
    tokio::spawn(async move {
        serve(listener, &ca2, routing, store, usage_tx, offloader, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("http://{addr}")).unwrap())
        .add_root_certificate(reqwest::Certificate::from_pem(ca.cert_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    Setup {
        client,
        seen,
        secrets,
        usage,
        _stop: stop,
    }
}

fn subscription_request(client: &reqwest::Client) -> reqwest::RequestBuilder {
    let body = serde_json::json!({
        "model": "claude-opus-5-5",
        "metadata": {"user_id": "account-1"},
        "data_flow": {"session": "s"},
        "tools": [{"type": "advisor_20260301", "name": "advisor"}, {"name": "Bash"}],
        "messages": [{"role": "user", "content": "hi"}],
    });
    client
        .post("https://api.anthropic.com/v1/messages?beta=true")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header(
            "anthropic-beta",
            "claude-code-20250219,oauth-2025-04-20,advisor-tool-2026-03-01,effort-2025-11-24",
        )
        .header("content-type", "application/json")
        .body(body.to_string())
}

async fn put_key(s: &Setup) {
    s.secrets
        .put(
            &provider_key_name(&ProviderId::parse("relay").unwrap()),
            &Secret::new(b"pk-test".to_vec()).unwrap(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn routes_subscription_inference_to_the_provider() {
    let mut s = setup("relay").await;
    put_key(&s).await;
    let res = subscription_request(&s.client).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), SSE);
    let record = s.usage.recv().await.unwrap();
    assert_eq!(record.target, "relay");
    assert_eq!(record.model, "claude-opus-5-5");
    assert_eq!(record.kind, TaskKind::Main);
    assert_eq!(record.status, 200);

    let seen = s.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (head, body) = &seen[0];
    assert!(
        head.starts_with("post /base/v1/messages?beta=true http/1.1"),
        "{head}"
    );
    assert!(head.contains("authorization: bearer pk-test"));
    assert!(
        !head.contains("sk-ant-oat"),
        "the subscription token never reaches a provider"
    );
    assert!(head.contains("anthropic-beta: effort-2025-11-24\r\n"));
    let body: serde_json::Value = serde_json::from_slice(body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "model": "claude-opus-5-5",
            "tools": [{"name": "Bash"}],
            "messages": [{"role": "user", "content": "hi"}],
        })
    );
}

#[tokio::test]
async fn missing_key_fails_closed() {
    let s = setup("relay").await;
    let res = subscription_request(&s.client).send().await.unwrap();
    assert_eq!(res.status(), 502);
    let body: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(body["type"], "error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no key for provider relay")
    );
    assert!(s.seen.lock().unwrap().is_empty(), "nothing was forwarded");
}

fn threaded_request(client: &reqwest::Client) -> reqwest::RequestBuilder {
    let body = serde_json::json!({
        "model": "claude-opus-5-5",
        "metadata": {"user_id": "account-1"},
        "thread": {"type": "continue", "previous_message_id": "msg_1"},
        "messages": [{"role": "user", "content": "go on"}],
    });
    client
        .post("https://api.anthropic.com/v1/messages?beta=true")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header(
            "anthropic-beta",
            "claude-code-20250219,oauth-2025-04-20,message-threads-2026-08-12",
        )
        .header("content-type", "application/json")
        .body(body.to_string())
}

#[tokio::test]
async fn threads_are_refused_when_a_provider_answers() {
    let s = setup("relay").await;
    put_key(&s).await;
    let res = threaded_request(&s.client).send().await.unwrap();
    assert_eq!(res.status(), 400);
    let body: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("anthropic-beta"), "{message}");
    assert!(message.contains("message-threads-2026-08-12"), "{message}");
    assert!(s.seen.lock().unwrap().is_empty(), "nothing was forwarded");
}

#[tokio::test]
async fn unreadable_bodies_fail_closed() {
    let s = setup("relay").await;
    put_key(&s).await;
    let res = s
        .client
        .post("https://api.anthropic.com/v1/messages")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("content-encoding", "gzip")
        .body("{\"model\":\"m\"}")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    let res = s
        .client
        .post("https://api.anthropic.com/v1/messages")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .body("not json")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    assert!(s.seen.lock().unwrap().is_empty(), "nothing was forwarded");
}

const FIRST_TURN: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-5\",\"content\":[],\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Asking.\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_7\",\"name\":\"advisor\",\"input\":{}}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":12}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

const SECOND_TURN: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-5\",\"content\":[],\"usage\":{\"input_tokens\":80,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done.\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

/// A provider whose model consults the advisor once, then finishes.
fn advising(body: &[u8]) -> (&'static str, String) {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap();
    if v.get("stream").is_none() {
        let advice = serde_json::json!({
            "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "Use channels."}],
            "usage": {"input_tokens": 100, "output_tokens": 20},
        });
        return ("application/json", advice.to_string());
    }
    let last = v["messages"].as_array().unwrap().last().unwrap();
    if last["content"][0]["type"] == "tool_result" {
        ("text/event-stream", SECOND_TURN.to_owned())
    } else {
        ("text/event-stream", FIRST_TURN.to_owned())
    }
}

#[tokio::test]
async fn emulates_the_advisor() {
    let mut s = setup_with("relay", "advisor = \"emulate\"\n", advising).await;
    put_key(&s).await;
    let body = serde_json::json!({
        "model": "claude-sonnet-5",
        "stream": true,
        "system": "You are Claude Code.\nWorking directory: /work/app",
        "tools": [{"type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-5"}, {"name": "Bash"}],
        "messages": [{"role": "user", "content": "build it"}],
    });
    let res = s
        .client
        .post("https://api.anthropic.com/v1/messages")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("anthropic-beta", "oauth-2025-04-20,advisor-tool-2026-03-01")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let wire = res.bytes().await.unwrap();

    let mut events = Vec::new();
    let mut d = Decoder::new();
    d.push(&wire, &mut events).unwrap();
    d.finish(&mut events).unwrap();
    let mut m = MessageBuilder::new();
    for e in &events {
        m.apply(&serde_json::from_str(&e.data).unwrap()).unwrap();
    }
    let starts = events.iter().filter(|e| e.event == "message_start").count();
    assert_eq!(starts, 1, "one message for Claude Code");
    assert_eq!(
        m.content(),
        vec![
            serde_json::json!({"type": "text", "text": "Asking."}),
            serde_json::json!({"type": "server_tool_use", "id": "toolu_7", "name": "advisor", "input": {}}),
            serde_json::json!({"type": "advisor_tool_result", "tool_use_id": "toolu_7",
                               "content": {"type": "advisor_result", "text": "Use channels."}}),
            serde_json::json!({"type": "text", "text": "Done."}),
        ]
    );
    assert_eq!(m.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(m.usage["input_tokens"], 130);
    assert_eq!(m.usage["iterations"].as_array().unwrap().len(), 3);

    let seen = s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "turn, advisor, continuation");
    let first: serde_json::Value = serde_json::from_slice(&seen[0].1).unwrap();
    assert_eq!(first["tools"][1]["name"], "advisor");
    assert!(first["tools"][1].get("type").is_none());
    assert!(!seen[0].0.contains("advisor-tool-"));
    let advisor: serde_json::Value = serde_json::from_slice(&seen[1].1).unwrap();
    assert_eq!(advisor["model"], "claude-opus-5-5");
    let transcript = advisor["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(transcript.contains("build it") && transcript.contains("Asking."));
    let cont: serde_json::Value = serde_json::from_slice(&seen[2].1).unwrap();
    let last = cont["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["content"][0]["content"], "Use channels.");

    let advice = s.usage.recv().await.unwrap();
    assert_eq!(advice.kind, TaskKind::Advisor);
    assert_eq!(advice.tokens.output, 20);
    let main = s.usage.recv().await.unwrap();
    assert_eq!(main.kind, TaskKind::Main);
    assert_eq!(main.tokens.input, 130);
    assert_eq!(main.tokens.output, 17);
    assert_eq!(main.project.as_deref(), Some("/work/app"));
}

/// An offloader that answers (or declines) at once and keeps the jobs it got.
struct FakeOffloader {
    answer: Option<&'static str>,
    jobs: Mutex<Vec<OffloadJob>>,
}

#[async_trait::async_trait]
impl Offloader for FakeOffloader {
    async fn offload(&self, job: OffloadJob) -> Option<OffloadAnswer> {
        self.jobs.lock().unwrap().push(job);
        self.answer.map(|text| OffloadAnswer {
            text: text.to_owned(),
            model: "gemini-4-neon".to_owned(),
            tokens: Tokens {
                input: 900,
                output: 60,
                ..Tokens::default()
            },
            calls: Vec::new(),
        })
    }
}

fn fake(answer: Option<&'static str>) -> Arc<FakeOffloader> {
    Arc::new(FakeOffloader {
        answer,
        jobs: Mutex::default(),
    })
}

fn compact_request(client: &reqwest::Client, stream: bool) -> reqwest::RequestBuilder {
    let body = serde_json::json!({
        "model": "claude-sonnet-5",
        "stream": stream,
        "system": "You are a helpful AI assistant tasked with summarizing conversations.",
        "tools": [{"name": "Bash"}],
        "messages": [
            {"role": "user", "content": "build the parser"},
            {"role": "assistant", "content": "Built it."},
            {"role": "user", "content": "Your task is to create a detailed summary of the conversation so far."},
        ],
    });
    client
        .post("https://api.anthropic.com/v1/messages?beta=true")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("content-type", "application/json")
        .body(body.to_string())
}

#[tokio::test]
async fn hands_compaction_to_antigravity() {
    let off = fake(Some("<summary>Parser built.</summary>"));
    let mut s = setup_full(
        "relay",
        "[antigravity]\ncompact = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;

    let res = compact_request(&s.client, true).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let wire = res.bytes().await.unwrap();
    let mut events = Vec::new();
    let mut d = Decoder::new();
    d.push(&wire, &mut events).unwrap();
    d.finish(&mut events).unwrap();
    let mut m = MessageBuilder::new();
    for e in &events {
        m.apply(&serde_json::from_str(&e.data).unwrap()).unwrap();
    }
    assert_eq!(
        m.content(),
        vec![serde_json::json!({"type": "text", "text": "<summary>Parser built.</summary>"})]
    );
    assert_eq!(m.model(), Some("claude-sonnet-5"));

    let res = compact_request(&s.client, false).send().await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
    assert_eq!(v["content"][0]["text"], "<summary>Parser built.</summary>");
    assert_eq!(v["stop_reason"], "end_turn");

    assert!(
        s.seen.lock().unwrap().is_empty(),
        "the provider got nothing"
    );
    let jobs = off.jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].kind, TaskKind::Compact);
    assert_eq!(jobs[0].model.as_deref(), Some("claude-sonnet-5"));
    assert!(jobs[0].prompt.contains("build the parser"));
    let record = s.usage.recv().await.unwrap();
    assert_eq!(record.target, "antigravity");
    assert_eq!(record.model, "gemini-4-neon");
    assert_eq!(record.kind, TaskKind::Compact);
    assert_eq!(record.tokens.output, 60);
}

#[tokio::test]
async fn a_declined_compaction_goes_the_usual_way() {
    let off = fake(None);
    let mut s = setup_full(
        "relay",
        "[antigravity]\ncompact = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let res = compact_request(&s.client, true).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), SSE);
    assert_eq!(off.jobs.lock().unwrap().len(), 1);
    assert_eq!(s.seen.lock().unwrap().len(), 1);
    let record = s.usage.recv().await.unwrap();
    assert_eq!(record.target, "relay");
    assert_eq!(record.kind, TaskKind::Compact);
}

fn explore_request(client: &reqwest::Client, agent: &str) -> reqwest::RequestBuilder {
    let body = serde_json::json!({
        "model": "claude-opus-5-5",
        "stream": true,
        "system": [{"type": "text", "text": "You are a file search specialist for Claude Code."}],
        "tools": [{"name": "Read"}, {"name": "Grep"}],
        "messages": [
            {"role": "system", "content": "# Environment\n - Primary working directory: /tmp/proj"},
            {"role": "user", "content": "Find where the parser is built."},
        ],
    });
    client
        .post("https://api.anthropic.com/v1/messages?beta=true")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("x-claude-code-agent-type", agent)
        .header("content-type", "application/json")
        .body(body.to_string())
}

#[tokio::test]
async fn hands_read_only_subagents_to_antigravity() {
    let off = fake(Some("The parser is built in src/parse.rs:12."));
    let mut s = setup_full(
        "relay",
        "[antigravity]\nexplore = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;

    let res = explore_request(&s.client, "Explore").send().await.unwrap();
    assert_eq!(res.status(), 200);
    let wire = res.bytes().await.unwrap();
    let mut events = Vec::new();
    let mut d = Decoder::new();
    d.push(&wire, &mut events).unwrap();
    d.finish(&mut events).unwrap();
    let mut m = MessageBuilder::new();
    for e in &events {
        m.apply(&serde_json::from_str(&e.data).unwrap()).unwrap();
    }
    assert_eq!(
        m.content(),
        vec![
            serde_json::json!({"type": "text", "text": "The parser is built in src/parse.rs:12."})
        ]
    );
    assert!(
        s.seen.lock().unwrap().is_empty(),
        "the provider got nothing"
    );
    let jobs = off.jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].kind, TaskKind::Subagent);
    assert_eq!(jobs[0].project.as_deref(), Some("/tmp/proj"));
    assert!(jobs[0].prompt.contains("Find where the parser is built."));
    let record = s.usage.recv().await.unwrap();
    assert_eq!(
        (record.target.as_str(), record.kind),
        ("antigravity", TaskKind::Subagent)
    );

    // Other subagents go the usual way.
    let res = explore_request(&s.client, "general-purpose")
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), SSE);
    assert_eq!(off.jobs.lock().unwrap().len(), 1);
    assert_eq!(s.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn plan_subagents_follow_their_own_switch() {
    let off = fake(Some("1. Split the parser."));
    let s = setup_full(
        "relay",
        "[antigravity]\nexplore = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let res = explore_request(&s.client, "Plan").send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), SSE, "plan is off");
    assert!(off.jobs.lock().unwrap().is_empty());

    let off = fake(Some("1. Split the parser."));
    let s = setup_full(
        "relay",
        "[antigravity]\nplan = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let res = explore_request(&s.client, "Plan").send().await.unwrap();
    assert!(res.text().await.unwrap().contains("Split the parser"));
    let jobs = off.jobs.lock().unwrap().clone();
    assert_eq!(
        (jobs[0].kind, jobs[0].agent.as_deref()),
        (TaskKind::Subagent, Some("Plan"))
    );
    let res = explore_request(&s.client, "Explore").send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), SSE, "explore is off");
}

fn title_request(client: &reqwest::Client) -> reqwest::RequestBuilder {
    let body = serde_json::json!({
        "model": "claude-haiku-5",
        "max_tokens": 512,
        "system": [{"type": "text", "text": "You are naming a coding session so the user can pick it out of a long list of sessions. Return JSON with a single \"title\" field."}],
        "messages": [{"role": "user", "content": "<session>\nfix the flaky parser test\n</session>"}],
        "output_config": {"format": {"type": "json_schema", "schema": {"type": "object",
            "properties": {"title": {"type": "string"}}, "required": ["title"], "additionalProperties": false}}},
    });
    client
        .post("https://api.anthropic.com/v1/messages?beta=true")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("content-type", "application/json")
        .body(body.to_string())
}

#[tokio::test]
async fn hands_known_background_requests_to_antigravity() {
    let off = fake(Some(r#"{"title":"Flaky parser test"}"#));
    let mut s = setup_full(
        "relay",
        "[antigravity]\nutility = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let res = title_request(&s.client).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
    assert_eq!(
        body["content"],
        serde_json::json!([{"type": "text", "text": "{\"title\":\"Flaky parser test\"}"}])
    );
    assert!(
        s.seen.lock().unwrap().is_empty(),
        "the provider got nothing"
    );
    let jobs = off.jobs.lock().unwrap().clone();
    assert_eq!(
        (jobs[0].kind, jobs[0].agent.as_deref()),
        (TaskKind::Utility, Some("title"))
    );
    assert!(jobs[0].format.is_some());
    assert!(jobs[0].prompt.contains("fix the flaky parser test"));
    let record = s.usage.recv().await.unwrap();
    assert_eq!(
        (record.target.as_str(), record.kind),
        ("antigravity", TaskKind::Utility)
    );

    // An unknown background request (a classifier) goes the usual way.
    let other = serde_json::json!({
        "model": "claude-haiku-5",
        "system": "Your task is to process Bash commands that an AI coding agent wants to run.",
        "messages": [{"role": "user", "content": "Command: git status"}],
    });
    let res = s
        .client
        .post("https://api.anthropic.com/v1/messages")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .header("content-type", "application/json")
        .body(other.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(off.jobs.lock().unwrap().len(), 1);
    assert_eq!(s.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn background_requests_go_the_usual_way_when_antigravity_fails_or_is_off() {
    for (settings, answer) in [
        ("[antigravity]\nutility = true", None),
        ("[antigravity]\ncompact = true", Some("never")),
    ] {
        let off = fake(answer);
        let s = setup_full("relay", settings, "", plain, off.clone()).await;
        put_key(&s).await;
        let res = title_request(&s.client).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(s.seen.lock().unwrap().len(), 1, "{settings}");
    }
}

#[tokio::test]
async fn read_only_subagents_stay_when_explore_is_off() {
    let off = fake(Some("never"));
    let s = setup_full(
        "relay",
        "[antigravity]\ncompact = true",
        "",
        plain,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let res = explore_request(&s.client, "Explore").send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), SSE);
    assert!(off.jobs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn compaction_stays_when_not_handed_over() {
    let off = fake(Some("never"));
    let s = setup_full("relay", "", "", plain, off.clone()).await;
    put_key(&s).await;
    let res = compact_request(&s.client, true).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), SSE);
    assert!(off.jobs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn antigravity_answers_the_emulated_advisor() {
    let off = fake(Some("Split the parser first."));
    let mut s = setup_full(
        "relay",
        "[antigravity]\nadvisor = true",
        "advisor = \"emulate\"\n",
        advising,
        off.clone(),
    )
    .await;
    put_key(&s).await;
    let body = serde_json::json!({
        "model": "claude-sonnet-5",
        "stream": true,
        "tools": [{"type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-5"}, {"name": "Bash"}],
        "messages": [{"role": "user", "content": "build it"}],
    });
    let res = s
        .client
        .post("https://api.anthropic.com/v1/messages")
        .header("authorization", "Bearer sk-ant-oat01-test")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let wire = res.bytes().await.unwrap();
    let mut events = Vec::new();
    let mut d = Decoder::new();
    d.push(&wire, &mut events).unwrap();
    d.finish(&mut events).unwrap();
    let mut m = MessageBuilder::new();
    for e in &events {
        m.apply(&serde_json::from_str(&e.data).unwrap()).unwrap();
    }
    assert_eq!(
        m.content()[2],
        serde_json::json!({"type": "advisor_tool_result", "tool_use_id": "toolu_7",
                           "content": {"type": "advisor_result", "text": "Split the parser first."}})
    );
    let seen = s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "turn and continuation, no advisor request");
    let jobs = off.jobs.lock().unwrap().clone();
    assert_eq!(jobs[0].kind, TaskKind::Advisor);
    assert_eq!(jobs[0].model.as_deref(), Some("claude-opus-5-5"));
    assert!(jobs[0].prompt.contains("Asking."));
    let advice = s.usage.recv().await.unwrap();
    assert_eq!(
        (advice.target.as_str(), advice.kind),
        ("antigravity", TaskKind::Advisor)
    );
    let main = s.usage.recv().await.unwrap();
    assert_eq!(main.target, "relay");
}
