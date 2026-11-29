//! The `anthropic-beta` header: a comma-separated list of feature tokens.

use serde_json::Value;

/// The beta of Anthropic's Message Threads: a request with `"thread": {"type": "continue",
/// "previous_message_id": …}` carries only the new messages (often no system prompt or tools)
/// and Anthropic adds the rest it kept. Nothing else keeps that history.
pub const MESSAGE_THREADS_BETA: &str = "message-threads-2026-08-12";

/// Whether a Messages request (parsed) uses a Message Thread (`create` or `continue`).
pub fn is_threaded(request: &Value) -> bool {
    request.get("thread").is_some_and(Value::is_object)
}

/// The error message that makes Claude Code stop threading for the session and send the
/// request again whole: it drops the beta when a 400 names it next to `anthropic-beta`.
pub fn threads_refusal() -> String {
    format!(
        "anthropic-beta {MESSAGE_THREADS_BETA} is not supported here: claumaleon sends this \
         chat to a provider or Antigravity, which need the whole conversation in each request"
    )
}

/// Whether `token` is the `claude-code-<digits>` beta that tells the API the
/// request came from Claude Code.
pub fn is_claude_code_beta(token: &str) -> bool {
    token
        .strip_prefix("claude-code-")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Joins every `anthropic-beta` value into one list without the tokens for
/// which `drop` returns true.
///
/// Tokens are trimmed, empty ones are skipped, the order of the rest is kept.
/// Returns `None` when nothing is left, meaning the header must be removed.
pub fn filter_betas<'a>(
    values: impl IntoIterator<Item = &'a str>,
    drop: impl Fn(&str) -> bool,
) -> Option<String> {
    let kept: Vec<&str> = values
        .into_iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|t| !t.is_empty() && !drop(t))
        .collect();
    (!kept.is_empty()).then(|| kept.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads() {
        use serde_json::json;
        assert!(is_threaded(
            &json!({"thread": {"type": "continue", "previous_message_id": "m"}})
        ));
        assert!(is_threaded(&json!({"thread": {"type": "create"}})));
        assert!(!is_threaded(&json!({"thread": null})));
        assert!(!is_threaded(&json!({"messages": []})));
        let m = threads_refusal();
        assert!(m.contains(MESSAGE_THREADS_BETA) && m.contains("anthropic-beta"));
    }
    use proptest::prelude::*;

    #[test]
    fn claude_code_beta_needs_digits() {
        assert!(is_claude_code_beta("claude-code-20250219"));
        assert!(!is_claude_code_beta("claude-code-"));
        assert!(!is_claude_code_beta("claude-code-2025x"));
        assert!(!is_claude_code_beta("xclaude-code-20250219"));
        assert!(!is_claude_code_beta("interleaved-thinking-2025-05-14"));
    }

    #[test]
    fn filters_across_repeated_headers() {
        let out = filter_betas(
            ["claude-code-20250219, a-1", " ,b-2", "oauth-2025-04-20"],
            |t| is_claude_code_beta(t) || t.starts_with("oauth-"),
        );
        assert_eq!(out.as_deref(), Some("a-1,b-2"));
    }

    #[test]
    fn nothing_left_removes_the_header() {
        assert_eq!(filter_betas(["claude-code-1"], is_claude_code_beta), None);
        assert_eq!(filter_betas([" , "], |_| false), None);
    }

    proptest! {
        #[test]
        fn output_never_holds_a_dropped_or_empty_token(values in proptest::collection::vec(".{0,40}", 0..6)) {
            let out = filter_betas(values.iter().map(String::as_str), is_claude_code_beta);
            if let Some(out) = out {
                for t in out.split(',') {
                    prop_assert!(!t.is_empty());
                    prop_assert!(!is_claude_code_beta(t.trim()));
                }
            }
        }
    }
}
