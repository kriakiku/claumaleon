//! Reports over stored records.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Limits, Record, TaskKind, Tokens, cost};

/// The most recent requests a report lists.
pub const MAX_RECENT: usize = 100;

/// The most chats a report lists (the latest active ones).
pub const MAX_SESSIONS: usize = 50;

const HOUR_MS: u64 = 3_600_000;

/// Totals of a set of requests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Requests.
    pub requests: u64,
    /// Requests answered with an HTTP error.
    pub errors: u64,
    /// Uncached input tokens.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Tokens written to the cache (5m and 1h).
    pub cache_write: u64,
    /// Tokens read from the cache.
    pub cache_read: u64,
    /// Estimated cost in USD: list price scaled by the provider's percentage. For the
    /// subscription, what the same tokens would cost on the API.
    pub cost: f64,
    /// Requests whose model has no known price (not in `cost`).
    pub unpriced: u64,
}

impl Row {
    fn add(&mut self, r: &Record, usd: Option<f64>) {
        self.requests += 1;
        if r.status >= 400 {
            self.errors += 1;
        }
        let t = &r.tokens;
        self.input = self.input.saturating_add(t.input);
        self.output = self.output.saturating_add(t.output);
        self.cache_write = self
            .cache_write
            .saturating_add(t.cache_write_5m.saturating_add(t.cache_write_1h));
        self.cache_read = self.cache_read.saturating_add(t.cache_read);
        match usd {
            Some(c) => self.cost += c,
            None if t.total() > 0 => self.unpriced += 1,
            None => {}
        }
    }
}

/// Totals for one provider, model or kind of task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    /// The provider id (or `subscription`), the model, or the kind.
    pub key: String,
    /// Its totals.
    #[serde(flatten)]
    pub row: Row,
}

/// Totals for one chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionGroup {
    /// Claude Code's session id.
    pub session: String,
    /// Its working directory, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Its first request in the period.
    pub first_ms: u64,
    /// Its last request.
    pub last_ms: u64,
    /// Its totals.
    #[serde(flatten)]
    pub row: Row,
}

/// One hour of one provider, for charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bucket {
    /// The hour's start, milliseconds since the Unix epoch.
    pub hour_ms: u64,
    /// The provider id or `subscription`.
    pub target: String,
    /// Requests.
    pub requests: u64,
    /// All tokens.
    pub tokens: u64,
    /// Estimated cost in USD.
    pub cost: f64,
}

/// One recent request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    /// When it started.
    pub at_ms: u64,
    /// The provider id or `subscription`.
    pub target: String,
    /// The model.
    pub model: String,
    /// The kind of task.
    pub kind: TaskKind,
    /// The chat's working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Its tokens.
    #[serde(flatten)]
    pub tokens: Tokens,
    /// Its estimated cost, when the model has a price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// The HTTP status.
    pub status: u16,
    /// How long it took.
    pub duration_ms: u64,
}

/// Everything the app shows for a period.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// The period's start.
    pub since_ms: u64,
    /// All requests of the period.
    pub totals: Row,
    /// By provider, costliest first.
    pub by_target: Vec<Group>,
    /// By model, costliest first.
    pub by_model: Vec<Group>,
    /// By kind of task, costliest first.
    pub by_kind: Vec<Group>,
    /// By chat, latest first, at most [`MAX_SESSIONS`].
    pub by_session: Vec<SessionGroup>,
    /// By hour and provider, oldest first.
    pub hourly: Vec<Bucket>,
    /// The latest requests, newest first, at most [`MAX_RECENT`].
    pub recent: Vec<Recent>,
    /// The subscriptions' limits now (not of the period); filled in by the daemon.
    #[serde(default)]
    pub limits: Limits,
}

fn sorted(map: BTreeMap<String, Row>) -> Vec<Group> {
    let mut v: Vec<Group> = map
        .into_iter()
        .map(|(key, row)| Group { key, row })
        .collect();
    v.sort_by(|a, b| {
        b.row
            .cost
            .total_cmp(&a.row.cost)
            .then(b.row.requests.cmp(&a.row.requests))
    });
    v
}

fn kind_name(k: TaskKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Reports the records at or after `since_ms`. `percent` gives each target's price as a
/// percentage of list price (100 for the subscription).
pub fn report<'a>(
    records: impl IntoIterator<Item = &'a Record>,
    since_ms: u64,
    percent: impl Fn(&str) -> u32,
) -> Report {
    let mut out = Report {
        since_ms,
        ..Report::default()
    };
    let mut by_target = BTreeMap::new();
    let mut by_model = BTreeMap::new();
    let mut by_kind = BTreeMap::new();
    let mut sessions: BTreeMap<String, SessionGroup> = BTreeMap::new();
    let mut hourly: BTreeMap<(u64, String), Bucket> = BTreeMap::new();
    let mut recent: Vec<&Record> = Vec::new();

    for r in records {
        if r.at_ms < since_ms {
            continue;
        }
        let usd = cost(&r.model, &r.tokens).map(|c| c * f64::from(percent(&r.target)) / 100.0);
        out.totals.add(r, usd);
        by_target
            .entry(r.target.clone())
            .or_insert_with(Row::default)
            .add(r, usd);
        by_model
            .entry(r.model.clone())
            .or_insert_with(Row::default)
            .add(r, usd);
        by_kind
            .entry(kind_name(r.kind))
            .or_insert_with(Row::default)
            .add(r, usd);
        if let Some(s) = &r.session {
            let g = sessions.entry(s.clone()).or_insert_with(|| SessionGroup {
                session: s.clone(),
                project: None,
                first_ms: r.at_ms,
                last_ms: r.at_ms,
                row: Row::default(),
            });
            g.first_ms = g.first_ms.min(r.at_ms);
            g.last_ms = g.last_ms.max(r.at_ms);
            if g.project.is_none() {
                g.project.clone_from(&r.project);
            }
            g.row.add(r, usd);
        }
        let hour = r.at_ms - r.at_ms % HOUR_MS;
        let b = hourly
            .entry((hour, r.target.clone()))
            .or_insert_with(|| Bucket {
                hour_ms: hour,
                target: r.target.clone(),
                requests: 0,
                tokens: 0,
                cost: 0.0,
            });
        b.requests += 1;
        b.tokens = b.tokens.saturating_add(r.tokens.total());
        b.cost += usd.unwrap_or(0.0);
        recent.push(r);
    }

    out.by_target = sorted(by_target);
    out.by_model = sorted(by_model);
    out.by_kind = sorted(by_kind);
    let mut sessions: Vec<SessionGroup> = sessions.into_values().collect();
    sessions.sort_by_key(|a| std::cmp::Reverse(a.last_ms));
    sessions.truncate(MAX_SESSIONS);
    out.by_session = sessions;
    out.hourly = hourly.into_values().collect();
    recent.sort_by_key(|a| std::cmp::Reverse(a.at_ms));
    out.recent = recent
        .into_iter()
        .take(MAX_RECENT)
        .map(|r| Recent {
            at_ms: r.at_ms,
            target: r.target.clone(),
            model: r.model.clone(),
            kind: r.kind,
            project: r.project.clone(),
            tokens: r.tokens,
            cost: cost(&r.model, &r.tokens).map(|c| c * f64::from(percent(&r.target)) / 100.0),
            status: r.status,
            duration_ms: r.duration_ms,
        })
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(at_ms: u64, target: &str, model: &str, session: Option<&str>, output: u64) -> Record {
        Record {
            at_ms,
            target: target.into(),
            model: model.into(),
            session: session.map(str::to_owned),
            project: Some("/p".into()),
            kind: TaskKind::Main,
            tokens: Tokens {
                output,
                ..Tokens::default()
            },
            status: 200,
            duration_ms: 1,
            stop_reason: None,
        }
    }

    #[test]
    fn groups_and_prices() {
        let records = vec![
            rec(10, "subscription", "claude-opus-5-5", Some("a"), 1_000_000),
            rec(
                HOUR_MS + 5,
                "relay",
                "claude-opus-5-5",
                Some("a"),
                1_000_000,
            ),
            rec(HOUR_MS + 6, "relay", "vendor/x", Some("b"), 10),
            rec(1, "relay", "claude-opus-5-5", None, 99),
        ];
        let r = report(&records, 5, |t| if t == "relay" { 50 } else { 100 });
        assert_eq!(r.totals.requests, 3);
        assert!((r.totals.cost - 30.0).abs() < 1e-9, "20 + 10");
        assert_eq!(r.totals.unpriced, 1);
        assert_eq!(r.by_target[0].key, "subscription");
        assert_eq!(r.by_session.len(), 2);
        assert_eq!(r.by_session[0].session, "b");
        assert_eq!(r.by_session[1].row.requests, 2);
        assert_eq!(r.by_session[1].project.as_deref(), Some("/p"));
        assert_eq!(r.hourly.len(), 2);
        assert_eq!(r.hourly[1].requests, 2);
        assert_eq!(r.recent[0].at_ms, HOUR_MS + 6);
        assert_eq!(r.by_kind[0].key, "main");
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), r);
    }
}
