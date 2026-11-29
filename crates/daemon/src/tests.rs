use std::os::unix::fs::MetadataExt;

use claumaleon_control::{ApiKey, ErrorCode, decode_response, encode_request};
use claumaleon_route::{AdvisorMode, AuthScheme, ModelPattern, Provider, Route};
use claumaleon_secrets_memory::MemoryStore;
use claumaleon_usage::{Limit, TaskKind, Tokens};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

/// An agent that is never installed.
struct NoAgent;

#[async_trait::async_trait]
impl Agent for NoAgent {
    async fn run(
        &self,
        _prompt: &str,
        _task: &claumaleon_route::TaskModel,
        _project: Option<&std::path::Path>,
        _read_dirs: &[std::path::PathBuf],
        _settings: &claumaleon_route::Antigravity,
        _progress: Progress,
    ) -> Result<AgentAnswer, String> {
        Err("agy not found".into())
    }
    async fn probe(&self, _: &claumaleon_route::Antigravity) -> claumaleon_control::AgentState {
        claumaleon_control::AgentState {
            error: Some("agy not found".into()),
            ..Default::default()
        }
    }
    async fn sign_in(&self) -> Result<(), String> {
        Err("agy not found".into())
    }
    async fn sign_out(&self) -> Result<(), String> {
        Err("agy not found".into())
    }
}

struct Fixture {
    daemon: Arc<Daemon>,
    secrets: Arc<MemoryStore>,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn config_path(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }
}

struct NoLimits;

#[async_trait::async_trait]
impl LimitReader for NoLimits {
    async fn claude(&self, _: Secret) -> Result<Vec<Limit>, String> {
        Err("no network in tests".into())
    }
    async fn antigravity(&self) -> Result<Vec<Limit>, String> {
        Err("no agy in tests".into())
    }
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemoryStore::new());
    let store: Arc<dyn SecretStore> = secrets.clone();
    let routing = Arc::new(Routing::new(Config::default()));
    let quotas = Quotas::new(routing.clone(), Arc::new(NoLimits));
    let offloads = Offloads::memory(routing.clone(), Arc::new(NoAgent), Arc::new(quotas.clone()));
    let daemon = Arc::new(Daemon::new(
        routing,
        store,
        dir.path().join("config.toml"),
        ClaudeTarget {
            settings: dir.path().join("claude/settings.json"),
            proxy_url: "http://127.0.0.1:8789".into(),
            ca_cert: "/tmp/ca.pem".into(),
        },
        UsageLog::memory(),
        offloads,
        quotas,
    ));
    Fixture {
        daemon,
        secrets,
        dir,
    }
}

fn id(s: &str) -> ProviderId {
    ProviderId::parse(s).unwrap()
}

fn relay() -> Provider {
    Provider {
        url: "https://relay.example.com".into(),
        auth: AuthScheme::Bearer,
        models: Default::default(),
        drop_tools: vec![],
        drop_betas: vec![],
        advisor: AdvisorMode::Pass,
        price_percent: 100,
    }
}

fn ok(r: Response) -> Status {
    match r {
        Response::Ok(s) => s,
        Response::Usage(_) => panic!("a usage report"),
        Response::Err(f) => panic!("refused: {f:?}"),
        _ => panic!("another answer"),
    }
}

fn code(r: Response) -> ErrorCode {
    match r {
        Response::Err(f) => f.code,
        _ => panic!("accepted"),
    }
}

fn key(s: &str) -> ApiKey {
    ApiKey::new(s.into()).unwrap()
}

#[tokio::test]
async fn provider_lifecycle() {
    let f = fixture();
    let d = &f.daemon;
    let s = ok(d
        .handle(Request::PutProvider {
            id: id("relay"),
            provider: relay(),
        })
        .await);
    assert_eq!(s.providers.len(), 1);
    assert!(!s.providers[0].has_key);

    assert_eq!(
        code(
            d.handle(Request::Switch {
                target: Target::Provider(id("relay"))
            })
            .await
        ),
        ErrorCode::NoKey
    );
    ok(d.handle(Request::SetKey {
        id: id("relay"),
        key: key("pk-1"),
    })
    .await);
    let s = ok(d
        .handle(Request::Switch {
            target: Target::Provider(id("relay")),
        })
        .await);
    assert_eq!(s.active, Target::Provider(id("relay")));
    assert!(s.providers[0].has_key);
    assert_eq!(
        load_config(&f.config_path()).unwrap().default,
        Target::Provider(id("relay"))
    );

    assert_eq!(
        code(d.handle(Request::RemoveProvider { id: id("relay") }).await),
        ErrorCode::InUse
    );
    assert_eq!(
        code(d.handle(Request::DeleteKey { id: id("relay") }).await),
        ErrorCode::InUse
    );
    ok(d.handle(Request::Switch {
        target: Target::Subscription,
    })
    .await);
    let s = ok(d.handle(Request::RemoveProvider { id: id("relay") }).await);
    assert!(s.providers.is_empty());
    let name = provider_key_name(&id("relay"));
    assert!(
        f.secrets.get(&name).await.unwrap().is_none(),
        "the key goes with the provider"
    );
}

#[tokio::test]
async fn refusals_change_nothing() {
    let f = fixture();
    let d = &f.daemon;
    assert_eq!(
        code(
            d.handle(Request::SetKey {
                id: id("ghost"),
                key: key("pk")
            })
            .await
        ),
        ErrorCode::UnknownProvider
    );
    assert!(
        f.secrets
            .get(&provider_key_name(&id("ghost")))
            .await
            .unwrap()
            .is_none()
    );

    let routes = vec![Route {
        model: ModelPattern::parse("claude-*").unwrap(),
        target: Target::Provider(id("ghost")),
    }];
    assert_eq!(
        code(d.handle(Request::SetRoutes { routes }).await),
        ErrorCode::UnknownProvider
    );

    let mut bad = relay();
    bad.url = "http://relay.example.com".into();
    assert_eq!(
        code(
            d.handle(Request::PutProvider {
                id: id("relay"),
                provider: bad
            })
            .await
        ),
        ErrorCode::InvalidConfig
    );
    assert_eq!(*d.routing.current(), Config::default());
    assert!(!f.config_path().exists(), "nothing was written");
}

#[tokio::test]
async fn routes_persist_and_round_trip() {
    let f = fixture();
    let d = &f.daemon;
    ok(d.handle(Request::PutProvider {
        id: id("relay"),
        provider: relay(),
    })
    .await);
    let routes = vec![Route {
        model: ModelPattern::parse("claude-haiku-*").unwrap(),
        target: Target::Provider(id("relay")),
    }];
    let s = ok(d
        .handle(Request::SetRoutes {
            routes: routes.clone(),
        })
        .await);
    assert_eq!(s.routes, routes);
    let on_disk = load_config(&f.config_path()).unwrap();
    assert_eq!(on_disk, *d.routing.current());
    let mode = std::fs::metadata(f.config_path()).unwrap().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[tokio::test]
async fn hostile_config_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert_eq!(load_config(&path).unwrap(), Config::default());
    std::fs::write(&path, "x".repeat(claumaleon_route::MAX_CONFIG_BYTES + 10)).unwrap();
    assert!(matches!(
        load_config(&path),
        Err(StoreError::Config(ConfigError::TooLarge))
    ));
    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    assert!(matches!(load_config(&path), Err(StoreError::Io(_))));
}

async fn roundtrip(stream: &mut BufReader<UnixStream>, line: &[u8]) -> Response {
    stream.get_mut().write_all(line).await.unwrap();
    let mut out = Vec::new();
    stream.read_until(b'\n', &mut out).await.unwrap();
    decode_response(&out[..out.len() - 1]).unwrap()
}

#[tokio::test]
async fn serves_the_socket() {
    let f = fixture();
    let sock = f.dir.path().join("control.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let uid = std::fs::metadata(f.dir.path()).unwrap().uid();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(f.daemon.clone().serve(listener, uid, async {
        let _ = stopped.await;
    }));

    let mut s = BufReader::new(UnixStream::connect(&sock).await.unwrap());
    ok(roundtrip(&mut s, &encode_request(&Request::Status)).await);
    let put = encode_request(&Request::PutProvider {
        id: id("relay"),
        provider: relay(),
    });
    assert_eq!(ok(roundtrip(&mut s, &put).await).providers.len(), 1);
    assert_eq!(
        code(roundtrip(&mut s, b"{\"v\":9,\"op\":\"status\"}\n").await),
        ErrorCode::BadRequest
    );
    assert_eq!(
        code(roundtrip(&mut s, b"garbage\n").await),
        ErrorCode::BadRequest
    );
    ok(roundtrip(&mut s, b"{\"v\":1,\"op\":\"status\"}\n").await);

    let mut big = vec![b'a'; MAX_FRAME + 10];
    big.push(b'\n');
    assert_eq!(code(roundtrip(&mut s, &big).await), ErrorCode::BadRequest);
    let mut rest = Vec::new();
    assert_eq!(
        s.read_until(b'\n', &mut rest).await.unwrap(),
        0,
        "oversized frames close the connection"
    );

    let mut other = BufReader::new(UnixStream::connect(&sock).await.unwrap());
    ok(roundtrip(&mut other, &encode_request(&Request::Status)).await);

    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn strangers_are_refused() {
    let f = fixture();
    let sock = f.dir.path().join("control.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let uid = std::fs::metadata(f.dir.path()).unwrap().uid();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(
        f.daemon
            .clone()
            .serve(listener, uid.wrapping_add(1), async {
                let _ = stopped.await;
            }),
    );
    let mut s = BufReader::new(UnixStream::connect(&sock).await.unwrap());
    s.get_mut()
        .write_all(&encode_request(&Request::Status))
        .await
        .unwrap();
    let mut out = Vec::new();
    assert_eq!(
        s.read_until(b'\n', &mut out).await.unwrap_or(0),
        0,
        "no answer for another user"
    );
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn connects_claude_code() {
    let f = fixture();
    let d = &f.daemon;
    assert!(!ok(d.handle(Request::Status).await).claude.connected);
    assert!(
        ok(d.handle(Request::ConnectClaude { enabled: true }).await)
            .claude
            .connected
    );
    let text = std::fs::read_to_string(f.dir.path().join("claude/settings.json")).unwrap();
    assert!(text.contains("http://127.0.0.1:8789") && text.contains("/tmp/ca.pem"));
    assert!(
        !ok(d.handle(Request::ConnectClaude { enabled: false }).await)
            .claude
            .connected
    );

    std::fs::write(f.dir.path().join("claude/settings.json"), "{broken").unwrap();
    let s = ok(d.handle(Request::Status).await);
    assert!(s.claude.problem.is_some());
    assert_eq!(
        code(d.handle(Request::ConnectClaude { enabled: true }).await),
        ErrorCode::ClaudeSettings
    );
}

#[tokio::test]
async fn reports_usage_priced_per_provider() {
    let f = fixture();
    let d = &f.daemon;
    let mut cheap = relay();
    cheap.price_percent = 50;
    ok(d.handle(Request::PutProvider {
        id: id("relay"),
        provider: cheap,
    })
    .await);
    let (tx, rx) = mpsc::channel(4);
    let recorder = tokio::spawn(f.daemon.clone().record_usage(rx));
    for (at_ms, target) in [(5, "relay"), (10, "subscription"), (20, "relay")] {
        tx.send(Record {
            at_ms,
            target: target.into(),
            model: "claude-opus-4-8".into(),
            session: Some("s".into()),
            project: Some("/work".into()),
            kind: TaskKind::Main,
            tokens: Tokens {
                input: 1_000_000,
                ..Tokens::default()
            },
            status: 200,
            duration_ms: 1,
            stop_reason: None,
        })
        .await
        .unwrap();
    }
    drop(tx);
    recorder.await.unwrap();

    let Response::Usage(report) = d.handle(Request::Usage { since_ms: 10 }).await else {
        panic!("not a usage report");
    };
    assert_eq!(report.totals.requests, 2);
    // Opus 4.8 input is $5/MTok: the subscription at list price, the relay at half.
    assert!(
        (report.totals.cost - 7.5).abs() < 1e-9,
        "{}",
        report.totals.cost
    );
    assert_eq!(report.by_target.len(), 2);
    // The limits come along; here nothing can read them.
    assert!(report.limits.claude.error.is_some());
    assert_eq!(
        report.limits.antigravity.error.as_deref(),
        Some("no agy in tests")
    );
}

#[tokio::test]
async fn antigravity_settings_are_stored_and_reported() {
    let f = fixture();
    let settings = claumaleon_route::Antigravity {
        compact: true,
        auto_approve: true,
        compact_model: Some("gemini-3.8-flash".into()),
        advisor_model: Some("claude-opus-latest".into()),
        ..Default::default()
    };
    let st = ok(f
        .daemon
        .handle(Request::SetAntigravity {
            settings: Box::new(settings.clone()),
        })
        .await);
    assert_eq!(*st.antigravity, settings);
    assert_eq!(st.offloads_pending, 0);
    let saved = std::fs::read_to_string(f.config_path()).unwrap();
    assert!(saved.contains("[antigravity]") && saved.contains("gemini-3.8-flash"));
    assert!(saved.contains("advisor_model = \"claude-opus-latest\""));

    let bad = claumaleon_route::Antigravity {
        advisor_thought_level: Some("two words".into()),
        ..Default::default()
    };
    match f
        .daemon
        .handle(Request::SetAntigravity {
            settings: Box::new(bad),
        })
        .await
    {
        Response::Err(e) => assert_eq!(e.code, ErrorCode::InvalidConfig),
        other => panic!("{other:?}"),
    }

    let keyed = claumaleon_route::Antigravity {
        api_key: true,
        ..settings.clone()
    };
    let refused = f
        .daemon
        .handle(Request::SetAntigravity {
            settings: Box::new(keyed.clone()),
        })
        .await;
    assert_eq!(code(refused), ErrorCode::NoKey);
    let st = ok(f
        .daemon
        .handle(Request::SetGeminiKey {
            key: key("AIza-gemini"),
        })
        .await);
    assert!(st.gemini_key);
    assert_eq!(
        f.secrets
            .get(&gemini_key_name())
            .await
            .unwrap()
            .unwrap()
            .expose(),
        b"AIza-gemini"
    );
    let st = ok(f
        .daemon
        .handle(Request::SetAntigravity {
            settings: Box::new(keyed),
        })
        .await);
    assert!(st.antigravity.api_key);
    assert_eq!(
        code(f.daemon.handle(Request::DeleteGeminiKey).await),
        ErrorCode::InUse
    );
    ok(f.daemon
        .handle(Request::SetAntigravity {
            settings: Box::new(settings),
        })
        .await);
    assert!(!ok(f.daemon.handle(Request::DeleteGeminiKey).await).gemini_key);

    let Response::Antigravity(r) = f.daemon.handle(Request::ProbeAntigravity).await else {
        panic!("not a report");
    };
    assert_eq!(r.agent.unwrap().error.as_deref(), Some("agy not found"));
    let Response::Antigravity(r) = f
        .daemon
        .handle(Request::DecideOffload {
            id: 9,
            approve: true,
        })
        .await
    else {
        panic!("not a report");
    };
    assert!(r.entries.is_empty());
}

#[tokio::test]
async fn chats_are_read_from_beside_claude_codes_settings() {
    let f = fixture();
    let project = f.dir.path().join("claude/projects/-Users-me-proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("s-1.jsonl"),
        "{\"type\":\"user\",\"message\":{\"content\":\"Hello\"}}\n",
    )
    .unwrap();
    let Response::Chats(list) = f.daemon.handle(Request::Chats { limit: None }).await else {
        panic!("no chats")
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].last_prompt.as_deref(), Some("Hello"));
    let Response::Chat(chat) = f
        .daemon
        .handle(Request::Chat {
            session: "s-1".into(),
            agent: None,
        })
        .await
    else {
        panic!("no chat")
    };
    assert_eq!(chat.transcript.items.len(), 1);
    let missing = f
        .daemon
        .handle(Request::Chat {
            session: "s-2".into(),
            agent: None,
        })
        .await;
    assert_eq!(code(missing), ErrorCode::NotFound);
}
