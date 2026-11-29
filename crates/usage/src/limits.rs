//! Subscription limits: how much of the Claude subscription's and Antigravity's 5-hour and
//! weekly windows is used.
//!
//! Three sources, all parsed here without I/O:
//! - the `anthropic-ratelimit-unified-*` headers Anthropic puts on subscription responses
//!   ([`claude_limits_from_headers`]);
//! - Anthropic's `GET /api/oauth/usage`, the endpoint Claude Code's `/usage` reads
//!   ([`claude_limits_from_usage`]);
//! - `agy -p /usage --output-format json` ([`antigravity_limits`]).

use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The largest usage answer read (Anthropic's endpoint, `agy`'s output).
pub const MAX_LIMITS_BYTES: usize = 256 * 1024;

/// The most limits kept from one answer.
pub const MAX_LIMITS: usize = 16;

/// The longest group name kept, in bytes.
pub const MAX_GROUP: usize = 64;

/// The group of the Claude subscription's limits that count every model.
pub const ALL_MODELS: &str = "All models";

/// How long a limit's window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Window {
    /// Five hours.
    #[serde(rename = "5h")]
    FiveHours,
    /// Seven days.
    #[serde(rename = "week")]
    Week,
}

/// One limit: a window over a group of models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// The models it counts ([`ALL_MODELS`], `Opus`, `Gemini Models`, …).
    pub group: String,
    /// Its window.
    pub window: Window,
    /// The fraction used: 0 untouched, 1 exhausted (more once over).
    pub used: f64,
    /// When the window starts over, milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
}

/// What is known about one service's limits.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    /// Its limits, as last read.
    #[serde(default)]
    pub limits: Vec<Limit>,
    /// When they were read, milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_ms: Option<u64>,
    /// Why the last attempt to read them failed, or why they cannot be read yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The limits of the Claude subscription and of Antigravity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// The Claude subscription Claude Code is signed in with.
    #[serde(default)]
    pub claude: Quota,
    /// Antigravity's account.
    #[serde(default)]
    pub antigravity: Quota,
}

fn group(name: &str) -> String {
    let mut end = name.len().min(MAX_GROUP);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].trim().to_owned()
}

fn fraction(v: f64) -> Option<f64> {
    (v.is_finite() && v >= 0.0).then_some(v.min(100.0))
}

/// The limits in the `anthropic-ratelimit-unified-{5h,7d}-{utilization,reset}` headers
/// (utilization a fraction, reset in seconds since the Unix epoch); empty when there are none.
pub fn claude_limits_from_headers(headers: &HeaderMap) -> Vec<Limit> {
    let get = |name: &str| {
        headers
            .get(format!("anthropic-ratelimit-unified-{name}"))
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    [("5h", Window::FiveHours), ("7d", Window::Week)]
        .into_iter()
        .filter_map(|(id, window)| {
            let used = fraction(get(&format!("{id}-utilization"))?.parse().ok()?)?;
            let resets_at_ms = get(&format!("{id}-reset"))
                .and_then(|s| s.parse::<u64>().ok())
                .and_then(|s| s.checked_mul(1000));
            Some(Limit {
                group: ALL_MODELS.to_owned(),
                window,
                used,
                resets_at_ms,
            })
        })
        .collect()
}

/// The limits in an answer of Anthropic's `GET /api/oauth/usage`: `five_hour`, `seven_day`,
/// `seven_day_opus` and `seven_day_sonnet`, each `null` or `{utilization, resets_at}` with
/// utilization in percent and an ISO 8601 reset. `None` when the answer is not such an object.
pub fn claude_limits_from_usage(body: &[u8]) -> Option<Vec<Limit>> {
    if body.len() > MAX_LIMITS_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(body).ok()?;
    let root = v.get("rate_limits").filter(|r| r.is_object()).unwrap_or(&v);
    root.as_object()?;
    let rows = [
        ("five_hour", ALL_MODELS, Window::FiveHours),
        ("seven_day", ALL_MODELS, Window::Week),
        ("seven_day_opus", "Opus", Window::Week),
        ("seven_day_sonnet", "Sonnet", Window::Week),
    ];
    Some(
        rows.into_iter()
            .filter_map(|(key, name, window)| {
                let row = root.get(key)?;
                let used = fraction(row.get("utilization")?.as_f64()? / 100.0)?;
                Some(Limit {
                    group: name.to_owned(),
                    window,
                    used,
                    resets_at_ms: row
                        .get("resets_at")
                        .and_then(Value::as_str)
                        .and_then(time_ms),
                })
            })
            .collect(),
    )
}

/// The limits in `agy -p /usage --output-format json`: `command.data.groups[]`, each with a
/// `name` and `buckets[]` of `{window: "5h"|"weekly", remaining_fraction, reset_time}`.
/// `None` when the output has no groups.
pub fn antigravity_limits(output: &[u8]) -> Option<Vec<Limit>> {
    if output.len() > MAX_LIMITS_BYTES {
        return None;
    }
    let v: Value = serde_json::from_slice(output).ok()?;
    let groups = v.pointer("/command/data/groups")?.as_array()?;
    let mut out = Vec::new();
    for g in groups {
        let name = group(g.get("name").and_then(Value::as_str).unwrap_or("Models"));
        for b in g
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let window = match b.get("window").and_then(Value::as_str) {
                Some("5h") => Window::FiveHours,
                Some("weekly" | "7d") => Window::Week,
                _ => continue,
            };
            let Some(left) = b.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let Some(used) = fraction(1.0 - left.clamp(0.0, 1.0)) else {
                continue;
            };
            if out.len() < MAX_LIMITS {
                out.push(Limit {
                    group: name.clone(),
                    window,
                    used,
                    resets_at_ms: b
                        .get("reset_time")
                        .and_then(Value::as_str)
                        .and_then(time_ms),
                });
            }
        }
    }
    Some(out)
}

/// Days from 1970-01-01 to the civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn digits(s: &str) -> Option<i64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Milliseconds since the Unix epoch of an RFC 3339 time (`2026-12-06T14:48:30Z`, with or
/// without fractions, `Z` or a `±hh:mm` offset); `None` for anything else or before 1970.
pub fn time_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if !s.is_ascii() || s.len() < 20 || s.len() > 40 {
        return None;
    }
    let (date, rest) = s.split_at(10);
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let mut parts = date.split('-');
    let (y, m, d) = (
        digits(parts.next()?)?,
        digits(parts.next()?)?,
        digits(parts.next()?)?,
    );
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (clock, offset_s) = if let Some(c) = rest.strip_suffix(['Z', 'z']) {
        (c, 0)
    } else {
        let at = rest.len().checked_sub(6)?;
        let (c, o) = rest.split_at(at);
        let sign = match o.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (oh, om) = o[1..].split_once(':')?;
        let (oh, om) = (digits(oh)?, digits(om)?);
        if oh > 23 || om > 59 {
            return None;
        }
        (c, sign * (oh * 3600 + om * 60))
    };
    let (hms, frac) = match clock.split_once('.') {
        Some((_, "")) => return None,
        Some((hms, frac)) => (hms, frac),
        None => (clock, ""),
    };
    let mut t = hms.split(':');
    let (h, mi, sec) = (digits(t.next()?)?, digits(t.next()?)?, digits(t.next()?)?);
    if t.next().is_some() || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let ms = if frac.is_empty() {
        0
    } else {
        let f = digits(frac)?;
        let n = u32::try_from(frac.len()).ok()?;
        if n > 9 {
            return None;
        }
        f * 1000 / 10_i64.pow(n)
    };
    let secs = days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60 + sec - offset_s;
    u64::try_from(secs.checked_mul(1000)?.checked_add(ms)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use proptest::prelude::*;

    #[test]
    fn times() {
        assert_eq!(time_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(time_ms("2026-12-06T14:48:30Z"), Some(1_796_568_510_000));
        assert_eq!(time_ms("2026-12-06T14:48:30.250Z"), Some(1_796_568_510_250));
        assert_eq!(
            time_ms("2026-12-06T16:48:30+02:00"),
            Some(1_796_568_510_000)
        );
        assert_eq!(
            time_ms("2026-12-06T14:48:30.123456+00:00"),
            Some(1_796_568_510_123)
        );
        assert_eq!(time_ms("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
        for bad in [
            "",
            "2026-12-06",
            "2026-13-06T14:48:30Z",
            "2026-12-06T24:48:30Z",
            "2026-12-06T14:48:30",
            "1969-12-31T23:59:59Z",
            "2026-12-06T14:48:30.Z",
            "2026-12-06T14:48:30+2:00",
        ] {
            assert_eq!(time_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn headers() {
        let mut h = HeaderMap::new();
        assert!(claude_limits_from_headers(&h).is_empty());
        h.insert(
            "anthropic-ratelimit-unified-5h-utilization",
            HeaderValue::from_static("0.42"),
        );
        h.insert(
            "anthropic-ratelimit-unified-5h-reset",
            HeaderValue::from_static("1796568510"),
        );
        h.insert(
            "anthropic-ratelimit-unified-7d-utilization",
            HeaderValue::from_static("nan"),
        );
        assert_eq!(
            claude_limits_from_headers(&h),
            vec![Limit {
                group: ALL_MODELS.to_owned(),
                window: Window::FiveHours,
                used: 0.42,
                resets_at_ms: Some(1_796_568_510_000),
            }]
        );
    }

    #[test]
    fn oauth_usage() {
        let body = br#"{"five_hour":{"utilization":12.0,"resets_at":"2026-11-29T19:00:00.000Z"},
            "seven_day":{"utilization":55,"resets_at":null},"seven_day_opus":null,
            "seven_day_sonnet":{"utilization":3,"resets_at":"2026-12-02T10:00:00Z"},
            "extra_usage":{"is_enabled":false}}"#;
        let l = claude_limits_from_usage(body).unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!((l[0].window, l[0].used), (Window::FiveHours, 0.12));
        assert!(l[0].resets_at_ms.is_some());
        assert_eq!(
            (l[1].group.as_str(), l[1].window, l[1].used),
            (ALL_MODELS, Window::Week, 0.55)
        );
        assert_eq!(l[1].resets_at_ms, None);
        assert_eq!(l[2].group, "Sonnet");
        let wrapped = br#"{"rate_limits":{"five_hour":{"utilization":1,"resets_at":null}}}"#;
        assert_eq!(claude_limits_from_usage(wrapped).unwrap().len(), 1);
        assert_eq!(claude_limits_from_usage(b"[]"), None);
        assert_eq!(claude_limits_from_usage(b"{}"), Some(vec![]));
    }

    #[test]
    fn agy_usage() {
        let out = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
              {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.99,"reset_time":"2026-12-06T14:48:30Z"},
              {"id":"gemini-5h","window":"5h","remaining_fraction":0.75,"reset_time":"2026-11-29T19:48:30Z"}]},
            {"name":"Claude and GPT models","buckets":[
              {"id":"3p-5h","window":"5h","remaining_fraction":1.5},
              {"id":"odd","window":"daily","remaining_fraction":0.5}]}]}}}"#;
        let l = antigravity_limits(out).unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].group, "Gemini Models");
        assert_eq!(l[0].window, Window::Week);
        assert!((l[0].used - 0.01).abs() < 1e-9);
        assert_eq!(l[0].resets_at_ms, Some(1_796_568_510_000));
        assert_eq!((l[1].window, l[1].used), (Window::FiveHours, 0.25));
        assert_eq!(
            (l[2].group.as_str(), l[2].used),
            ("Claude and GPT models", 0.0)
        );
        assert_eq!(antigravity_limits(br#"{"status":"SUCCESS"}"#), None);
    }

    proptest! {
        #[test]
        fn never_panics(body in proptest::collection::vec(any::<u8>(), 0..512), s in ".{0,48}") {
            let _ = claude_limits_from_usage(&body);
            let _ = antigravity_limits(&body);
            let _ = time_ms(&s);
        }
    }
}
