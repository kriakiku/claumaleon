//! Server-sent events as the Messages API streams them: decoding with bounded buffers, and
//! encoding.

/// The longest event the decoder accepts, in bytes (all its lines together).
pub const MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;

/// One event: its `event:` name (empty when absent) and its `data:` lines joined by `\n`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    /// The `event:` field.
    pub event: String,
    /// The `data:` field.
    pub data: String,
}

impl Event {
    /// An event named `event` carrying `data`.
    pub fn new(event: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            event: event.into(),
            data: data.into(),
        }
    }

    /// The wire form: `event:` (when named), one `data:` line per data line, a blank line.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.event.len() + self.data.len() + 16);
        if !self.event.is_empty() {
            out.extend_from_slice(b"event: ");
            out.extend_from_slice(self.event.as_bytes());
            out.push(b'\n');
        }
        for line in self.data.split('\n') {
            out.extend_from_slice(b"data: ");
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
        out.push(b'\n');
        out
    }
}

/// Why a stream could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SseError {
    /// An event grew over [`MAX_EVENT_BYTES`].
    #[error("server-sent event larger than {MAX_EVENT_BYTES} bytes")]
    TooLarge,
    /// A line is not UTF-8.
    #[error("server-sent event is not UTF-8")]
    Utf8,
}

/// An incremental decoder: feed it chunks as they arrive, take whole events out.
///
/// Follows the `text/event-stream` rules the API needs: `\n`, `\r\n` or `\r` line ends, `:`
/// comments, `event` and `data` fields (one optional space after the colon), other fields
/// ignored, an event ends at a blank line. Memory is bounded by [`MAX_EVENT_BYTES`]; after an
/// error the decoder stays failed.
#[derive(Debug, Default)]
pub struct Decoder {
    line: Vec<u8>,
    current: Event,
    has_data: bool,
    size: usize,
    after_cr: bool,
    failed: Option<SseError>,
}

impl Decoder {
    /// An empty decoder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes `chunk`, appending every completed event to `out`.
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<Event>) -> Result<(), SseError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        for &b in chunk {
            if self.after_cr {
                self.after_cr = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\n' | b'\r' => {
                    self.after_cr = b == b'\r';
                    if let Err(e) = self.end_line(out) {
                        self.failed = Some(e);
                        return Err(e);
                    }
                }
                _ => {
                    self.size += 1;
                    if self.size > MAX_EVENT_BYTES {
                        self.failed = Some(SseError::TooLarge);
                        return Err(SseError::TooLarge);
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(())
    }

    /// Ends the stream: an event still waiting for its blank line is completed.
    pub fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), SseError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        if !self.line.is_empty() {
            self.end_line(out)?;
        }
        self.dispatch(out);
        Ok(())
    }

    fn end_line(&mut self, out: &mut Vec<Event>) -> Result<(), SseError> {
        if self.line.is_empty() {
            self.dispatch(out);
            return Ok(());
        }
        let line = std::mem::take(&mut self.line);
        let line = std::str::from_utf8(&line).map_err(|_| SseError::Utf8)?;
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => value.clone_into(&mut self.current.event),
            "data" => {
                if self.has_data {
                    self.current.data.push('\n');
                }
                self.current.data.push_str(value);
                self.has_data = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self, out: &mut Vec<Event>) {
        if self.has_data || !self.current.event.is_empty() {
            out.push(std::mem::take(&mut self.current));
        }
        self.current = Event::default();
        self.has_data = false;
        self.size = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn decode(chunks: &[&[u8]]) -> Vec<Event> {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        for c in chunks {
            d.push(c, &mut out).unwrap();
        }
        d.finish(&mut out).unwrap();
        out
    }

    #[test]
    fn decodes_the_api_shape() {
        let wire = b"event: message_start\ndata: {\"a\":1}\n\n: comment\r\nevent: ping\r\ndata: {}\r\n\r\ndata:x\ndata: y\n\n";
        let events = decode(&[wire]);
        assert_eq!(
            events,
            vec![
                Event::new("message_start", "{\"a\":1}"),
                Event::new("ping", "{}"),
                Event::new("", "x\ny"),
            ]
        );
    }

    #[test]
    fn split_anywhere() {
        let wire = b"event: a\r\ndata: 1\r\n\r\nevent: b\ndata: 2\n\n";
        for cut in 0..wire.len() {
            assert_eq!(
                decode(&[&wire[..cut], &wire[cut..]]),
                vec![Event::new("a", "1"), Event::new("b", "2")],
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn oversized_events_fail_and_stay_failed() {
        let mut d = Decoder::new();
        let mut out = Vec::new();
        let big = vec![b'x'; MAX_EVENT_BYTES + 1];
        assert_eq!(d.push(&big, &mut out), Err(SseError::TooLarge));
        assert_eq!(d.push(b"\n\n", &mut out), Err(SseError::TooLarge));
        assert!(out.is_empty());
    }

    proptest! {
        #[test]
        fn encode_then_decode(name in "[a-z_]{0,12}", data in "[ -~\n]{0,64}") {
            let e = Event::new(name.clone(), data.clone());
            let events = decode(&[&e.encode()]);
            prop_assert_eq!(events, vec![e]);
        }
    }
}
