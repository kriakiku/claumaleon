#![no_main]

//! Claude Code transcripts as the daemon reads them for the Chats tab: lines in chunks, subagent
//! meta, workflow runs and titles.

use claumaleon_transcript::{AgentSummary, TranscriptBuilder, agent_meta, custom_title, workflow};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = custom_title(data);
    let _ = workflow("wf_1", data);
    let mut agent = AgentSummary::default();
    agent_meta(data, &mut agent);
    for sidechain in [false, true] {
        let mut b = TranscriptBuilder::new(sidechain);
        let split = data.first().map_or(0, |n| *n as usize % (data.len() + 1));
        let used = b.push(&data[..split]);
        let mut rest = data[used..].to_vec();
        rest.push(b'\n');
        b.push(&rest);
        let _ = b.info().best_title();
        let _ = b.view(50, 64 * 1024);
    }
});
