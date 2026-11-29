#![no_main]

//! A Claude Code request body as the offload reads it: compaction and read-only subagent
//! detection and the prompts handed to Antigravity, then the answer synthesized from whatever
//! text came back.

use claumaleon_route::offload::{
    AnswerUsage, advisor_prompt, compact_prompt, explore_prompt, is_compact, is_read_only_start,
    message, message_events, message_rest_events, message_start_event,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        let _ = is_compact(&v);
        let _ = is_read_only_start(Some("Explore"), &v);
        let _ = is_read_only_start(None, &v);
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
