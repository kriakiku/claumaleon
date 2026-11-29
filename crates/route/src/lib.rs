//! Routing configuration and the pure rewrite of Claude Code requests.
//!
//! Claude Code stays signed in to the subscription. This crate decides, per
//! request to `api.anthropic.com`, whether it goes on untouched or is re-signed
//! with a provider's API key and sent to that provider, and computes exactly
//! what is sent. It holds no I/O, no clock and no randomness: the proxy feeds it
//! headers and bytes and applies the result.

pub mod advisor;
mod beta;
mod config;
pub mod message;
pub mod models;
pub mod offload;
mod rewrite;
pub mod sse;

pub use beta::{
    MESSAGE_THREADS_BETA, filter_betas, is_claude_code_beta, is_threaded, threads_refusal,
};
pub use config::{
    AdvisorMode, Antigravity, AuthScheme, CLAUDE_READ_DIRS, Config, ConfigError, DEFAULT_ADVISOR,
    DEFAULT_ADVISOR_FALLBACK, DEFAULT_COMPACT, DEFAULT_COMPACT_FALLBACK, DEFAULT_EXPLORE,
    DEFAULT_EXPLORE_FALLBACK, DEFAULT_MIN_LEFT, DEFAULT_PLAN, DEFAULT_PLAN_FALLBACK,
    DEFAULT_UTILITY, DEFAULT_UTILITY_FALLBACK, MAX_CONFIG_BYTES, MAX_LIST, MAX_MODEL_RENAMES,
    MAX_PRICE_PERCENT, MAX_PROVIDER_ID, MAX_PROVIDERS, MAX_READ_DIR, MAX_ROUTES, MAX_TEXT,
    ModelPattern, NO_FALLBACK, Provider, ProviderId, Route, SYSTEM_READ_DIRS, Target, TaskModel,
    check_read_dir,
};
pub use rewrite::{
    ANTHROPIC_HOST, Credential, MAX_BODY_BYTES, RouteError, Routed, credential, emulate_advisor,
    is_inference, request_model, resolve, route, strip_client_betas, subscription_token,
};
