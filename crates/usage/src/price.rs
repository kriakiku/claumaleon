//! List prices, USD per million tokens: Anthropic's (claude.com/pricing, November 2026) and
//! the Gemini API's for the models Antigravity offers (ai.google.dev/gemini-api/docs/pricing,
//! November 2026; the regular prices, not the introductory ones that end on 1 December 2026
//! and 1 January 2027). Gemini caches implicitly: no write price, so writes cost as input.

use crate::Tokens;

/// The price of one model, USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// Uncached input.
    pub input: f64,
    /// Writes to the 5-minute cache.
    pub write_5m: f64,
    /// Writes to the 1-hour cache.
    pub write_1h: f64,
    /// Cache reads.
    pub read: f64,
    /// Output.
    pub output: f64,
}

const fn r(input: f64, write_5m: f64, write_1h: f64, read: f64, output: f64) -> Rate {
    Rate {
        input,
        write_5m,
        write_1h,
        read,
        output,
    }
}

/// Model id prefixes and their rates; the longest matching prefix wins. Versions are written
/// with dashes (`gemini-3-8-flash`): names are matched after [`canonical`].
const TABLE: &[(&str, Rate)] = &[
    ("claude-fable-5-2", r(8.0, 10.0, 16.0, 0.20, 40.0)),
    ("claude-mythos-5-2", r(8.0, 10.0, 16.0, 0.20, 40.0)),
    ("claude-fable-5-1", r(10.0, 12.5, 20.0, 0.25, 50.0)),
    ("claude-mythos-5-1", r(10.0, 12.5, 20.0, 0.25, 50.0)),
    ("claude-fable-5", r(10.0, 12.5, 20.0, 1.0, 50.0)),
    ("claude-mythos-5", r(10.0, 12.5, 20.0, 1.0, 50.0)),
    ("claude-mythos-preview", r(10.0, 12.5, 20.0, 1.0, 50.0)),
    ("claude-opus-5-5", r(4.0, 5.0, 8.0, 0.20, 20.0)),
    ("claude-opus-5", r(5.0, 6.25, 10.0, 0.50, 25.0)),
    ("claude-opus-4-8", r(5.0, 6.25, 10.0, 0.50, 25.0)),
    ("claude-opus-4-7", r(5.0, 6.25, 10.0, 0.50, 25.0)),
    ("claude-opus-4-6", r(5.0, 6.25, 10.0, 0.50, 25.0)),
    ("claude-opus-4-5", r(5.0, 6.25, 10.0, 0.50, 25.0)),
    ("claude-opus-4", r(15.0, 18.75, 30.0, 1.50, 75.0)),
    ("claude-sonnet-5-5", r(2.0, 2.5, 4.0, 0.10, 10.0)),
    ("claude-sonnet-5", r(2.0, 2.5, 4.0, 0.20, 10.0)),
    ("claude-sonnet-4", r(3.0, 3.75, 6.0, 0.30, 15.0)),
    ("claude-haiku-4-5", r(1.0, 1.25, 2.0, 0.10, 5.0)),
    ("claude-3-5-haiku", r(0.8, 1.0, 1.6, 0.08, 4.0)),
    ("gemini-4-carbon", r(4.0, 4.0, 4.0, 0.20, 20.0)),
    ("gemini-4-argon", r(4.0, 4.0, 4.0, 0.20, 20.0)),
    ("gemini-4-neon", r(3.0, 3.0, 3.0, 0.15, 15.0)),
    ("gemini-4-hydrogen", r(1.5, 1.5, 1.5, 0.075, 7.5)),
    ("gemini-3-8-flash", r(1.5, 1.5, 1.5, 0.15, 7.5)),
];

/// Haiku 5.5 is priced by prompt size: up to this many prompt tokens, and above.
const HAIKU_5_5_TIER: u64 = 100_000;
const HAIKU_5_5_SMALL: Rate = r(0.10, 0.125, 0.20, 0.01, 0.50);
const HAIKU_5_5_LARGE: Rate = r(0.50, 0.625, 1.0, 0.05, 2.50);

/// The list price of `model` for a prompt of `prompt_tokens`; `None` for models not in the
/// table (a provider's own names, unknown models). Router-style names of Anthropic's models
/// are understood too: `anthropic/claude-opus-5.5` is `claude-opus-5-5`.
pub fn rate(model: &str, prompt_tokens: u64) -> Option<Rate> {
    let model = canonical(model);
    let model = model.as_str();
    if model.starts_with("claude-haiku-5-5") {
        return Some(if prompt_tokens > HAIKU_5_5_TIER {
            HAIKU_5_5_LARGE
        } else {
            HAIKU_5_5_SMALL
        });
    }
    TABLE
        .iter()
        .filter(|(prefix, _)| {
            model.starts_with(prefix)
                && model[prefix.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric())
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, rate)| *rate)
}

/// `model` without an `anthropic/` prefix and with dots between digits as dashes.
fn canonical(model: &str) -> String {
    let model = model.trim();
    let model = model.strip_prefix("anthropic/").unwrap_or(model);
    let chars: Vec<char> = model.chars().collect();
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let between_digits = i > 0
                && chars[i - 1].is_ascii_digit()
                && chars.get(i + 1).is_some_and(char::is_ascii_digit);
            if c == '.' && between_digits { '-' } else { c }
        })
        .collect()
}

/// What `tokens` cost on `model` at list price, in USD.
#[allow(clippy::cast_precision_loss)] // token counts stay far below 2^52
pub fn cost(model: &str, tokens: &Tokens) -> Option<f64> {
    let r = rate(model, tokens.prompt())?;
    let usd = (tokens.input as f64 * r.input
        + tokens.cache_write_5m as f64 * r.write_5m
        + tokens.cache_write_1h as f64 * r.write_1h
        + tokens.cache_read as f64 * r.read
        + tokens.output as f64 * r.output)
        / 1_000_000.0;
    Some(usd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_prefix_on_a_name_boundary() {
        assert_eq!(rate("claude-opus-5-5", 0).unwrap().input, 4.0);
        assert_eq!(rate("claude-opus-5", 0).unwrap().input, 5.0);
        assert_eq!(rate("claude-opus-5-20261101", 0).unwrap().input, 5.0);
        assert_eq!(rate("claude-opus-4-1-20250805", 0).unwrap().input, 15.0);
        assert_eq!(rate("claude-opus-4-8[1m]", 0).unwrap().input, 5.0);
        assert_eq!(rate("claude-sonnet-4-6", 0).unwrap().output, 15.0);
        assert!(rate("claude-opus-55", 0).is_none());
        assert!(rate("vendor/opus", 0).is_none());
        assert!(rate("openai/claude-opus-5-5", 0).is_none());
    }

    #[test]
    fn gemini() {
        // Antigravity names carry the thinking level.
        assert_eq!(rate("gemini-4-neon-high", 0).unwrap().output, 15.0);
        assert_eq!(rate("gemini-4-neon", 0).unwrap().read, 0.15);
        assert_eq!(rate("gemini-3.8-flash-low", 0).unwrap().input, 1.5);
        assert!(rate("gemini-4-neonx", 0).is_none());
    }

    #[test]
    fn router_names() {
        assert_eq!(rate("anthropic/claude-opus-5.5", 0).unwrap().input, 4.0);
        assert_eq!(rate("anthropic/claude-sonnet-4.6", 0).unwrap().output, 15.0);
        assert_eq!(rate("claude-opus-4.8", 0).unwrap().input, 5.0);
        assert_eq!(
            rate("anthropic/claude-haiku-5.5", 1).unwrap(),
            HAIKU_5_5_SMALL
        );
    }

    #[test]
    fn haiku_5_5_tiers() {
        assert_eq!(rate("claude-haiku-5-5", 100_000).unwrap().input, 0.10);
        assert_eq!(rate("claude-haiku-5-5", 100_001).unwrap().input, 0.50);
    }

    #[test]
    fn costs() {
        let t = Tokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
            cache_read: 1_000_000,
        };
        let c = cost("claude-sonnet-4-6", &t).unwrap();
        assert!((c - (3.0 + 15.0 + 3.75 + 6.0 + 0.30)).abs() < 1e-9);
        assert_eq!(cost("unknown", &t), None);
    }
}
