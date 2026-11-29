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
    let mut shown = 0;
    let mut last = Vec::new();
    let mut observe = |steps: &[Step]| {
        shown += 1;
        last = steps.to_vec();
    };
    let answer = c
        .prompt_observed(&session.id, "Summarize.", Some(&mut observe))
        .await
        .unwrap();
    assert!(shown >= 4, "{shown}");
    assert_eq!(last, answer.steps);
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

#[test]
fn the_turn_is_traced() {
    let mut a = Answer::default();
    let up = |u: Value| json!({"update": u});
    for u in [
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Look "}}),
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "at main."}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "read", "title": "File main.rs",
               "status": "in_progress", "locations": [{"path": "/p/main.rs"}], "rawOutput": "secret"}),
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed"}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "It prints "}}),
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi."}}),
    ] {
        collect(&mut a, &up(u)).unwrap();
    }
    a.trace_denied(&json!({"toolCall": {"toolCallId": "c2", "kind": "execute", "title": "ls", "status": "pending"}}));
    assert_eq!(
        a.steps,
        vec![
            Step::Thought {
                text: "Look at main.".into()
            },
            Step::Tool {
                id: "c1".into(),
                title: "File main.rs".into(),
                kind: "read".into(),
                status: "completed".into(),
                paths: vec!["/p/main.rs".into()],
                denied: false,
            },
            Step::Message {
                text: "It prints hi.".into()
            },
            Step::Tool {
                id: "c2".into(),
                title: "ls".into(),
                kind: "execute".into(),
                status: "pending".into(),
                paths: vec![],
                denied: true,
            },
        ]
    );
    let wire = serde_json::to_string(&a.steps[1]).unwrap();
    assert!(!wire.contains("secret"));
    assert!(wire.contains("\"type\":\"tool\""));
}

#[test]
fn blocked_calls_are_counted_and_later_turns_added() {
    let tool = |id: &str, status: &str, denied: bool| Step::Tool {
        id: id.into(),
        title: "File ../other/x.md".into(),
        kind: "read".into(),
        status: status.into(),
        paths: Vec::new(),
        denied,
    };
    let mut a = Answer {
        denied: 1,
        tool_calls: 4,
        usage: Usage {
            input: 10,
            ..Usage::default()
        },
        steps: vec![
            tool("1", "failed", true),
            tool("2", "failed", false),
            tool("3", "failed", false),
            tool("4", "completed", false),
        ],
        ..Answer::default()
    };
    assert_eq!(a.blocked(), 3, "a sandboxed read fails without asking");
    assert_eq!(a.final_text().trim(), "");
    a.and_then(Answer {
        text: "Advice.".into(),
        usage: Usage {
            input: 5,
            output: 2,
            ..Usage::default()
        },
        steps: vec![Step::Message {
            text: "Advice.".into(),
        }],
        stop_reason: "end_turn".into(),
        ..Answer::default()
    });
    assert_eq!(a.final_text(), "Advice.");
    assert_eq!((a.usage.input, a.usage.output, a.tool_calls), (15, 2, 4));
    assert_eq!(a.steps.len(), 5);
    assert_eq!(a.stop_reason, "end_turn");

    let mut full = Answer::default();
    for i in 0..MAX_STEPS - 2 {
        full.trace_tool(&json!({"toolCallId": i.to_string(), "title": "t"}));
    }
    full.and_then(Answer {
        steps: vec![tool("a", "completed", false); 5],
        ..Answer::default()
    });
    assert_eq!(full.steps.len(), MAX_STEPS);
    assert_eq!(full.steps.last(), Some(&Step::Cut));
}

#[test]
fn the_trace_is_bounded() {
    let mut a = Answer::default();
    let big = "x".repeat(MAX_TRACE_TEXT - 3);
    a.trace_text(true, &big);
    a.trace_text(false, "abcdef");
    assert_eq!(a.steps.last(), Some(&Step::Cut));
    assert_eq!(a.trace_text, MAX_TRACE_TEXT);
    a.trace_text(true, "more");
    a.trace_tool(&json!({"toolCallId": "z", "title": "t"}));
    assert_eq!(a.steps.len(), 3);

    let mut b = Answer::default();
    for i in 0..MAX_STEPS * 2 {
        b.trace_tool(&json!({"toolCallId": i.to_string(), "title": "t"}));
    }
    assert_eq!(b.steps.len(), MAX_STEPS);
    assert_eq!(b.steps.last(), Some(&Step::Cut));
}

#[test]
fn read_only_commands_are_granted_once_and_not_counted_as_changes() {
    let request = |id: &str, input: Value| {
        json!({
            "toolCall": {"toolCallId": id, "kind": "execute", "rawInput": input},
            "options": [
                {"optionId": "allow", "kind": "allow_once"},
                {"optionId": "deny", "kind": "reject_once"},
            ],
        })
    };
    let log = request("c1", json!({"CommandLine": "git log -5"}));
    assert_eq!(grant(Permissions::Deny, &log), None);
    assert_eq!(
        grant(Permissions::ReadCommands, &log),
        Some(json!({"outcome": "selected", "optionId": "allow"}))
    );
    let bypass = request(
        "c2",
        json!({"CommandLine": "git log -5", "BypassSandbox": true}),
    );
    assert_eq!(grant(Permissions::ReadCommands, &bypass), None);
    let unsandboxed = request("c2", json!({"CommandLine": "ls", "BypassSandbox": "yes"}));
    assert_eq!(grant(Permissions::ReadCommands, &unsandboxed), None);
    let kept = request("c2", json!({"CommandLine": "ls", "BypassSandbox": false}));
    assert!(grant(Permissions::ReadCommands, &kept).is_some());
    let write = request("c3", json!({"CommandLine": "touch x"}));
    assert_eq!(grant(Permissions::ReadCommands, &write), None);
    let no_id = request("", json!({"CommandLine": "ls"}));
    assert_eq!(grant(Permissions::ReadCommands, &no_id), None);
    let mut edit = log.clone();
    edit["toolCall"]["kind"] = json!("edit");
    assert_eq!(grant(Permissions::ReadCommands, &edit), None);
    let mut always = log.clone();
    always["options"][0]["kind"] = json!("allow_always");
    assert_eq!(grant(Permissions::ReadCommands, &always), None);

    let mut a = Answer {
        allowed_ids: vec!["c1".into()],
        ..Answer::default()
    };
    let up = |id: &str| json!({"update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "kind": "execute", "status": "completed"}});
    collect(&mut a, &up("c1")).unwrap();
    assert_eq!(a.changed, 0, "the granted command");
    collect(&mut a, &up("c9")).unwrap();
    assert_eq!(a.changed, 1, "one nobody allowed");
}

#[test]
fn calls_of_the_offered_mcp_tools_are_granted_once() {
    let request = |name: &str| {
        json!({
            "toolCall": {"toolCallId": "c1", "kind": "other", "name": name, "args": {}},
            "options": [
                {"optionId": "allow", "kind": "allow_once"},
                {"optionId": "deny", "kind": "reject_once"},
            ],
        })
    };
    let edit = request("mcp_claude_Edit");
    assert_eq!(grant_mcp(None, &edit), None);
    assert_eq!(
        grant_mcp(Some("mcp_claude_"), &edit),
        Some(json!({"outcome": "selected", "optionId": "allow"}))
    );
    assert_eq!(
        grant_mcp(Some("mcp_claude_"), &request("mcp_other_Edit")),
        None
    );
    assert_eq!(
        grant_mcp(Some("mcp_claude_"), &request("mcp_claude_")),
        None
    );
    assert_eq!(
        grant_mcp(Some("mcp_claude_"), &json!({"toolCall": {}})),
        None
    );
    let mut always = edit.clone();
    always["options"][0]["kind"] = json!("allow_always");
    assert_eq!(grant_mcp(Some("mcp_claude_"), &always), None);
}

#[test]
fn mcp_servers_are_offered_as_the_agent_wants_them() {
    let server = McpServer {
        name: "claude".into(),
        command: "/bin/claumaleon".into(),
        args: vec!["mcp".into()],
        env: vec![("CLAUMALEON_BRIDGE".into(), "/tmp/s".into())],
    };
    assert_eq!(
        server.to_json(),
        json!({"name": "claude", "command": "/bin/claumaleon", "args": ["mcp"],
               "env": [{"name": "CLAUMALEON_BRIDGE", "value": "/tmp/s"}]})
    );
}
