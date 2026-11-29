#![no_main]

//! A provider's response as the proxy reads it: SSE decoding, message rebuilding, usage
//! scanning, and the advisor helpers over whatever was rebuilt.

use claumaleon_route::advisor::{Advice, AdvisorSpec, advice_of, advisor_body, continue_turn};
use claumaleon_route::message::MessageBuilder;
use claumaleon_route::sse::Decoder;
use claumaleon_usage::{Scanner, describe};
use http::HeaderMap;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((&cut, data)) = input.split_first() else {
        return;
    };
    let cut = usize::from(cut).min(data.len());

    let mut decoder = Decoder::new();
    let mut events = Vec::new();
    let pushed = decoder
        .push(&data[..cut], &mut events)
        .and_then(|()| decoder.push(&data[cut..], &mut events))
        .and_then(|()| decoder.finish(&mut events));
    let mut builder = MessageBuilder::default();
    for e in &events {
        if let Ok(v) = serde_json::from_str(&e.data) {
            if builder.apply(&v).is_err() {
                break;
            }
        }
    }
    if pushed.is_ok() {
        let _ = builder.to_message();
        let _ = builder.tool_calls();
    }

    for stream in [true, false] {
        let mut scanner = Scanner::new(stream);
        scanner.push(&data[..cut]);
        scanner.push(&data[cut..]);
        let _ = scanner.finish();
    }

    let _ = describe(&HeaderMap::new(), data);
    let _ = advice_of(data);
    let spec = AdvisorSpec {
        model: "claude-opus-5-5".into(),
        max_tokens: 2048,
        max_uses: 2,
    };
    let content = builder.content();
    let _ = advisor_body(data, &content, &spec, cut % 2 == 0);
    let _ = continue_turn(data, content, "toolu_1", &Advice::Text("ok".into()));
});
