//! Reads the usage out of a response while it passes, without holding it.

use claumaleon_route::sse::{Decoder, Event};
use serde_json::Value;

use crate::Tokens;

/// The largest non-streamed response body that is parsed, in bytes; larger ones pass unread.
pub const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;

/// What a response reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scanned {
    /// The model that answered.
    pub model: Option<String>,
    /// The executor's tokens (top-level `usage`).
    pub tokens: Tokens,
    /// The stop reason.
    pub stop_reason: Option<String>,
    /// Anthropic's own advisor calls (`usage.iterations` of type `advisor_message`): model and
    /// tokens of each.
    pub advisor: Vec<(String, Tokens)>,
}

/// Feeds on a response's bytes: server-sent events or one JSON body.
#[derive(Debug)]
pub struct Scanner {
    stream: bool,
    decoder: Decoder,
    json: Vec<u8>,
    overflow: bool,
    usage: serde_json::Map<String, Value>,
    out: Scanned,
}

impl Scanner {
    /// A scanner for a response that streams (`text/event-stream`) or not.
    pub fn new(stream: bool) -> Self {
        Self {
            stream,
            decoder: Decoder::new(),
            json: Vec::new(),
            overflow: false,
            usage: serde_json::Map::new(),
            out: Scanned::default(),
        }
    }

    /// Takes the next chunk. Undecodable input stops the scan, never the response.
    pub fn push(&mut self, chunk: &[u8]) {
        if self.overflow {
            return;
        }
        if self.stream {
            let mut events = Vec::new();
            if self.decoder.push(chunk, &mut events).is_err() {
                self.overflow = true;
            }
            for e in &events {
                self.event(e);
            }
        } else if self.json.len() + chunk.len() > MAX_JSON_BYTES {
            self.overflow = true;
            self.json = Vec::new();
        } else {
            self.json.extend_from_slice(chunk);
        }
    }

    /// Ends the response and gives what it reported.
    pub fn finish(mut self) -> Scanned {
        if self.stream {
            let mut events = Vec::new();
            if !self.overflow && self.decoder.finish(&mut events).is_ok() {
                for e in &events {
                    self.event(e);
                }
            }
        } else if !self.overflow
            && let Ok(v) = serde_json::from_slice::<Value>(&self.json)
        {
            self.out.model = v.get("model").and_then(Value::as_str).map(str::to_owned);
            self.out.stop_reason = v
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(Value::Object(u)) = v.get("usage") {
                self.usage = u.clone();
            }
        }
        let usage = Value::Object(std::mem::take(&mut self.usage));
        self.out.tokens = Tokens::from_usage(&usage);
        if let Some(Value::Array(iterations)) = usage.get("iterations") {
            for it in iterations {
                if it.get("type").and_then(Value::as_str) == Some("advisor_message") {
                    let model = it
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    self.out.advisor.push((model, Tokens::from_usage(it)));
                }
            }
        }
        self.out
    }

    fn event(&mut self, e: &Event) {
        let Ok(v) = serde_json::from_str::<Value>(&e.data) else {
            return;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let m = v.get("message");
                self.out.model = m
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(Value::Object(u)) = m.and_then(|m| m.get("usage")) {
                    self.usage = u.clone();
                }
            }
            Some("message_delta") => {
                if let Some(r) = v
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    self.out.stop_reason = Some(r.to_owned());
                }
                if let Some(Value::Object(u)) = v.get("usage") {
                    for (k, val) in u {
                        self.usage.insert(k.clone(), val.clone());
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const STREAM: &[u8] = b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":3,\"cache_read_input_tokens\":100,\"output_tokens\":1}}}\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":50,\"iterations\":[{\"type\":\"message\",\"input_tokens\":3},{\"type\":\"advisor_message\",\"model\":\"claude-opus-4-8\",\"input_tokens\":900,\"output_tokens\":500}]}}\n\n";

    #[test]
    fn streams_in_any_chunks() {
        for cut in [1, 7, 64, STREAM.len()] {
            let mut s = Scanner::new(true);
            for c in STREAM.chunks(cut) {
                s.push(c);
            }
            let out = s.finish();
            assert_eq!(out.model.as_deref(), Some("claude-opus-5-5"));
            assert_eq!(out.stop_reason.as_deref(), Some("end_turn"));
            assert_eq!(out.tokens.input, 3);
            assert_eq!(out.tokens.cache_read, 100);
            assert_eq!(out.tokens.output, 50);
            assert_eq!(out.advisor.len(), 1);
            assert_eq!(out.advisor[0].0, "claude-opus-4-8");
            assert_eq!(out.advisor[0].1.output, 500);
        }
    }

    #[test]
    fn json_bodies() {
        let mut s = Scanner::new(false);
        s.push(br#"{"model":"claude-haiku-4-5","stop_reason":"max_tokens","usage":{"input_tokens":9,"output_tokens":2}}"#);
        let out = s.finish();
        assert_eq!(out.tokens.input, 9);
        assert_eq!(out.stop_reason.as_deref(), Some("max_tokens"));

        let mut big = Scanner::new(false);
        big.push(&vec![b' '; MAX_JSON_BYTES + 1]);
        assert_eq!(big.finish(), Scanned::default());
    }

    proptest! {
        #[test]
        fn never_panics(stream: bool, chunks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 0..8)) {
            let mut s = Scanner::new(stream);
            for c in &chunks {
                s.push(c);
            }
            let _ = s.finish();
        }
    }
}
