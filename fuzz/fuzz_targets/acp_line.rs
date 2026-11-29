#![no_main]

//! One line from an ACP agent, as claumaleon's client decodes it.

use claumaleon_acp::decode;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|line: &[u8]| {
    let _ = decode(line);
});
