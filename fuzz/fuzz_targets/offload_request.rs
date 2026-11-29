#![no_main]

//! A Claude Code request body as the offload reads it: compaction, read-only subagent and
//! background request detection and the prompts handed to Antigravity, the answer checks, then
//! the answer synthesized from whatever text came back; and the bridge's side: Claude Code's
//! tools offered, tool results recognized, a call's input fitted to its tool's schema.

use claumaleon_route::offload::{
    AnswerFormat, AnswerUsage, MAX_TOOLS, TOOL_ID_PREFIX, ToolUse, advisor_prompt, check_answer,
    claude_tools, compact_prompt, explore_prompt, fit_input, general_prompt, helper_task,
    is_compact, is_general_start, is_read_only_start, message, message_events, message_rest_events,
    message_start_event, read_only_agent, token_of, tool_results, tool_use_id,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        let _ = is_compact(&v);
        let _ = is_read_only_start(Some("Explore"), &v);
        let _ = is_read_only_start(None, &v);
        let _ = is_general_start(Some("general-purpose"), &v);
        let tools = claude_tools(&v);
        assert!(tools.len() <= MAX_TOOLS);
        for tool in &tools {
            let fitted = fit_input(&tool.input_schema, v.clone());
            assert!(fitted.is_object());
        }
        if let Some(results) = tool_results(&v) {
            assert!(!results.is_empty());
            let token = token_of(&results[0].id);
            assert!(token.is_some());
            for r in &results {
                assert!(r.id.starts_with(TOOL_ID_PREFIX));
                assert_eq!(token_of(&r.id), token);
            }
        }
    }
    if let Ok(token) = std::str::from_utf8(body)
        && token.len() <= 32
        && !token.is_empty()
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        assert_eq!(token_of(&tool_use_id(token, 7)), Some(token));
    }
    let _ = read_only_agent(None, body);
    if let Some(task) = helper_task(body) {
        let _ = check_answer(&task.format, &task.prompt);
    }
    if let Ok(text) = std::str::from_utf8(body) {
        for format in [
            AnswerFormat::Json(vec!["title".into(), "branch".into()]),
            AnswerFormat::Line(120),
            AnswerFormat::Text(1000),
        ] {
            let _ = check_answer(&format, text);
        }
    }
    let usage = AnswerUsage {
        input: 1,
        output: 2,
        cache_read: 0,
    };
    for prompt in [
        compact_prompt(body, false),
        advisor_prompt(body, &[], body.first() == Some(&b'{')),
        explore_prompt(body),
        general_prompt(body),
    ]
    .into_iter()
    .flatten()
    {
        let tail: String = prompt.chars().rev().take(64).collect();
        let calls = [ToolUse {
            id: tool_use_id("t", 1),
            name: tail.clone(),
            input: serde_json::json!({"x": tail}),
        }];
        for calls in [&[][..], &calls[..]] {
            let _ = message("msg", "m", &tail, calls, usage);
            let _ = message_events("msg", "m", &tail, calls, usage);
            let _ = message_rest_events(&tail, calls, usage);
        }
        let _ = message_start_event("msg", "m", usage);
    }
});
