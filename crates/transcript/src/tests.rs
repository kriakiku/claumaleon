use proptest::prelude::*;

use super::*;

const CHAT: &str = r#"{"type":"custom-title","customTitle":"Peleda","sessionId":"s"}
{"parentUuid":null,"isSidechain":false,"type":"user","cwd":"/Users/me/proj","timestamp":"2026-11-29T18:42:12.680Z","message":{"role":"user","content":"Find the bug"}}
{"type":"user","isMeta":true,"message":{"role":"user","content":"<local-command-stdout>ok</local-command-stdout>"}}
{"type":"assistant","timestamp":"2026-11-29T18:42:13Z","message":{"id":"m1","role":"assistant","model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"","signature":"x"}]}}
{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"Looking."}]}}
{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{"description":"Map the code","prompt":"Read everything","subagent_type":"Explore"}}]}}
{"type":"assistant","message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"toolu_2","name":"Bash","input":{"command":"ls   -la\n/tmp","description":"List"}}]}}
{"type":"api-request-blob","message":{"content":[{"type":"text","text":"duplicate"}]}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"denied","is_error":true}]}}
{"type":"user","toolUseResult":{"status":"completed","agentId":"a0bf307dcdbb4ffdd"},"message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":[{"type":"text","text":"Report."},{"type":"image","source":{}}]}]}}
{"type":"user","isSidechain":true,"message":{"role":"user","content":"an old subagent line"}}
{"type":"system","subtype":"compact_boundary","content":"Conversation compacted"}
{"type":"user","isCompactSummary":true,"message":{"role":"user","content":"Summary so far"}}
{"type":"last-prompt","lastPrompt":"Find   the bug\nplease"}
not json
{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}
"#;

fn built(text: &str) -> TranscriptBuilder {
    let mut b = TranscriptBuilder::new(false);
    assert_eq!(b.push(text.as_bytes()), text.len());
    b
}

#[test]
fn a_chat_is_read() {
    let b = built(CHAT);
    let info = b.info();
    assert_eq!(info.title.as_deref(), Some("Peleda"));
    assert_eq!(info.cwd.as_deref(), Some("/Users/me/proj"));
    assert_eq!(info.first_prompt.as_deref(), Some("Find the bug"));
    assert_eq!(info.last_prompt.as_deref(), Some("Find the bug please"));
    let t = b.view(100, 1 << 20);
    assert_eq!(t.earlier, 0);
    let kinds: Vec<&str> = t
        .items
        .iter()
        .map(|i| match i {
            Item::User { .. } => "user",
            Item::Assistant { .. } => "assistant",
            Item::Thinking { .. } => "thinking",
            Item::Tool { .. } => "tool",
            Item::Note { .. } => "note",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "user",
            "note",
            "thinking",
            "assistant",
            "tool",
            "tool",
            "note",
            "note",
            "assistant"
        ]
    );
    assert_eq!(
        t.items[0],
        Item::User {
            text: "Find the bug".into(),
            at_ms: Some(1_795_977_732_680)
        }
    );
    let Item::Tool {
        name,
        summary,
        result,
        agent,
        ..
    } = &t.items[4]
    else {
        panic!()
    };
    assert_eq!((name.as_str(), summary.as_str()), ("Agent", "Map the code"));
    assert_eq!(result.as_deref(), Some("Report.\n[image]"));
    assert_eq!(agent.as_deref(), Some("a0bf307dcdbb4ffdd"));
    let Item::Tool {
        summary,
        error,
        input,
        ..
    } = &t.items[5]
    else {
        panic!()
    };
    assert_eq!(summary, "ls -la /tmp");
    assert!(*error && input.contains("\"command\""));
    assert!(matches!(&t.items[7], Item::Note { text } if text.starts_with("Compaction summary")));
}

#[test]
fn lines_are_taken_as_they_are_appended() {
    let mut b = TranscriptBuilder::new(false);
    let (first, rest) = CHAT.split_at(CHAT.len() / 2);
    let used = b.push(first.as_bytes());
    assert!(used <= first.len());
    let rest = format!("{}{rest}", &first[used..]);
    assert_eq!(b.push(rest.as_bytes()), rest.len());
    assert_eq!(b.view(100, 1 << 20), built(CHAT).view(100, 1 << 20));
}

#[test]
fn subagent_transcripts_keep_sidechain_lines() {
    let mut b = TranscriptBuilder::new(true);
    b.push(b"{\"type\":\"user\",\"isSidechain\":true,\"message\":{\"content\":\"Read it\"}}\n");
    assert_eq!(b.total(), 1);
}

#[test]
fn the_view_keeps_the_newest_within_its_budget() {
    let mut b = TranscriptBuilder::new(false);
    for i in 0..MAX_KEPT_ITEMS + 10 {
        b.line(
            format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"n{i}"}}]}}}}"#)
                .as_bytes(),
        );
    }
    assert_eq!(b.total(), (MAX_KEPT_ITEMS + 10) as u64);
    let t = b.view(5, 1 << 20);
    assert_eq!(t.items.len(), 5);
    assert_eq!(t.earlier, (MAX_KEPT_ITEMS + 5) as u64);
    assert!(
        matches!(&t.items[4], Item::Assistant { text, .. } if *text == format!("n{}", MAX_KEPT_ITEMS + 9))
    );
    let small = b.view(100, 200);
    assert_eq!(small.items.len(), 2);
    assert_eq!(b.view(100, 0).items.len(), 1, "at least one");
}

#[test]
fn long_texts_are_cut() {
    let long = "é".repeat(MAX_TEXT);
    let mut b = TranscriptBuilder::new(false);
    b.line(
        serde_json::json!({"type":"user","message":{"content":long}})
            .to_string()
            .as_bytes(),
    );
    let Item::User { text, .. } = &b.view(1, usize::MAX).items[0] else {
        panic!()
    };
    assert!(text.len() <= MAX_TEXT && text.ends_with('…'));
}

#[test]
fn metas_workflows_and_titles_are_read() {
    let mut a = AgentSummary::default();
    agent_meta(
        br#"{"agentType":"Explore","description":"Map API diff","toolUseId":"toolu_017","model":"claude-opus-5-5","finished":true}"#,
        &mut a,
    );
    assert_eq!(a.agent_type.as_deref(), Some("Explore"));
    assert_eq!(a.tool_use_id.as_deref(), Some("toolu_017"));
    assert_eq!(a.finished, Some(true));
    agent_meta(b"nonsense", &mut a);
    assert_eq!(a.agent_type.as_deref(), Some("Explore"), "kept");

    let w = workflow(
        "wf_1",
        br#"{"workflowName":"v1","status":"killed","summary":"Sync","agentCount":7,"durationMs":60}"#,
    );
    assert_eq!(w.name.as_deref(), Some("v1"));
    assert_eq!((w.agent_count, w.duration_ms), (Some(7), Some(60)));
    assert_eq!(workflow("wf_2", b"[]").name, None);

    assert_eq!(
        custom_title(br#"{"customTitle":" Peleda ","by":"host"}"#).as_deref(),
        Some("Peleda")
    );
    assert_eq!(custom_title(br#"{"customTitle":""}"#), None);

    let mut transcript = built(CHAT).view(100, 1 << 20);
    let started = AgentSummary {
        id: "a2".into(),
        tool_use_id: Some("toolu_2".into()),
        ..AgentSummary::default()
    };
    transcript.link_agents(&[started]);
    assert!(matches!(&transcript.items[5], Item::Tool { agent: Some(a), .. } if a == "a2"));
}

#[test]
fn generated_titles_come_after_set_ones() {
    let b = built(
        r#"{"type":"user","message":{"role":"user","content":"fix the parser"}}
{"type":"ai-title","aiTitle":"Parser fix","sessionId":"s"}
"#,
    );
    assert_eq!(b.info().best_title().as_deref(), Some("Parser fix"));
    let b = built(&format!(
        "{}\n{{\"type\":\"custom-title\",\"customTitle\":\"Mine\"}}\n",
        r#"{"type":"ai-title","aiTitle":"Parser fix"}"#
    ));
    assert_eq!(b.info().best_title().as_deref(), Some("Mine"));
}

#[test]
fn ids_are_safe_file_names() {
    assert!(is_id("62bdecf0-e58b-4c91-bf2e-2a5e39931878"));
    assert!(is_id("wf_2dccbde6-401"));
    for bad in ["", "..", "a/b", "a.b", &"a".repeat(MAX_ID + 1)] {
        assert!(!is_id(bad), "{bad}");
    }
}

proptest! {
    #[test]
    fn never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let mut b = TranscriptBuilder::new(false);
        let used = b.push(&bytes);
        prop_assert!(used <= bytes.len());
        let _ = b.view(10, 1000);
        let mut a = AgentSummary::default();
        agent_meta(&bytes, &mut a);
        let _ = workflow("w", &bytes);
        let _ = custom_title(&bytes);
    }

    #[test]
    fn cut_respects_boundaries(s in ".{0,200}", max in 0usize..300) {
        let c = cut(&s, max);
        prop_assert!(c.len() <= max.max('…'.len_utf8()) || c == s);
    }
}
