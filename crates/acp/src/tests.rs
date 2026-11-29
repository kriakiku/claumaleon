use proptest::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

use super::*;

/// A scripted agent: answers each request by method, as `agy acp` does.
async fn agent(stream: DuplexStream, permission_kind: &'static str) -> Vec<Value> {
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read).lines();
    let mut seen = Vec::new();
    let send = async |w: &mut tokio::io::WriteHalf<DuplexStream>, v: Value| {
        let mut b = serde_json::to_vec(&v).unwrap();
        b.push(b'\n');
        w.write_all(&b).await.unwrap();
    };
    while let Ok(Some(line)) = lines.next_line().await {
        let m: Value = serde_json::from_str(&line).unwrap();
        seen.push(m.clone());
        let id = m["id"].clone();
        match m["method"].as_str() {
            Some("initialize") => {
                send(
                    &mut write,
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": 1,
                        "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.20"},
                    }}),
                )
                .await;
            }
            Some("session/new") => {
                send(
                    &mut write,
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                        "sessionId": "s-1",
                        "configOptions": [
                            {"id": "model", "currentValue": "gemini-4-neon", "options": [
                                {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                                {"value": "gemini-3.8-flash", "name": "Gemini 3.8 Flash"},
                            ]},
                            {"id": "thought_level", "currentValue": "high", "options": []},
                        ],
                        "_meta": {"antigravity": {"tier": {"name": "Google AI Pro"}}},
                    }}),
                )
                .await;
            }
            Some("session/set_config_option") if m["params"]["value"] == "nope" => {
                send(&mut write, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "unknown value"}})).await;
            }
            Some("session/prompt") => {
                // A tool call first: the client must deny it.
                send(&mut write, json!({"jsonrpc": "2.0", "id": "p-1", "method": "session/request_permission", "params": {
                    "sessionId": "s-1",
                    "toolCall": {"toolCallId": "c1", "kind": "execute"},
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny", "name": "Deny", "kind": permission_kind},
                    ],
                }}))
                .await;
                let reply: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                seen.push(reply);
                send(&mut write, json!({"jsonrpc": "2.0", "id": 99, "method": "fs/read_text_file", "params": {}})).await;
                let reply: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                seen.push(reply);
                let update = |u: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": u}});
                send(&mut write, update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Let me read it. "}}))).await;
                send(&mut write, update(json!({"sessionUpdate": "tool_call", "toolCallId": "c2", "kind": "read", "status": "in_progress"}))).await;
                send(&mut write, update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "c2", "kind": "read", "status": "completed"}))).await;
                send(&mut write, update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "kind": "execute", "status": "failed"}))).await;
                for chunk in ["Sum", "mary."] {
                    send(&mut write, json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": "s-1",
                        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": chunk}},
                    }}))
                    .await;
                }
                send(&mut write, json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "secret"}},
                }}))
                .await;
                send(&mut write, json!({"jsonrpc": "2.0", "id": id, "result": {
                    "stopReason": "end_turn",
                    "usage": {"inputTokens": 100, "outputTokens": 7, "thoughtTokens": 3, "cachedReadTokens": 40},
                }}))
                .await;
            }
            Some(_) => {
                send(
                    &mut write,
                    json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                )
                .await;
            }
            None => {}
        }
    }
    seen
}

async fn run(permission_kind: &'static str) -> (Answer, Session, AgentInfo, Vec<Value>) {
    let (ours, theirs) = duplex(64 * 1024);
    let fake = tokio::spawn(agent(theirs, permission_kind));
    let (read, write) = tokio::io::split(ours);
    let mut c = Client::new(read, write);
    let info = c.initialize().await.unwrap();
    c.authenticate(auth::GEMINI_API_KEY).await.unwrap();
    let session = c.new_session("/tmp/empty").await.unwrap();
    c.set_option(&session.id, "model", "gemini-3.8-flash")
        .await
        .unwrap();
    assert_eq!(
        c.set_option(&session.id, "model", "nope").await,
        Err(AcpError::Remote {
            code: -32602,
            message: "unknown value".into()
        })
    );
    let answer = c.prompt(&session.id, "Summarize.").await.unwrap();
    c.close(&session.id).await.unwrap();
    drop(c);
    (answer, session, info, fake.await.unwrap())
}

#[tokio::test]
async fn a_prompt_collects_text_and_denies_tools() {
    let (answer, session, info, seen) = run("reject_once").await;
    assert_eq!(info.name, "Antigravity ACP Server");
    assert_eq!(session.id, "s-1");
    assert_eq!(session.plan.as_deref(), Some("Google AI Pro"));
    assert_eq!(session.current("model"), Some("gemini-4-neon"));
    assert_eq!(session.options[0].choices[1].value, "gemini-3.8-flash");
    assert_eq!(answer.text, "Let me read it. Summary.");
    assert_eq!(answer.final_text(), "Summary.");
    assert_eq!((answer.tool_calls, answer.changed), (1, 0));
    assert_eq!(answer.stop_reason, "end_turn");
    assert_eq!(answer.denied, 1);
    assert!(
        seen.iter()
            .any(|m| m["method"] == "authenticate" && m["params"]["methodId"] == "gemini-api-key")
    );
    assert_eq!(
        answer.usage,
        Usage {
            input: 100,
            output: 7,
            thought: 3,
            cache_read: 40
        }
    );

    let init = &seen[0];
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
    let denial = seen
        .iter()
        .find(|m| m["id"] == "p-1")
        .expect("the permission request was answered");
    assert_eq!(
        denial["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "deny"})
    );
    let refused = seen.iter().find(|m| m["id"] == 99).unwrap();
    assert_eq!(refused["error"]["code"], METHOD_NOT_FOUND);
}

#[tokio::test]
async fn without_a_reject_option_the_request_is_cancelled() {
    let (_, _, _, seen) = run("allow_always").await;
    let denial = seen.iter().find(|m| m["id"] == "p-1").unwrap();
    assert_eq!(denial["result"]["outcome"], json!({"outcome": "cancelled"}));
}

#[tokio::test]
async fn a_vanished_agent_is_an_error() {
    let (ours, theirs) = duplex(1024);
    drop(theirs);
    let (read, write) = tokio::io::split(ours);
    let mut c = Client::new(read, write);
    let e = c.initialize().await.unwrap_err();
    assert!(matches!(e, AcpError::Io | AcpError::Closed), "{e:?}");
}

#[tokio::test]
async fn overlong_lines_are_refused() {
    let (ours, theirs) = duplex(64 * 1024);
    let writer = tokio::spawn(async move {
        let (mut r, mut w) = tokio::io::split(theirs);
        let mut sink = [0u8; 1024];
        let _ = tokio::io::AsyncReadExt::read(&mut r, &mut sink).await;
        let chunk = vec![b'x'; 64 * 1024];
        let mut sent = 0;
        while sent <= MAX_LINE {
            if w.write_all(&chunk).await.is_err() {
                return;
            }
            sent += chunk.len();
        }
    });
    let (read, write) = tokio::io::split(ours);
    let mut c = Client::new(read, write);
    assert_eq!(c.initialize().await.unwrap_err(), AcpError::TooLarge);
    drop(c);
    let _ = writer.await;
}

#[test]
fn changes_are_counted_and_narration_dropped() {
    let mut a = Answer::default();
    let up = |u: Value| json!({"update": u});
    collect(
        &mut a,
        &up(json!({"sessionUpdate": "tool_call", "kind": "edit", "status": "pending"})),
    )
    .unwrap();
    collect(
        &mut a,
        &up(json!({"sessionUpdate": "tool_call_update", "kind": "edit", "status": "completed"})),
    )
    .unwrap();
    collect(
        &mut a,
        &up(json!({"sessionUpdate": "tool_call_update", "kind": "read", "status": "completed"})),
    )
    .unwrap();
    assert_eq!((a.tool_calls, a.changed), (1, 1));
    collect(&mut a, &up(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done."}}))).unwrap();
    assert_eq!(a.final_text(), "Done.");
    let mut b = Answer {
        text: "All of it.".into(),
        after_tools: 10,
        ..Answer::default()
    };
    assert_eq!(b.final_text(), "All of it.");
    b.after_tools = 99;
    assert_eq!(b.final_text(), "All of it.");
}

#[test]
fn decodes_every_message_kind() {
    assert_eq!(
        decode(br#"{"jsonrpc":"2.0","id":1,"result":{"a":1}}"#),
        Ok(Incoming::Response {
            id: json!(1),
            result: Ok(json!({"a": 1}))
        })
    );
    assert!(matches!(
        decode(br#"{"id":"x","error":{"code":-1,"message":"no"}}"#),
        Ok(Incoming::Response {
            result: Err(AcpError::Remote { code: -1, .. }),
            ..
        })
    ));
    assert!(matches!(
        decode(br#"{"id":2,"method":"m"}"#),
        Ok(Incoming::Request { .. })
    ));
    assert!(matches!(
        decode(br#"{"method":"m","params":{}}"#),
        Ok(Incoming::Notification { .. })
    ));
    for bad in [&b"[]"[..], b"{}", b"{\"id\":1}", b"{\"method\":3}", b"nope"] {
        assert_eq!(decode(bad), Err(AcpError::Malformed));
    }
}

proptest! {
    #[test]
    fn decode_never_panics(line in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode(&line);
    }
}
