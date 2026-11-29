//! The routing configuration: providers, the default target and per-model routes.
//!
//! A [`Config`] is only ever built through [`Config::parse`] or [`Config::validate`], so every
//! value that reaches the rewrite has passed the checks below: bounded sizes, provider ids that
//! exist, provider URLs that never carry a key over plain HTTP beyond the loopback interface.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The largest configuration file, in bytes.
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;
/// The most providers a configuration may hold.
pub const MAX_PROVIDERS: usize = 64;
/// The most per-model routes a configuration may hold.
pub const MAX_ROUTES: usize = 256;
/// The most model renames one provider may hold.
pub const MAX_MODEL_RENAMES: usize = 256;
/// The most entries of `drop_tools` or `drop_betas` of one provider.
pub const MAX_LIST: usize = 64;
/// The longest URL, model name, pattern or prefix, in bytes.
pub const MAX_TEXT: usize = 512;
/// The longest provider id, in bytes.
pub const MAX_PROVIDER_ID: usize = 32;

/// Why a configuration was refused. Messages name the offending field or id, never a key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The text is larger than [`MAX_CONFIG_BYTES`].
    #[error("configuration larger than {MAX_CONFIG_BYTES} bytes")]
    TooLarge,
    /// The text is not valid TOML of the expected shape.
    #[error("configuration does not parse: {0}")]
    Syntax(String),
    /// A provider id breaks [`ProviderId`]'s rules.
    #[error("invalid provider id")]
    InvalidProviderId,
    /// A target or route names a provider the configuration does not define.
    #[error("unknown provider {0}")]
    UnknownProvider(ProviderId),
    /// A provider URL is not an absolute `https` URL (or `http` on loopback) without query.
    #[error("provider {0}: invalid url")]
    InvalidUrl(ProviderId),
    /// A model name, pattern or prefix is empty, too long or holds forbidden characters.
    #[error("invalid text in {0}")]
    InvalidText(&'static str),
    /// A list or map is over its limit.
    #[error("too many entries in {0}")]
    TooMany(&'static str),
}

/// A provider id: 1 to [`MAX_PROVIDER_ID`] bytes of `[a-z0-9-]`, starting with a letter or digit,
/// never `subscription` (the name of the built-in target).
///
/// The id doubles as the name of the provider's key in the secret store, so there is exactly one
/// spelling per provider.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProviderId(String);

impl ProviderId {
    /// Checks and wraps `value`.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let ok = !value.is_empty()
            && value.len() <= MAX_PROVIDER_ID
            && value != Target::SUBSCRIPTION
            && value.as_bytes()[0].is_ascii_alphanumeric()
            && value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(Self(value.to_owned()))
        } else {
            Err(ConfigError::InvalidProviderId)
        }
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProviderId {
    type Error = ConfigError;
    fn try_from(value: String) -> Result<Self, ConfigError> {
        Self::parse(&value)
    }
}

impl std::str::FromStr for ProviderId {
    type Err = ConfigError;
    fn from_str(value: &str) -> Result<Self, ConfigError> {
        Self::parse(value)
    }
}

impl From<ProviderId> for String {
    fn from(id: ProviderId) -> String {
        id.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// Where an inference request goes.
///
/// Written as the string `subscription` or a provider id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Target {
    /// Untouched, to Anthropic on the subscription Claude Code is signed in with.
    Subscription,
    /// Re-signed with the provider's key and sent to the provider.
    Provider(ProviderId),
}

impl Target {
    /// The spelling of [`Target::Subscription`].
    pub const SUBSCRIPTION: &'static str = "subscription";

    /// Parses `subscription` or a provider id.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        if value == Self::SUBSCRIPTION {
            Ok(Self::Subscription)
        } else {
            ProviderId::parse(value).map(Self::Provider)
        }
    }

    /// The provider this target names, if any.
    pub fn provider(&self) -> Option<&ProviderId> {
        match self {
            Self::Subscription => None,
            Self::Provider(id) => Some(id),
        }
    }
}

impl TryFrom<String> for Target {
    type Error = ConfigError;
    fn try_from(value: String) -> Result<Self, ConfigError> {
        Self::parse(&value)
    }
}

impl std::str::FromStr for Target {
    type Err = ConfigError;
    fn from_str(value: &str) -> Result<Self, ConfigError> {
        Self::parse(value)
    }
}

impl From<Target> for String {
    fn from(t: Target) -> String {
        match t {
            Target::Subscription => Target::SUBSCRIPTION.to_owned(),
            Target::Provider(id) => id.0,
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Subscription => f.write_str(Self::SUBSCRIPTION),
            Self::Provider(id) => f.write_str(id.as_str()),
        }
    }
}

/// How a provider expects its API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthScheme {
    /// `Authorization: Bearer <key>`.
    #[serde(rename = "bearer")]
    Bearer,
    /// `x-api-key: <key>`, as the Anthropic API does.
    #[serde(rename = "x-api-key")]
    XApiKey,
}

/// A provider speaking the Anthropic Messages API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// Base URL; the request path is appended to it. `https`, or `http` only on loopback.
    pub url: String,
    /// How the key is sent.
    pub auth: AuthScheme,
    /// Model renames applied to the request body: Claude Code's name → the provider's name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
    /// Tool type prefixes the provider cannot serve; such tools and their history blocks are
    /// removed from the request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop_tools: Vec<String>,
    /// `anthropic-beta` token prefixes removed before the request reaches the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop_betas: Vec<String>,
    /// What happens to Anthropic's server-side advisor tool on the way to this provider.
    #[serde(default, skip_serializing_if = "AdvisorMode::is_pass")]
    pub advisor: AdvisorMode,
    /// The provider's price as a percentage of Anthropic's list price, for cost estimates.
    #[serde(default = "full_price", skip_serializing_if = "is_full_price")]
    pub price_percent: u32,
}

/// The highest [`Provider::price_percent`].
pub const MAX_PRICE_PERCENT: u32 = 1000;

fn full_price() -> u32 {
    100
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if signature
fn is_full_price(p: &u32) -> bool {
    *p == 100
}

/// What the proxy does with the advisor tool (`advisor_20260301`) for a provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvisorMode {
    /// Sent as is: the provider runs the advisor itself.
    #[default]
    Pass,
    /// The proxy runs the advisor: the provider sees an ordinary tool, the proxy answers its
    /// calls with another model and Claude Code sees Anthropic's advisor blocks.
    Emulate,
    /// The tool, its history blocks and its beta are removed.
    Drop,
}

impl AdvisorMode {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if signature
    fn is_pass(&self) -> bool {
        *self == Self::Pass
    }
}

/// A model name pattern: an exact name, or a prefix followed by one trailing `*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModelPattern(String);

impl ModelPattern {
    /// Checks and wraps `value`: model-name characters, at most one `*`, only at the end.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let body = value.strip_suffix('*').unwrap_or(value);
        if !body.contains('*') && (body.is_empty() || check_text(body).is_ok()) && !value.is_empty()
        {
            Ok(Self(value.to_owned()))
        } else {
            Err(ConfigError::InvalidText("model pattern"))
        }
    }

    /// Whether `model` matches: equal to an exact pattern, or starting with a prefix pattern.
    pub fn matches(&self, model: &str) -> bool {
        match self.0.strip_suffix('*') {
            Some(prefix) => model.starts_with(prefix),
            None => model == self.0,
        }
    }

    /// The pattern as written.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ModelPattern {
    type Error = ConfigError;
    fn try_from(value: String) -> Result<Self, ConfigError> {
        Self::parse(&value)
    }
}

impl From<ModelPattern> for String {
    fn from(p: ModelPattern) -> String {
        p.0
    }
}

/// Sends requests for matching models to a target other than the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    /// Which models this route takes.
    pub model: ModelPattern,
    /// Where they go.
    pub target: Target,
}

/// The whole routing configuration.
///
/// Requests go to the first route whose pattern matches the request's model, else to
/// `default`. Providers are kept in id order, so serialization is deterministic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where requests go when no route matches.
    #[serde(default = "subscription")]
    pub default: Target,
    /// Per-model routes, tried in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    /// Providers by id.
    #[serde(default)]
    pub providers: BTreeMap<ProviderId, Provider>,
    /// Which tasks go to Antigravity instead.
    #[serde(default, skip_serializing_if = "Antigravity::is_off")]
    pub antigravity: Antigravity,
}

/// Tasks handed to Antigravity (through its `agy acp` agent) instead of the request's target.
///
/// Every handed-over request waits for the user's approval in the app unless `auto_approve`
/// is set; a refused, expired or failed one goes to its usual target as if nothing happened.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Antigravity {
    /// Claude Code's conversation compaction.
    pub compact: bool,
    /// Consultations of the advisor tool (emulated for the subscription too).
    pub advisor: bool,
    /// Claude Code's Explore subagents (read-only searches): the agent reads the project
    /// itself and its report becomes the subagent's answer. Always with the project's files,
    /// never changing them.
    pub explore: bool,
    /// Claude Code's Plan subagents (read-only, they design an implementation plan), as
    /// `explore`.
    pub plan: bool,
    /// Claude Code's background requests it knows the answer format of: session titles and
    /// names, tool-call labels and the recap shown on coming back
    /// ([`crate::offload::Helper`]). Never asked about; an answer not in the expected format
    /// sends the request the usual way.
    pub utility: bool,
    /// Claude Code's general-purpose subagents (they change files and run commands): the agent
    /// reads with its own tools and changes files or runs commands only through Claude Code's
    /// own tools ([`crate::offload::claude_tools`]), which Claude Code runs with its
    /// permission rules, hooks and checkpoints. With the Explore models.
    pub general: bool,
    /// Give Explore and Plan subagents Claude Code's own tools too, the same way.
    pub claude_tools: bool,
    /// Run handed-over requests without asking.
    pub auto_approve: bool,
    /// Sign the agent in with the stored Gemini API key instead of the Google account it is
    /// signed in with.
    pub api_key: bool,
    /// Let the agent read the project's files (Claude Code's working directory) to check
    /// facts the transcript leaves out; never to change them or run commands.
    pub project_files: bool,
    /// More directories the agent may read (only read) whenever it reads files: absolute
    /// paths the user picked, [`check_read_dir`]. A directory that does not exist then, `/` or
    /// the home directory itself is skipped.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_dirs: Vec<String>,
    /// Whether the agent may also read `/tmp` and Claude Code's own folders (its transcripts
    /// and memory, plans, skills, …: [`CLAUDE_READ_DIRS`]) whenever it reads files; on when
    /// unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_dirs: Option<bool>,
    /// Whether the agent may run shell commands that only read (`git log`, `git diff`,
    /// `grep`, `find`, …), sandboxed, whenever it reads files; on when unset. Commands that
    /// write, or that ask to leave the sandbox, are always refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_commands: Option<bool>,
    /// The model compaction prefers (Antigravity's `model` session option, or a `…-latest`
    /// alias, see [`crate::models`]); [`DEFAULT_COMPACT`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_model: Option<String>,
    /// The thinking level for compaction (the `thought_level` session option).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_thought_level: Option<String>,
    /// The model advisor consultations prefer; [`DEFAULT_ADVISOR`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_model: Option<String>,
    /// The thinking level for advisor consultations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_thought_level: Option<String>,
    /// The model Explore subagents prefer; [`DEFAULT_EXPLORE`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_model: Option<String>,
    /// The thinking level for Explore subagents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_thought_level: Option<String>,
    /// The model Plan subagents prefer; [`DEFAULT_PLAN`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_model: Option<String>,
    /// The thinking level for Plan subagents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_thought_level: Option<String>,
    /// The model background requests prefer; [`DEFAULT_UTILITY`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utility_model: Option<String>,
    /// The thinking level for background requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utility_thought_level: Option<String>,
    /// The model compaction falls back to when the preferred one's limits run low;
    /// [`DEFAULT_COMPACT_FALLBACK`] when unset, [`NO_FALLBACK`] for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_fallback_model: Option<String>,
    /// The thinking level for compaction's fallback model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_fallback_thought_level: Option<String>,
    /// The model advisor consultations fall back to; [`DEFAULT_ADVISOR_FALLBACK`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_fallback_model: Option<String>,
    /// The thinking level for the advisor's fallback model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_fallback_thought_level: Option<String>,
    /// The model Explore subagents fall back to; [`DEFAULT_EXPLORE_FALLBACK`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_fallback_model: Option<String>,
    /// The thinking level for Explore subagents' fallback model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explore_fallback_thought_level: Option<String>,
    /// The model Plan subagents fall back to; [`DEFAULT_PLAN_FALLBACK`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_fallback_model: Option<String>,
    /// The thinking level for Plan subagents' fallback model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_fallback_thought_level: Option<String>,
    /// The model background requests fall back to; [`DEFAULT_UTILITY_FALLBACK`] when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utility_fallback_model: Option<String>,
    /// The thinking level for background requests' fallback model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utility_fallback_thought_level: Option<String>,
    /// A model is passed over while less than this percentage of its Antigravity limits is
    /// left, in the five-hour or the weekly window; [`DEFAULT_MIN_LEFT`] when unset, `0` to
    /// use the models until Antigravity refuses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_left: Option<u8>,
    /// Read for configurations written by 0.1.1 (one model for both tasks), then folded into
    /// the per-task settings by [`Config::parse`]; never written.
    #[serde(skip_serializing)]
    pub model: Option<String>,
    /// As `model`.
    #[serde(skip_serializing)]
    pub thought_level: Option<String>,
}

/// The model and thinking level Antigravity uses for one kind of task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskModel {
    /// A model of the agent, or a `…-latest` alias.
    pub model: String,
    /// A thinking level of the agent.
    pub thought_level: String,
}

/// Compaction's default: the latest Claude Opus (Antigravity's own limits, which cost the user
/// nothing else), thinking little (a summary needs speed more than deliberation, and Claude
/// Code waits for it).
pub const DEFAULT_COMPACT: (&str, &str) = ("claude-opus-latest", "low");

/// Advisor consultations' default: the latest Claude Opus, thinking hard.
pub const DEFAULT_ADVISOR: (&str, &str) = ("claude-opus-latest", "high");

/// Explore subagents' default: the latest Claude Opus, thinking hard (it searches the code
/// on its own and its report is all Claude Code gets).
pub const DEFAULT_EXPLORE: (&str, &str) = ("claude-opus-latest", "high");

/// Plan subagents' default: the latest Claude Opus, thinking hard.
pub const DEFAULT_PLAN: (&str, &str) = ("claude-opus-latest", "high");

/// Background requests' default: the latest Claude Opus, thinking little (a title or a label
/// needs no deliberation).
pub const DEFAULT_UTILITY: (&str, &str) = ("claude-opus-latest", "low");

/// Compaction's default fallback: the latest Gemini Neon (a separate Antigravity limit).
pub const DEFAULT_COMPACT_FALLBACK: (&str, &str) = ("gemini-neon-latest", "low");

/// Advisor consultations' default fallback: the latest Gemini Neon, thinking hard.
pub const DEFAULT_ADVISOR_FALLBACK: (&str, &str) = ("gemini-neon-latest", "high");

/// Explore subagents' default fallback: the latest Gemini Neon, thinking hard.
pub const DEFAULT_EXPLORE_FALLBACK: (&str, &str) = ("gemini-neon-latest", "high");

/// Plan subagents' default fallback: the latest Gemini Neon, thinking hard.
pub const DEFAULT_PLAN_FALLBACK: (&str, &str) = ("gemini-neon-latest", "high");

/// Background requests' default fallback: the latest Gemini Neon, thinking little.
pub const DEFAULT_UTILITY_FALLBACK: (&str, &str) = ("gemini-neon-latest", "low");

/// The fallback model that means no fallback.
pub const NO_FALLBACK: &str = "none";

/// The default for [`Antigravity::min_left`], in percent.
pub const DEFAULT_MIN_LEFT: u8 = 15;

fn task(model: &Option<String>, level: &Option<String>, default: (&str, &str)) -> TaskModel {
    TaskModel {
        model: model.clone().unwrap_or_else(|| default.0.to_owned()),
        thought_level: level.clone().unwrap_or_else(|| default.1.to_owned()),
    }
}

fn chain(
    preferred: TaskModel,
    model: &Option<String>,
    level: &Option<String>,
    default: (&str, &str),
) -> Vec<TaskModel> {
    let fallback = task(model, level, default);
    if fallback.model == NO_FALLBACK || fallback == preferred {
        vec![preferred]
    } else {
        vec![preferred, fallback]
    }
}

/// The longest directory path in [`Antigravity::read_dirs`], in bytes.
pub const MAX_READ_DIR: usize = 1024;

/// The directories Claude Code works with besides the project, relative to the home directory
/// ([`Antigravity::claude_dirs`]): its transcripts, tool results and auto memory, plans,
/// skills, plugins, agents, commands, to-dos and pasted files. Not `~/.claude` as a whole:
/// its settings, shell snapshots and session environments may hold secrets.
pub const CLAUDE_READ_DIRS: &[&str] = &[
    ".claude/projects",
    ".claude/plans",
    ".claude/skills",
    ".claude/plugins",
    ".claude/agents",
    ".claude/commands",
    ".claude/todos",
    ".claude/uploads",
];

/// The system directories read with [`Antigravity::claude_dirs`]: `/tmp` (on macOS
/// `/private/tmp`), where Claude Code keeps its scratchpad and big tool outputs.
pub const SYSTEM_READ_DIRS: &[&str] = &["/private/tmp"];

/// Whether `dir` may be one of [`Antigravity::read_dirs`]: an absolute path of at most
/// [`MAX_READ_DIR`] bytes without control characters, `.` or `..` parts, other than `/`.
pub fn check_read_dir(dir: &str) -> Result<(), ConfigError> {
    let bad = || ConfigError::InvalidText("read_dirs");
    if dir.len() > MAX_READ_DIR || !dir.starts_with('/') || dir.chars().any(char::is_control) {
        return Err(bad());
    }
    let parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(bad());
    }
    Ok(())
}

impl Antigravity {
    /// Whether nothing is handed over and nothing is set.
    pub fn is_off(&self) -> bool {
        *self == Self::default()
    }

    /// Whether `/tmp` and Claude Code's folders are read too ([`Self::claude_dirs`]).
    pub fn claude_dirs(&self) -> bool {
        self.claude_dirs.unwrap_or(true)
    }

    /// Whether read-only commands run ([`Self::read_commands`]).
    pub fn read_commands(&self) -> bool {
        self.read_commands.unwrap_or(true)
    }

    /// Every directory the agent may read besides the task's own, `home` being the user's
    /// home directory: [`SYSTEM_READ_DIRS`] and [`CLAUDE_READ_DIRS`] with [`Self::claude_dirs`],
    /// then [`Self::read_dirs`], without repeats. Whether they exist is the caller's to check.
    pub fn extra_read_dirs(&self, home: Option<&str>) -> Vec<String> {
        let mut dirs: Vec<String> = Vec::new();
        if self.claude_dirs() {
            dirs.extend(SYSTEM_READ_DIRS.iter().map(|d| (*d).to_owned()));
            if let Some(home) = home.filter(|h| h.starts_with('/')) {
                let home = home.trim_end_matches('/');
                dirs.extend(CLAUDE_READ_DIRS.iter().map(|d| format!("{home}/{d}")));
            }
        }
        for d in &self.read_dirs {
            let d = d.trim_end_matches('/');
            if !d.is_empty() && !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_owned());
            }
        }
        dirs
    }

    /// The share of a model's limits that must be left for it to be used, as a fraction.
    pub fn min_left_fraction(&self) -> f64 {
        f64::from(self.min_left.unwrap_or(DEFAULT_MIN_LEFT).min(100)) / 100.0
    }

    /// Compaction's models in order of preference: the preferred one, then the fallback.
    pub fn compact_chain(&self) -> Vec<TaskModel> {
        chain(
            self.compact_task(),
            &self.compact_fallback_model,
            &self.compact_fallback_thought_level,
            DEFAULT_COMPACT_FALLBACK,
        )
    }

    /// Advisor consultations' models in order of preference.
    pub fn advisor_chain(&self) -> Vec<TaskModel> {
        chain(
            self.advisor_task(),
            &self.advisor_fallback_model,
            &self.advisor_fallback_thought_level,
            DEFAULT_ADVISOR_FALLBACK,
        )
    }

    /// Plan subagents' models in order of preference.
    pub fn plan_chain(&self) -> Vec<TaskModel> {
        chain(
            self.plan_task(),
            &self.plan_fallback_model,
            &self.plan_fallback_thought_level,
            DEFAULT_PLAN_FALLBACK,
        )
    }

    /// Background requests' models in order of preference.
    pub fn utility_chain(&self) -> Vec<TaskModel> {
        chain(
            self.utility_task(),
            &self.utility_fallback_model,
            &self.utility_fallback_thought_level,
            DEFAULT_UTILITY_FALLBACK,
        )
    }

    /// Explore subagents' models in order of preference.
    pub fn explore_chain(&self) -> Vec<TaskModel> {
        chain(
            self.explore_task(),
            &self.explore_fallback_model,
            &self.explore_fallback_thought_level,
            DEFAULT_EXPLORE_FALLBACK,
        )
    }

    /// The preferred model and thinking level for compaction.
    pub fn compact_task(&self) -> TaskModel {
        task(
            &self.compact_model,
            &self.compact_thought_level,
            DEFAULT_COMPACT,
        )
    }

    /// The preferred model and thinking level for advisor consultations.
    pub fn advisor_task(&self) -> TaskModel {
        task(
            &self.advisor_model,
            &self.advisor_thought_level,
            DEFAULT_ADVISOR,
        )
    }

    /// The preferred model and thinking level for Plan subagents.
    pub fn plan_task(&self) -> TaskModel {
        task(&self.plan_model, &self.plan_thought_level, DEFAULT_PLAN)
    }

    /// The preferred model and thinking level for background requests.
    pub fn utility_task(&self) -> TaskModel {
        task(
            &self.utility_model,
            &self.utility_thought_level,
            DEFAULT_UTILITY,
        )
    }

    /// The preferred model and thinking level for Explore subagents.
    pub fn explore_task(&self) -> TaskModel {
        task(
            &self.explore_model,
            &self.explore_thought_level,
            DEFAULT_EXPLORE,
        )
    }

    /// Folds 0.1.1's single `model` and `thought_level` into both tasks where they are unset.
    fn fold_legacy(&mut self) {
        if let Some(m) = self.model.take() {
            self.compact_model.get_or_insert_with(|| m.clone());
            self.advisor_model.get_or_insert(m);
        }
        if let Some(l) = self.thought_level.take() {
            self.compact_thought_level.get_or_insert_with(|| l.clone());
            self.advisor_thought_level.get_or_insert(l);
        }
    }
}

fn subscription() -> Target {
    Target::Subscription
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default: Target::Subscription,
            routes: Vec::new(),
            providers: BTreeMap::new(),
            antigravity: Antigravity::default(),
        }
    }
}

impl Config {
    /// Parses and validates a TOML configuration.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        if text.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge);
        }
        let mut config: Config =
            toml::from_str(text).map_err(|e| ConfigError::Syntax(e.message().to_owned()))?;
        config.antigravity.fold_legacy();
        config.validate()?;
        Ok(config)
    }

    /// The configuration as TOML; [`Config::parse`] reads it back to an equal value.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Checks every limit and reference. A configuration that passes is safe to route with.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.providers.len() > MAX_PROVIDERS {
            return Err(ConfigError::TooMany("providers"));
        }
        if self.routes.len() > MAX_ROUTES {
            return Err(ConfigError::TooMany("routes"));
        }
        for (id, p) in &self.providers {
            check_url(&p.url).map_err(|()| ConfigError::InvalidUrl(id.clone()))?;
            if p.models.len() > MAX_MODEL_RENAMES {
                return Err(ConfigError::TooMany("models"));
            }
            for (from, to) in &p.models {
                check_text(from).map_err(|()| ConfigError::InvalidText("models"))?;
                check_text(to).map_err(|()| ConfigError::InvalidText("models"))?;
            }
            if p.price_percent > MAX_PRICE_PERCENT {
                return Err(ConfigError::InvalidText("price_percent"));
            }
            for (name, list) in [("drop_tools", &p.drop_tools), ("drop_betas", &p.drop_betas)] {
                if list.len() > MAX_LIST {
                    return Err(ConfigError::TooMany(name));
                }
                for prefix in list {
                    check_text(prefix).map_err(|()| ConfigError::InvalidText(name))?;
                }
            }
        }
        let a = &self.antigravity;
        for value in [
            &a.compact_model,
            &a.compact_thought_level,
            &a.advisor_model,
            &a.advisor_thought_level,
            &a.explore_model,
            &a.explore_thought_level,
            &a.compact_fallback_model,
            &a.compact_fallback_thought_level,
            &a.advisor_fallback_model,
            &a.advisor_fallback_thought_level,
            &a.explore_fallback_model,
            &a.explore_fallback_thought_level,
            &a.plan_model,
            &a.plan_thought_level,
            &a.plan_fallback_model,
            &a.plan_fallback_thought_level,
            &a.utility_model,
            &a.utility_thought_level,
            &a.utility_fallback_model,
            &a.utility_fallback_thought_level,
            &a.model,
            &a.thought_level,
        ]
        .into_iter()
        .flatten()
        {
            check_text(value).map_err(|()| ConfigError::InvalidText("antigravity"))?;
        }
        if a.read_dirs.len() > MAX_LIST {
            return Err(ConfigError::TooMany("read_dirs"));
        }
        for dir in &a.read_dirs {
            check_read_dir(dir)?;
        }
        if a.min_left.is_some_and(|m| m > 100) {
            return Err(ConfigError::InvalidText("min_left"));
        }
        for target in std::iter::once(&self.default).chain(self.routes.iter().map(|r| &r.target)) {
            if let Some(id) = target.provider()
                && !self.providers.contains_key(id)
            {
                return Err(ConfigError::UnknownProvider(id.clone()));
            }
        }
        Ok(())
    }

    /// Whether `id` is the default target or the target of a route.
    pub fn uses(&self, id: &ProviderId) -> bool {
        std::iter::once(&self.default)
            .chain(self.routes.iter().map(|r| &r.target))
            .any(|t| t.provider() == Some(id))
    }
}

/// 1 to [`MAX_TEXT`] bytes of visible ASCII.
fn check_text(value: &str) -> Result<(), ()> {
    let ok =
        !value.is_empty() && value.len() <= MAX_TEXT && value.bytes().all(|b| b.is_ascii_graphic());
    if ok { Ok(()) } else { Err(()) }
}

/// An absolute URL with a host, no query, fragment or user info; `https`, or `http` only when the
/// host is a loopback name, so a key never crosses a network in clear text.
fn check_url(url: &str) -> Result<(), ()> {
    check_text(url)?;
    let uri: http::Uri = url.parse().map_err(|_| ())?;
    let host = uri.host().ok_or(())?;
    let authority = uri.authority().ok_or(())?;
    if authority.as_str().contains('@') || uri.query().is_some() || url.contains('#') {
        return Err(());
    }
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    match uri.scheme_str() {
        Some("https") => Ok(()),
        Some("http") if loopback => Ok(()),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const SAMPLE: &str = r#"
default = "relay"

[[routes]]
model = "claude-haiku-*"
target = "subscription"

[providers.relay]
url = "https://relay.example.com"
auth = "bearer"
drop_tools = ["advisor_"]
drop_betas = ["advisor-tool-"]

[providers.relay.models]
"claude-opus-5-5" = "vendor/opus"

[providers.direct]
url = "https://api.example.net/anthropic"
auth = "x-api-key"
"#;

    #[test]
    fn parses_and_round_trips() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(
            c.default,
            Target::Provider(ProviderId::parse("relay").unwrap())
        );
        assert_eq!(c.providers.len(), 2);
        assert_eq!(Config::parse(&c.to_toml()).unwrap(), c);
    }

    #[test]
    fn antigravity_settings_round_trip_and_are_checked() {
        let c = Config::parse(
            "[antigravity]\ncompact = true\nauto_approve = true\nadvisor_model = \"gemini-carbon-latest\"\n",
        )
        .unwrap();
        assert!(c.antigravity.compact && c.antigravity.auto_approve && !c.antigravity.advisor);
        assert_eq!(
            c.antigravity.compact_task(),
            TaskModel {
                model: "claude-opus-latest".into(),
                thought_level: "low".into()
            }
        );
        assert_eq!(c.antigravity.advisor_task().model, "gemini-carbon-latest");
        assert_eq!(c.antigravity.advisor_task().thought_level, "high");
        assert!(!c.antigravity.explore);
        assert_eq!(
            c.antigravity.explore_task(),
            TaskModel {
                model: "claude-opus-latest".into(),
                thought_level: "high".into()
            }
        );
        assert_eq!(Config::parse(&c.to_toml()).unwrap(), c);

        // Opus first, then Gemini; a fallback equal to the preferred model is not repeated.
        let names = |chain: Vec<TaskModel>| -> Vec<String> {
            chain
                .into_iter()
                .map(|t| format!("{}-{}", t.model, t.thought_level))
                .collect()
        };
        assert_eq!(
            names(c.antigravity.compact_chain()),
            ["claude-opus-latest-low", "gemini-neon-latest-low"]
        );
        assert_eq!(
            names(c.antigravity.explore_chain()),
            ["claude-opus-latest-high", "gemini-neon-latest-high"]
        );
        assert_eq!(c.antigravity.min_left_fraction(), 0.15);
        let set = Config::parse(
            "[antigravity]\nadvisor_model = \"gemini-neon-latest\"\nexplore_fallback_model = \"none\"\ncompact_fallback_model = \"gemini-3.8-flash\"\ncompact_fallback_thought_level = \"medium\"\nmin_left = 0\n",
        )
        .unwrap();
        assert_eq!(
            names(set.antigravity.advisor_chain()),
            ["gemini-neon-latest-high"]
        );
        assert_eq!(
            names(set.antigravity.explore_chain()),
            ["claude-opus-latest-high"]
        );
        assert_eq!(
            names(set.antigravity.compact_chain()),
            ["claude-opus-latest-low", "gemini-3.8-flash-medium"]
        );
        assert_eq!(set.antigravity.min_left_fraction(), 0.0);

        // Plan and background requests are separate tasks with their own chains.
        let split = Config::parse(
            "[antigravity]\nexplore = true\nplan = true\nutility = true\nplan_fallback_model = \"none\"\nutility_model = \"gemini-3.8-flash\"\n",
        )
        .unwrap();
        let a = &split.antigravity;
        assert!(a.explore && a.plan && a.utility && !a.compact);
        assert_eq!(names(a.plan_chain()), ["claude-opus-latest-high"]);
        assert_eq!(
            names(a.utility_chain()),
            ["gemini-3.8-flash-low", "gemini-neon-latest-low"]
        );
        assert_eq!(Config::parse(&split.to_toml()).unwrap(), split);
        assert_eq!(
            names(c.antigravity.utility_chain()),
            ["claude-opus-latest-low", "gemini-neon-latest-low"]
        );
        assert_eq!(
            Config::parse("[antigravity]\nplan_model = \"a b\"\n"),
            Err(ConfigError::InvalidText("antigravity"))
        );
        assert_eq!(Config::parse(&set.to_toml()).unwrap(), set);
        assert_eq!(
            Config::parse("[antigravity]\nmin_left = 101\n"),
            Err(ConfigError::InvalidText("min_left"))
        );

        // 0.1.1 wrote one model for both tasks.
        let old = Config::parse(
            "[antigravity]\ncompact = true\nmodel = \"gemini-3.8-flash\"\nthought_level = \"medium\"\n",
        )
        .unwrap();
        assert_eq!(old.antigravity.compact_task().model, "gemini-3.8-flash");
        assert_eq!(old.antigravity.advisor_task().thought_level, "medium");
        assert!(old.antigravity.model.is_none() && !old.to_toml().contains("\nmodel"));
        assert_eq!(Config::parse(&old.to_toml()).unwrap(), old);
        assert!(!Config::default().to_toml().contains("antigravity"));
        assert_eq!(
            Config::parse("[antigravity]\ncompact_model = \"two words\"\n"),
            Err(ConfigError::InvalidText("antigravity"))
        );
        assert!(Config::parse("[antigravity]\nunknown = 1\n").is_err());
    }

    #[test]
    fn read_dirs_are_checked_and_claude_dirs_on_by_default() {
        let c = Config::parse(
            "[antigravity]\nread_dirs = [\"/Users/me/notes/\", \"/Users/me/Мои файлы\"]\n",
        )
        .unwrap();
        let a = &c.antigravity;
        assert!(a.claude_dirs());
        assert!(a.read_commands());
        let no = Config::parse("[antigravity]\nread_commands = false\n").unwrap();
        assert!(!no.antigravity.read_commands());
        assert_eq!(
            Config::parse(&no.to_toml()).unwrap().antigravity,
            no.antigravity
        );
        let dirs = a.extra_read_dirs(Some("/Users/me"));
        assert_eq!(dirs[0], "/private/tmp");
        assert!(dirs.contains(&"/Users/me/.claude/projects".to_owned()));
        assert!(
            !dirs.contains(&"/Users/me/.claude".to_owned()),
            "never its settings"
        );
        assert_eq!(
            &dirs[dirs.len() - 2..],
            ["/Users/me/notes", "/Users/me/Мои файлы"]
        );
        let off =
            Config::parse("[antigravity]\nclaude_dirs = false\nread_dirs = [\"/private/tmp\"]\n")
                .unwrap();
        assert_eq!(
            off.antigravity.extra_read_dirs(Some("/Users/me")),
            ["/private/tmp"]
        );
        assert!(off.antigravity.extra_read_dirs(None).len() == 1);
        let back = Config::parse(&c.to_toml()).unwrap();
        assert_eq!(back.antigravity, c.antigravity);
        for bad in ["relative", "/", "//", "/a/../b", "/a/./b", "/a\nb"] {
            let text = format!("[antigravity]\nread_dirs = [{bad:?}]\n");
            assert!(Config::parse(&text).is_err(), "{bad}");
        }
        let many = vec!["\"/a\""; MAX_LIST + 1].join(",");
        assert!(Config::parse(&format!("[antigravity]\nread_dirs = [{many}]\n")).is_err());
    }

    #[test]
    fn empty_text_is_the_subscription() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn refuses_unknown_targets() {
        assert_eq!(
            Config::parse("default = \"ghost\""),
            Err(ConfigError::UnknownProvider(
                ProviderId::parse("ghost").unwrap()
            ))
        );
        let text = "[[routes]]\nmodel = \"x\"\ntarget = \"ghost\"\n";
        assert!(matches!(
            Config::parse(text),
            Err(ConfigError::UnknownProvider(_))
        ));
    }

    #[test]
    fn refuses_unknown_fields() {
        assert!(matches!(
            Config::parse("defualt = \"subscription\""),
            Err(ConfigError::Syntax(_))
        ));
    }

    #[test]
    fn provider_ids() {
        for ok in ["a", "relay-2", "0x"] {
            assert!(ProviderId::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "subscription",
            "-a",
            "A",
            "a_b",
            "a/b",
            "a b",
            &"a".repeat(33),
        ] {
            assert!(ProviderId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_never_travel_in_clear_text() {
        for bad in [
            "http://relay.example.com",
            "ftp://relay.example.com",
            "relay.example.com",
            "https://user:pw@relay.example.com",
            "https://relay.example.com/?a=b",
            "https://relay.example.com/#x",
            "/v1",
        ] {
            assert_eq!(check_url(bad), Err(()), "{bad}");
        }
        for ok in [
            "https://relay.example.com",
            "https://relay.example.com:8443/base",
            "http://127.0.0.1:9000",
            "http://localhost:9000",
            "http://[::1]:9000",
        ] {
            assert_eq!(check_url(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn model_patterns() {
        let p = ModelPattern::parse("claude-haiku-*").unwrap();
        assert!(p.matches("claude-haiku-5-5"));
        assert!(!p.matches("claude-sonnet-5-5"));
        let exact = ModelPattern::parse("claude-opus-5").unwrap();
        assert!(exact.matches("claude-opus-5"));
        assert!(!exact.matches("claude-opus-5-5"));
        assert!(ModelPattern::parse("*").unwrap().matches("anything"));
        for bad in ["", "a*b", "**", "a b"] {
            assert!(ModelPattern::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn limits_hold() {
        let mut text = String::new();
        for i in 0..=MAX_PROVIDERS {
            text.push_str(&format!(
                "[providers.p{i}]\nurl = \"https://x.example\"\nauth = \"bearer\"\n"
            ));
        }
        assert_eq!(Config::parse(&text), Err(ConfigError::TooMany("providers")));
        assert_eq!(
            Config::parse(&" ".repeat(MAX_CONFIG_BYTES + 1)),
            Err(ConfigError::TooLarge)
        );
        let list = vec!["\"a\""; MAX_LIST + 1].join(",");
        let text = format!(
            "[providers.p]\nurl = \"https://x.example\"\nauth = \"bearer\"\ndrop_tools = [{list}]\n"
        );
        assert_eq!(
            Config::parse(&text),
            Err(ConfigError::TooMany("drop_tools"))
        );
        let text =
            "[providers.p]\nurl = \"https://x.example\"\nauth = \"bearer\"\ndrop_betas = [\"\"]\n";
        assert_eq!(
            Config::parse(text),
            Err(ConfigError::InvalidText("drop_betas"))
        );
    }

    #[test]
    fn uses_sees_default_and_routes() {
        let c = Config::parse(SAMPLE).unwrap();
        assert!(c.uses(&ProviderId::parse("relay").unwrap()));
        assert!(!c.uses(&ProviderId::parse("direct").unwrap()));
    }

    proptest! {
        #[test]
        fn parse_never_panics(text in ".{0,400}") {
            let _ = Config::parse(&text);
        }

        #[test]
        fn accepted_configs_round_trip(id in "[a-z0-9][a-z0-9-]{0,20}", model in "[a-z0-9.-]{1,30}") {
            prop_assume!(id != Target::SUBSCRIPTION);
            let text = format!(
                "default = \"{id}\"\n[[routes]]\nmodel = \"{model}*\"\ntarget = \"subscription\"\n\
                 [providers.{id}]\nurl = \"https://x.example\"\nauth = \"x-api-key\"\n"
            );
            let c = Config::parse(&text).unwrap();
            prop_assert_eq!(Config::parse(&c.to_toml()).unwrap(), c);
        }
    }
}
