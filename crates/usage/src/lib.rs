//! Token accounting for Claude Code traffic.
//!
//! The proxy describes each inference request ([`describe`]: chat, project, kind of task),
//! scans its response for the usage the API reports ([`Scanner`]) and hands the daemon one
//! [`Record`] per request. Reports ([`report`]) group records by provider, model, kind of task,
//! chat and hour, priced with Anthropic's list prices ([`cost`]) scaled by each provider's
//! price percentage. No I/O, no clock: times come from the caller.

mod limits;
mod price;
mod report;
mod request;
mod scan;

pub use limits::{
    ALL_MODELS, Limit, Limits, MAX_GROUP, MAX_LIMITS, MAX_LIMITS_BYTES, Quota, Window,
    antigravity_limits, claude_limits_from_headers, claude_limits_from_usage, time_ms,
};
pub use price::{Rate, cost, rate};
pub use report::{
    Bucket, Group, MAX_RECENT, MAX_SESSIONS, Recent, Report, Row, SessionGroup, report,
};
pub use request::{MAX_AGENT, MAX_PROJECT, MAX_SESSION, RequestInfo, TaskKind, describe};
pub use scan::{MAX_JSON_BYTES, Scanned, Scanner};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Token counts of one response, as the API bills them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tokens {
    /// Uncached input.
    pub input: u64,
    /// Output, thinking included.
    pub output: u64,
    /// Input written to the 5-minute cache.
    pub cache_write_5m: u64,
    /// Input written to the 1-hour cache.
    pub cache_write_1h: u64,
    /// Input read from the cache.
    pub cache_read: u64,
}

impl Tokens {
    /// The counts of an API `usage` object. Cache writes without the 5m/1h split count as 5m.
    pub fn from_usage(usage: &Value) -> Self {
        let n = |v: Option<&Value>| v.and_then(Value::as_u64).unwrap_or(0);
        let creation = usage.get("cache_creation");
        let (w5, w1) = match creation {
            Some(c) if c.is_object() => (
                n(c.get("ephemeral_5m_input_tokens")),
                n(c.get("ephemeral_1h_input_tokens")),
            ),
            _ => (n(usage.get("cache_creation_input_tokens")), 0),
        };
        Self {
            input: n(usage.get("input_tokens")),
            output: n(usage.get("output_tokens")),
            cache_write_5m: w5,
            cache_write_1h: w1,
            cache_read: n(usage.get("cache_read_input_tokens")),
        }
    }

    /// Every input token: uncached, written and read.
    pub fn prompt(&self) -> u64 {
        self.input
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
            .saturating_add(self.cache_read)
    }

    /// Prompt and output together.
    pub fn total(&self) -> u64 {
        self.prompt().saturating_add(self.output)
    }

    /// Adds `other` to these counts.
    pub fn add(&mut self, other: &Tokens) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_write_5m = self.cache_write_5m.saturating_add(other.cache_write_5m);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
    }
}

/// One inference request, as the daemon stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// When the request started, milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// `subscription` or the provider id.
    pub target: String,
    /// The model that answered (the response's), else the one asked for.
    pub model: String,
    /// Claude Code's session id: one chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The chat's working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// What the request was for.
    pub kind: TaskKind,
    /// What it used.
    #[serde(flatten)]
    pub tokens: Tokens,
    /// The HTTP status Claude Code got.
    pub status: u16,
    /// From the request to the end of the response.
    pub duration_ms: u64,
    /// The response's stop reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_objects() {
        let t = Tokens::from_usage(&json!({
            "input_tokens": 2, "output_tokens": 375, "cache_read_input_tokens": 46622,
            "cache_creation_input_tokens": 31316,
            "cache_creation": {"ephemeral_1h_input_tokens": 31316, "ephemeral_5m_input_tokens": 0},
        }));
        assert_eq!(
            t,
            Tokens {
                input: 2,
                output: 375,
                cache_write_5m: 0,
                cache_write_1h: 31316,
                cache_read: 46622
            }
        );
        assert_eq!(t.prompt(), 2 + 31316 + 46622);
        let old = Tokens::from_usage(&json!({"cache_creation_input_tokens": 7}));
        assert_eq!(old.cache_write_5m, 7);
        assert_eq!(Tokens::from_usage(&json!("nonsense")), Tokens::default());
    }

    #[test]
    fn records_round_trip() {
        let r = Record {
            at_ms: 1,
            target: "relay".into(),
            model: "claude-opus-5-5".into(),
            session: Some("s".into()),
            project: None,
            kind: TaskKind::Main,
            tokens: Tokens {
                input: 1,
                ..Tokens::default()
            },
            status: 200,
            duration_ms: 5,
            stop_reason: Some("end_turn".into()),
        };
        let line = serde_json::to_string(&r).unwrap();
        assert!(!line.contains("project"));
        assert_eq!(serde_json::from_str::<Record>(&line).unwrap(), r);
    }
}
