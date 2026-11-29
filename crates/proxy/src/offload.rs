//! Requests handed to another agent instead of their target (Antigravity in claumaleon): the
//! proxy turns them into one prompt, the [`Offloader`] decides whether and how it runs.
//!
//! A subagent may also get Claude Code's own tools ([`OffloadJob::tools`]): an answer that
//! calls them ([`OffloadAnswer::calls`]) goes back to Claude Code as `tool_use`, and Claude
//! Code's next request, bringing the results, continues the same task
//! ([`Offloader::resume`]).

use claumaleon_route::offload::{AnswerFormat, ClaudeTool, ToolResult, ToolUse};
use claumaleon_usage::{TaskKind, Tokens};

/// The target name usage records of handed-over requests carry.
pub const OFFLOAD_TARGET: &str = "antigravity";

/// A task for the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffloadJob {
    /// [`TaskKind::Compact`], [`TaskKind::Advisor`], [`TaskKind::Subagent`] (a read-only
    /// subagent, which always reads the project) or [`TaskKind::Utility`] (one of Claude
    /// Code's background requests, `claumaleon_route::offload::Helper`).
    pub kind: TaskKind,
    /// Which one: `Explore` or `Plan` for subagents, the helper's name (`title`, `label`, …)
    /// for background requests.
    pub agent: Option<String>,
    /// What the answer must look like ([`claumaleon_route::offload::check_answer`]), for
    /// background requests; the answer given back is the checked one.
    pub format: Option<AnswerFormat>,
    /// Claude Code's session.
    pub session: Option<String>,
    /// The project the system prompt names.
    pub project: Option<String>,
    /// The directory the whole conversation worked in (`claumaleon_usage::RequestInfo`'s
    /// `workspace`): what compaction and the advisor may read, as the chat may have moved
    /// between checkouts since it started.
    pub workspace: Option<String>,
    /// The model Claude Code asked for (the advisor's model for consultations).
    pub model: Option<String>,
    /// Everything the agent gets.
    pub prompt: String,
    /// Claude Code's tools the agent may call through Claude Code; none for most tasks.
    pub tools: Vec<ClaudeTool>,
}

/// The agent's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffloadAnswer {
    /// Its text.
    pub text: String,
    /// The agent's model.
    pub model: String,
    /// Token counts.
    pub tokens: Tokens,
    /// Claude Code's tools the agent calls: the answer is then not the last; Claude Code
    /// runs them and [`Offloader::resume`] goes on with their results.
    pub calls: Vec<ToolUse>,
}

/// Runs handed-over tasks: asks the user when it has to, runs the agent, keeps the history.
#[async_trait::async_trait]
pub trait Offloader: Send + Sync {
    /// The agent's answer, or `None` when the task was not handed over after all (refused,
    /// not approved in time, the agent failed): the proxy then sends the request the usual way.
    async fn offload(&self, job: OffloadJob) -> Option<OffloadAnswer>;

    /// Goes on with the task whose calls `results` answer: its next answer, or `None` when no
    /// such task waits (it ended, timed out, the daemon restarted), and the request goes the
    /// usual way.
    async fn resume(&self, results: Vec<ToolResult>) -> Option<OffloadAnswer> {
        let _ = results;
        None
    }
}

/// Hands nothing over.
pub struct NoOffload;

#[async_trait::async_trait]
impl Offloader for NoOffload {
    async fn offload(&self, _job: OffloadJob) -> Option<OffloadAnswer> {
        None
    }
}
