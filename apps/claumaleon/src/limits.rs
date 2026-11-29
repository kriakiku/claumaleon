//! Reads the subscriptions' limits: Anthropic's usage endpoint for the Claude subscription,
//! `agy -p /usage` for Antigravity.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use claumaleon_daemon::LimitReader;
use claumaleon_proxy::Routing;
use claumaleon_secrets::Secret;
use claumaleon_usage::{Limit, MAX_LIMITS_BYTES, antigravity_limits, claude_limits_from_usage};
use tokio::process::Command;

use crate::agent::find_agy;

/// The endpoint Claude Code's `/usage` reads, on the host the proxy already serves.
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// The beta Anthropic's OAuth endpoints expect.
const OAUTH_BETA: &str = "oauth-2025-04-20";

/// How long one read may take.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Reads the limits over the network and through `agy`.
pub struct Reader {
    client: reqwest::Client,
    routing: Arc<Routing>,
}

impl Reader {
    pub fn new(routing: Arc<Routing>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            // Straight out, never through a proxy from the environment (which may be ours).
            .no_proxy()
            .timeout(READ_TIMEOUT)
            .user_agent(concat!("claumaleon/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { client, routing })
    }
}

#[async_trait::async_trait]
impl LimitReader for Reader {
    async fn claude(&self, token: Secret) -> Result<Vec<Limit>, String> {
        let token = token.expose_str().ok_or("the token is not text")?;
        let res = self
            .client
            .get(CLAUDE_USAGE_URL)
            .bearer_auth(token)
            .header("anthropic-beta", OAUTH_BETA)
            .header("content-type", "application/json")
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "Anthropic did not answer in time".to_owned()
                } else {
                    "Anthropic could not be reached".to_owned()
                }
            })?;
        match res.status().as_u16() {
            200 => {}
            401 | 403 => {
                return Err(
                    "Claude Code's sign-in has expired; it is renewed with its next \
                            request"
                        .to_owned(),
                );
            }
            429 => return Err("Anthropic asked to read the limits less often".to_owned()),
            s => return Err(format!("Anthropic answered {s}")),
        }
        if res
            .content_length()
            .is_some_and(|n| n > MAX_LIMITS_BYTES as u64)
        {
            return Err("Anthropic's answer is too large".to_owned());
        }
        let body = res
            .bytes()
            .await
            .map_err(|_| "Anthropic's answer broke off".to_owned())?;
        claude_limits_from_usage(&body)
            .ok_or_else(|| "Anthropic's answer is not readable".to_owned())
    }

    async fn antigravity(&self) -> Result<Vec<Limit>, String> {
        if self.routing.current().antigravity.api_key {
            return Err(
                "Antigravity runs on a Gemini API key, which has no plan limits".to_owned(),
            );
        }
        let path = find_agy()
            .ok_or("agy not found: install Gemini.app (it bundles the Antigravity CLI)")?;
        let run = Command::new(&path)
            .args(["-p", "/usage", "--output-format", "json"])
            .env_remove("GEMINI_API_KEY")
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(READ_TIMEOUT, run)
            .await
            .map_err(|_| "agy did not answer in time".to_owned())?
            .map_err(|e| format!("cannot start {}: {e}", path.display()))?;
        if !out.status.success() {
            return Err("agy /usage failed; is Antigravity signed in?".to_owned());
        }
        antigravity_limits(&out.stdout).ok_or_else(|| {
            "agy /usage answered without limits; is Antigravity signed in?".to_owned()
        })
    }
}
