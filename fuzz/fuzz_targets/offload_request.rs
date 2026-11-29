#![no_main]

//! A Claude Code request body as the offload reads it: compaction, read-only subagent and
//! background request detection and the prompts handed to Antigravity, the answer checks, then
//! the answer synthesized from whatever text came back.

use claumaleon_route::offload::{
    AnswerFormat, AnswerUsage, advisor_prompt, check_answer, compact_prompt, explore_prompt,
    helper_task, is_compact, is_read_only_start, message, message_events, message_rest_events,
    message_start_event, read_only_agent,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        let _ = is_compact(&v);
        let _ = is_read_only_start(Some("Explore"), &v);
        let _ = is_read_only_start(None, &v);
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
    ]
    .into_iter()
    .flatten()
    {
        let tail: String = prompt.chars().rev().take(64).collect();
        let _ = message("msg", "m", &tail, usage);
        let _ = message_events("msg", "m", &tail, usage);
        let _ = message_start_event("msg", "m", usage);
        let _ = message_rest_events(&tail, usage);
    }
});
