#![no_main]

//! A Claude Code request body as the offload reads it: compaction detection and the prompts
//! handed to Antigravity, then the answer synthesized from whatever text came back.

use claumaleon_route::offload::{
    AnswerUsage, advisor_prompt, compact_prompt, is_compact, message, message_events,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|body: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        let _ = is_compact(&v);
    }
    let usage = AnswerUsage {
        input: 1,
        output: 2,
        cache_read: 0,
    };
    for prompt in [
        compact_prompt(body, false),
        advisor_prompt(body, &[], body.first() == Some(&b'{')),
    ]
    .into_iter()
    .flatten()
    {
        let tail: String = prompt.chars().rev().take(64).collect();
        let _ = message("msg", "m", &tail, usage);
        let _ = message_events("msg", "m", &tail, usage);
    }
});
