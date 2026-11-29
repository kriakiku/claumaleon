#![no_main]

//! Usage answers as the daemon reads them: Anthropic's usage endpoint, `agy /usage` and the
//! times in them.

use claumaleon_usage::{antigravity_limits, claude_limits_from_usage, time_ms};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = claude_limits_from_usage(data);
    let _ = antigravity_limits(data);
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = time_ms(s);
    }
});
