//! The subscriptions' limits: read in the background when asked for and stale, kept between
//! reads.
//!
//! The Claude subscription's come from the `anthropic-ratelimit-unified-*` headers the proxy
//! sees on subscription responses, and from Anthropic's usage endpoint read with the OAuth
//! token Claude Code last sent (the proxy keeps it in memory; while every request goes to a
//! provider the headers never come). Antigravity's come from `agy /usage`. The reading itself
//! is the binary's ([`LimitReader`]).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use claumaleon_proxy::Routing;
use claumaleon_secrets::Secret;
use claumaleon_usage::{Limit, Limits, Quota};

use crate::now_ms;

/// Limits younger than this are not read again.
pub const LIMITS_FRESH: Duration = Duration::from_secs(60);

/// After a failed read, the next waits this long.
pub const LIMITS_RETRY: Duration = Duration::from_secs(300);

/// How long a request waits for limits never read before; later ones answer at once with what
/// is known and read in the background.
pub const FIRST_READ_WAIT: Duration = Duration::from_secs(6);

/// Reads the limits; the binary implements it (network, `agy`).
#[async_trait::async_trait]
pub trait LimitReader: Send + Sync {
    /// The Claude subscription's limits, read with Claude Code's OAuth `token`.
    async fn claude(&self, token: Secret) -> Result<Vec<Limit>, String>;
    /// Antigravity's limits.
    async fn antigravity(&self) -> Result<Vec<Limit>, String>;
}

#[derive(Default)]
struct Source {
    quota: Quota,
    /// When the last read started.
    tried_ms: Option<u64>,
    reading: bool,
}

impl Source {
    fn due(&self, now: u64) -> bool {
        let wait = if self.quota.error.is_some() {
            LIMITS_RETRY
        } else {
            LIMITS_FRESH
        };
        !self.reading
            && self
                .tried_ms
                .is_none_or(|t| now.saturating_sub(t) >= wait.as_millis() as u64)
    }

    fn store(&mut self, read: Result<Vec<Limit>, String>, at_ms: u64) {
        self.reading = false;
        match read {
            Ok(limits) => {
                self.quota = Quota {
                    limits,
                    checked_ms: Some(at_ms),
                    error: None,
                };
            }
            Err(e) => self.quota.error = Some(e),
        }
    }
}

#[derive(Default)]
struct State {
    claude: Source,
    antigravity: Source,
}

/// The limits known so far and the reads under way. Cheap to clone.
#[derive(Clone)]
pub struct Quotas {
    routing: Arc<Routing>,
    reader: Arc<dyn LimitReader>,
    state: Arc<Mutex<State>>,
}

/// The headers' limits replace the read ones of the same group and window when newer.
fn merge(read: &Quota, seen: Option<(Vec<Limit>, u64)>) -> Quota {
    let Some((headers, at_ms)) = seen else {
        return read.clone();
    };
    if read.checked_ms.is_some_and(|t| t >= at_ms) {
        return read.clone();
    }
    let mut limits = headers;
    for l in &read.limits {
        if !limits
            .iter()
            .any(|h| h.group == l.group && h.window == l.window)
        {
            limits.push(l.clone());
        }
    }
    Quota {
        limits,
        checked_ms: Some(at_ms),
        error: None,
    }
}

impl Quotas {
    /// Limits read by `reader`, the Claude token and headers taken from `routing`.
    pub fn new(routing: Arc<Routing>, reader: Arc<dyn LimitReader>) -> Self {
        Self {
            routing,
            reader,
            state: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Starts reading Antigravity's limits when stale; the read to wait for when it is the
    /// first.
    fn start_antigravity(&self, s: &mut State, now: u64) -> Option<tokio::task::JoinHandle<()>> {
        if !s.antigravity.due(now) {
            return None;
        }
        let first = s.antigravity.tried_ms.is_none();
        s.antigravity.reading = true;
        s.antigravity.tried_ms = Some(now);
        let (me, reader) = (self.clone(), self.reader.clone());
        let task = tokio::spawn(async move {
            let read = reader.antigravity().await;
            me.lock().antigravity.store(read, now_ms());
        });
        first.then_some(task)
    }

    /// Antigravity's limits known now, read as [`Quotas::current`] reads them.
    pub async fn antigravity(&self) -> Quota {
        let wait = self.start_antigravity(&mut self.lock(), now_ms());
        if let Some(task) = wait {
            let _ = tokio::time::timeout(FIRST_READ_WAIT, task).await;
        }
        self.lock().antigravity.quota.clone()
    }

    /// What is known now. Starts reading whatever is stale; waits up to [`FIRST_READ_WAIT`]
    /// only for a source never read before.
    pub async fn current(&self) -> Limits {
        let now = now_ms();
        let token = self.routing.subscription_token();
        let mut waits = Vec::new();
        {
            let mut s = self.lock();
            if token.is_none() && s.claude.quota.checked_ms.is_none() {
                s.claude.quota.error =
                    Some("Claude Code has not sent a request since the proxy started".to_owned());
            }
            if let Some(token) = token
                && s.claude.due(now)
            {
                let first = s.claude.tried_ms.is_none();
                s.claude.reading = true;
                s.claude.tried_ms = Some(now);
                let (me, reader) = (self.clone(), self.reader.clone());
                let task = tokio::spawn(async move {
                    let read = reader.claude(token).await;
                    me.lock().claude.store(read, now_ms());
                });
                if first {
                    waits.push(task);
                }
            }
            waits.extend(self.start_antigravity(&mut s, now));
        }
        if !waits.is_empty() {
            let all = async {
                for t in waits {
                    let _ = t.await;
                }
            };
            let _ = tokio::time::timeout(FIRST_READ_WAIT, all).await;
        }
        let s = self.lock();
        Limits {
            claude: merge(&s.claude.quota, self.routing.subscription_limits()),
            antigravity: s.antigravity.quota.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use claumaleon_route::Config;
    use claumaleon_usage::{ALL_MODELS, Window};

    use super::*;

    struct Counting {
        claude: AtomicU32,
        agy: AtomicU32,
        fail: bool,
    }

    fn limit(group: &str, window: Window, used: f64) -> Limit {
        Limit {
            group: group.into(),
            window,
            used,
            resets_at_ms: None,
        }
    }

    #[async_trait::async_trait]
    impl LimitReader for Counting {
        async fn claude(&self, token: Secret) -> Result<Vec<Limit>, String> {
            assert_eq!(token.expose_str(), Some("sk-ant-oat01-x"));
            self.claude.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err("401".into());
            }
            Ok(vec![
                limit(ALL_MODELS, Window::FiveHours, 0.1),
                limit("Opus", Window::Week, 0.2),
            ])
        }
        async fn antigravity(&self) -> Result<Vec<Limit>, String> {
            self.agy.fetch_add(1, Ordering::SeqCst);
            Ok(vec![limit("Gemini Models", Window::FiveHours, 0.3)])
        }
    }

    fn quotas(fail: bool) -> (Quotas, Arc<Counting>, Arc<Routing>) {
        let routing = Arc::new(Routing::new(Config::default()));
        let reader = Arc::new(Counting {
            claude: AtomicU32::new(0),
            agy: AtomicU32::new(0),
            fail,
        });
        (
            Quotas::new(routing.clone(), reader.clone()),
            reader,
            routing,
        )
    }

    #[tokio::test]
    async fn the_claude_limits_need_a_token() {
        let (q, reader, _) = quotas(false);
        let l = q.current().await;
        assert!(l.claude.error.is_some());
        assert_eq!(reader.claude.load(Ordering::SeqCst), 0);
        assert_eq!(l.antigravity.limits.len(), 1);
        assert!(l.antigravity.checked_ms.is_some());
    }

    #[tokio::test]
    async fn reads_are_kept_until_stale() {
        let (q, reader, routing) = quotas(false);
        routing_token(&routing);
        let l = q.current().await;
        assert_eq!(l.claude.limits.len(), 2);
        assert_eq!(l.claude.error, None);
        q.current().await;
        assert_eq!(q.antigravity().await.limits.len(), 1);
        assert_eq!(reader.claude.load(Ordering::SeqCst), 1);
        assert_eq!(reader.agy.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn antigravity_alone_is_read_without_claude() {
        let (q, reader, routing) = quotas(false);
        routing_token(&routing);
        let quota = q.antigravity().await;
        assert_eq!(quota.limits.len(), 1);
        assert!(quota.checked_ms.is_some());
        assert_eq!(reader.claude.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn failures_are_reported_and_kept() {
        let (q, reader, routing) = quotas(true);
        routing_token(&routing);
        let l = q.current().await;
        assert_eq!(l.claude.error.as_deref(), Some("401"));
        q.current().await;
        assert_eq!(reader.claude.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn newer_headers_win() {
        let read = Quota {
            limits: vec![
                limit(ALL_MODELS, Window::FiveHours, 0.1),
                limit("Opus", Window::Week, 0.2),
            ],
            checked_ms: Some(10),
            error: None,
        };
        let seen = vec![limit(ALL_MODELS, Window::FiveHours, 0.5)];
        let m = merge(&read, Some((seen.clone(), 20)));
        assert_eq!(m.limits.len(), 2);
        assert_eq!(m.limits[0].used, 0.5);
        assert_eq!(m.checked_ms, Some(20));
        assert_eq!(merge(&read, Some((seen, 5))), read);
    }

    fn routing_token(routing: &Routing) {
        routing.saw_token("sk-ant-oat01-x");
    }
}
