//! Requests handed to another agent instead of their target (Antigravity in claumaleon): the
//! proxy turns them into one prompt, the [`Offloader`] decides whether and how it runs.

use claumaleon_usage::{TaskKind, Tokens};

/// The target name usage records of handed-over requests carry.
pub const OFFLOAD_TARGET: &str = "antigravity";

/// A task for the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffloadJob {
    /// [`TaskKind::Compact`], [`TaskKind::Advisor`] or [`TaskKind::Subagent`] (a read-only
    /// subagent, which always reads the project).
    pub kind: TaskKind,
    /// Claude Code's session.
    pub session: Option<String>,
    /// The project the system prompt names.
    pub project: Option<String>,
    /// The model Claude Code asked for (the advisor's model for consultations).
    pub model: Option<String>,
    /// Everything the agent gets.
    pub prompt: String,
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
}

/// Runs handed-over tasks: asks the user when it has to, runs the agent, keeps the history.
#[async_trait::async_trait]
pub trait Offloader: Send + Sync {
    /// The agent's answer, or `None` when the task was not handed over after all (refused,
    /// not approved in time, the agent failed): the proxy then sends the request the usual way.
    async fn offload(&self, job: OffloadJob) -> Option<OffloadAnswer>;
}

/// Hands nothing over.
pub struct NoOffload;

#[async_trait::async_trait]
impl Offloader for NoOffload {
    async fn offload(&self, _job: OffloadJob) -> Option<OffloadAnswer> {
        None
    }
}
