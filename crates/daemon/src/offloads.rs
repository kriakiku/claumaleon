//! Requests handed to Antigravity: the approval queue, the runs and their history.
//!
//! Every task the proxy hands over becomes an [`OffloadEntry`]. Unless the settings approve
//! automatically, it waits up to [`APPROVAL_TIMEOUT`] for the user to approve or refuse it in
//! the app; then the [`Agent`] runs it (at most [`MAX_RUNNING`] at once, each within
//! [`RUN_TIMEOUT`]). Refused, expired and failed tasks give `None`, so the proxy sends the
//! request the usual way. The history keeps the latest [`MAX_ENTRIES`] entries with a preview
//! of the prompt and the answer, and for the latest [`MAX_TRACED`] how the agent went about
//! it ([`Step`]s, followed while it runs), in a file private to the user.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use claumaleon_control::{
    AgentState, AntigravityReport, Approval, OffloadEntry, OffloadState, Step,
};
use claumaleon_proxy::{OffloadAnswer, OffloadJob, Offloader, Routing};
use claumaleon_route::{Antigravity, TaskModel};
use claumaleon_secrets::SecretName;
use claumaleon_usage::{TaskKind, Tokens};
use tokio::sync::{Semaphore, oneshot};
use tokio::time::Instant;

/// How long a task waits for the user before it goes the usual way.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the agent may work on one task.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(240);

/// How long the agent may work on a read-only subagent's task: searching takes longer, and
/// with the approval it stays within the ten minutes Claude Code waits for a response.
pub const EXPLORE_TIMEOUT: Duration = Duration::from_secs(420);

/// Tasks the agent works on at once; more wait for a turn.
pub const MAX_RUNNING: usize = 2;

/// Entries kept in the history.
pub const MAX_ENTRIES: usize = 100;

/// The latest entries that keep the agent's steps; older ones drop them.
pub const MAX_TRACED: usize = 20;

/// Shows the agent's steps so far while it works.
pub type Progress = Arc<dyn Fn(Vec<Step>) + Send + Sync>;

/// Bytes of the prompt's beginning kept for the history.
const PROMPT_HEAD: usize = 1536;
/// Bytes of the prompt's end kept for the history (where the instructions are).
const PROMPT_TAIL: usize = 4608;
/// Bytes of the answer kept for the history.
const ANSWER_KEPT: usize = 16 * 1024;
/// The largest history file read back, in bytes.
const MAX_HISTORY_BYTES: u64 = 8 * 1024 * 1024;

/// How long a browser sign-in may take.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// The secret holding the Gemini API key Antigravity uses when `api_key` is set.
pub fn gemini_key_name() -> SecretName {
    SecretName::parse("antigravity.gemini-key").expect("valid name")
}

/// What the agent answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAnswer {
    /// Its text.
    pub text: String,
    /// The model it used.
    pub model: String,
    /// Token counts.
    pub tokens: Tokens,
    /// How many tool calls (file reads, searches) it made.
    pub tool_calls: u32,
    /// How it went about it.
    pub steps: Vec<Step>,
}

/// Runs the agent (`agy acp` in claumaleon; a fake in tests).
#[async_trait::async_trait]
pub trait Agent: Send + Sync {
    /// Runs `prompt` with the task's model and thinking level, signed in as `settings` say.
    /// The model may be a `…-latest` alias for the agent to resolve. With `project`, the
    /// agent works in that directory and may read (only read) its files; else in an empty
    /// one. `progress` sees the steps while it works (not necessarily every change, but the
    /// last state also when it fails). Errors are for people.
    async fn run(
        &self,
        prompt: &str,
        task: &TaskModel,
        project: Option<&Path>,
        settings: &Antigravity,
        progress: Progress,
    ) -> Result<AgentAnswer, String>;
    /// Starts the agent once, signed in as `settings` say, to see what it offers.
    async fn probe(&self, settings: &Antigravity) -> AgentState;
    /// Signs the agent in with a Google account in the browser; returns when it is done.
    async fn sign_in(&self) -> Result<(), String>;
    /// Signs the agent out of its Google account.
    async fn sign_out(&self) -> Result<(), String>;
}

#[derive(Default)]
struct State {
    /// Newest first.
    entries: VecDeque<OffloadEntry>,
    waiters: HashMap<u64, oneshot::Sender<bool>>,
    next_id: u64,
    agent: Option<AgentState>,
}

struct Inner {
    routing: Arc<Routing>,
    agent: Arc<dyn Agent>,
    path: Option<PathBuf>,
    state: Mutex<State>,
    writing: Mutex<()>,
    running: Semaphore,
}

/// The handed-over requests. Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct Offloads {
    inner: Arc<Inner>,
}

fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn preview(prompt: &str) -> String {
    if prompt.len() <= PROMPT_HEAD + PROMPT_TAIL {
        return prompt.to_owned();
    }
    let head = cut(prompt, PROMPT_HEAD);
    let end = tail(prompt, PROMPT_TAIL);
    let left = prompt.len() - head.len() - end.len();
    format!("{head}\n\n[… {left} bytes …]\n\n{end}")
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The project directory the agent may read: an existing absolute directory other than `/`
/// and the home directory itself (a chat started there would open every file of the user).
fn project_dir(project: &str) -> Option<PathBuf> {
    let path = Path::new(project);
    if !path.is_absolute() || !path.is_dir() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    let home = std::env::var_os("HOME").and_then(|h| Path::new(&h).canonicalize().ok());
    if path.parent().is_none() || Some(&path) == home.as_ref() {
        return None;
    }
    Some(path)
}

fn wants(settings: &Antigravity, kind: TaskKind) -> bool {
    match kind {
        TaskKind::Compact => settings.compact,
        TaskKind::Advisor => settings.advisor,
        TaskKind::Subagent => settings.explore,
        _ => false,
    }
}

impl Offloads {
    /// The handed-over requests, kept in memory only.
    pub fn memory(routing: Arc<Routing>, agent: Arc<dyn Agent>) -> Self {
        Self::with(routing, agent, None, State::default())
    }

    /// The handed-over requests with the history in `path` (missing or unreadable is an empty
    /// history; entries that were waiting or running when the daemon stopped are marked
    /// failed). Blocks on the file system.
    pub fn open(routing: Arc<Routing>, agent: Arc<dyn Agent>, path: PathBuf) -> Self {
        let mut entries: VecDeque<OffloadEntry> = fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= MAX_HISTORY_BYTES)
            .and_then(|_| fs::read(&path).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        entries.truncate(MAX_ENTRIES);
        for e in entries.iter_mut().skip(MAX_TRACED) {
            e.steps.clear();
        }
        for e in &mut entries {
            if matches!(e.state, OffloadState::Pending | OffloadState::Running) {
                e.state = OffloadState::Failed;
                e.error = Some("claumaleon stopped".to_owned());
            }
        }
        let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0);
        let state = State {
            entries,
            next_id,
            ..State::default()
        };
        Self::with(routing, agent, Some(path), state)
    }

    fn with(
        routing: Arc<Routing>,
        agent: Arc<dyn Agent>,
        path: Option<PathBuf>,
        state: State,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                routing,
                agent,
                path,
                state: Mutex::new(state),
                writing: Mutex::new(()),
                running: Semaphore::new(MAX_RUNNING),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn update(&self, id: u64, change: impl FnOnce(&mut OffloadEntry)) {
        if let Some(e) = self.lock().entries.iter_mut().find(|e| e.id == id) {
            change(e);
        }
        self.save();
    }

    /// Writes the history in the background; each write takes the latest state.
    fn save(&self) {
        let Some(path) = self.inner.path.clone() else {
            return;
        };
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let _writing = this.inner.writing.lock().unwrap_or_else(|p| p.into_inner());
            let bytes = serde_json::to_vec(&this.lock().entries).unwrap_or_default();
            let tmp = path.with_extension("json.tmp");
            let written = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .and_then(|mut f| f.write_all(&bytes))
                .and_then(|()| fs::rename(&tmp, &path));
            if let Err(e) = written {
                tracing::warn!(error = %e, "the antigravity history was not saved");
            }
        });
    }

    /// The history, newest first, and the agent.
    pub fn report(&self) -> AntigravityReport {
        let s = self.lock();
        AntigravityReport {
            entries: s.entries.iter().cloned().collect(),
            agent: s.agent.clone(),
        }
    }

    /// Entries waiting for the user.
    pub fn pending(&self) -> u32 {
        let n = self.lock().waiters.len();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// Approves or refuses entry `id` if it is waiting.
    pub fn decide(&self, id: u64, approve: bool) {
        let mut s = self.lock();
        let Some(waiter) = s.waiters.remove(&id) else {
            return;
        };
        if waiter.send(approve).is_ok()
            && let Some(e) = s.entries.iter_mut().find(|e| e.id == id)
        {
            // Shown at once; the waiting task fills in the rest.
            if approve {
                e.state = OffloadState::Running;
                e.approval = Some(Approval::User);
            } else {
                e.state = OffloadState::Rejected;
            }
        }
    }

    /// Forgets entries that no longer wait or run.
    pub fn clear(&self) {
        self.lock()
            .entries
            .retain(|e| matches!(e.state, OffloadState::Pending | OffloadState::Running));
        self.save();
    }

    /// Starts the agent to see what it offers, and remembers it.
    pub async fn probe(&self) -> AgentState {
        let settings = self.inner.routing.current().antigravity.clone();
        let mut state = self.inner.agent.probe(&settings).await;
        let mut s = self.lock();
        state.signing_in = s.agent.as_ref().is_some_and(|a| a.signing_in);
        s.agent = Some(state.clone());
        state
    }

    fn set_signing_in(&self, on: bool, error: Option<String>) {
        let mut s = self.lock();
        let agent = s.agent.get_or_insert_with(AgentState::default);
        agent.signing_in = on;
        if error.is_some() {
            agent.error = error;
        }
    }

    /// Starts a browser sign-in in the background (unless one runs), then checks the agent.
    pub fn sign_in(&self) {
        if self.lock().agent.as_ref().is_some_and(|a| a.signing_in) {
            return;
        }
        self.set_signing_in(true, None);
        let this = self.clone();
        tokio::spawn(async move {
            let done = tokio::time::timeout(SIGN_IN_TIMEOUT, this.inner.agent.sign_in()).await;
            let error = match done {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some(format!(
                    "the sign-in was not finished within {} minutes",
                    SIGN_IN_TIMEOUT.as_secs() / 60
                )),
            };
            if let Some(e) = &error {
                tracing::warn!(error = %e, "antigravity sign-in failed");
            }
            this.set_signing_in(false, None);
            let state = this.probe().await;
            if let (Some(e), Some(false)) = (error, state.signed_in) {
                this.set_signing_in(false, Some(e));
            }
        });
    }

    /// Signs the agent out, then checks it.
    pub async fn sign_out(&self) {
        if let Err(e) = self.inner.agent.sign_out().await {
            tracing::warn!(error = %e, "antigravity sign-out failed");
        }
        self.probe().await;
    }

    fn admit(&self, job: &OffloadJob, auto: bool) -> (u64, Option<oneshot::Receiver<bool>>) {
        let mut s = self.lock();
        s.next_id += 1;
        let id = s.next_id;
        let entry = OffloadEntry {
            id,
            at_ms: crate::now_ms(),
            kind: job.kind,
            session: job.session.clone(),
            project: job.project.clone(),
            model: job.model.clone(),
            prompt_bytes: job.prompt.len() as u64,
            prompt_preview: preview(&job.prompt),
            state: if auto {
                OffloadState::Running
            } else {
                OffloadState::Pending
            },
            approval: auto.then_some(Approval::Auto),
            agent_model: None,
            files: None,
            tool_calls: 0,
            answer_bytes: 0,
            answer: None,
            tokens: Tokens::default(),
            waited_ms: 0,
            duration_ms: 0,
            error: None,
            steps: Vec::new(),
        };
        s.entries.push_front(entry);
        s.entries.truncate(MAX_ENTRIES);
        for e in s.entries.iter_mut().skip(MAX_TRACED) {
            e.steps.clear();
        }
        let rx = (!auto).then(|| {
            let (tx, rx) = oneshot::channel();
            s.waiters.insert(id, tx);
            rx
        });
        (id, rx)
    }
}

#[async_trait::async_trait]
impl Offloader for Offloads {
    async fn offload(&self, job: OffloadJob) -> Option<OffloadAnswer> {
        let settings = self.inner.routing.current().antigravity.clone();
        if !wants(&settings, job.kind) {
            return None;
        }
        // A read-only subagent always reads the project; without a readable one it stays.
        let explore = job.kind == TaskKind::Subagent;
        let explore_dir = if explore {
            Some(job.project.as_deref().and_then(project_dir)?)
        } else {
            None
        };
        let (id, waiter) = self.admit(&job, settings.auto_approve);
        self.save();
        if let Some(rx) = waiter {
            let asked = Instant::now();
            let decision = tokio::time::timeout(APPROVAL_TIMEOUT, rx).await;
            let waited_ms = millis(asked.elapsed());
            let state = match decision {
                Ok(Ok(true)) => OffloadState::Running,
                Ok(Ok(false)) => OffloadState::Rejected,
                _ => OffloadState::Expired,
            };
            self.lock().waiters.remove(&id);
            self.update(id, |e| {
                e.state = state;
                e.waited_ms = waited_ms;
                if state == OffloadState::Running {
                    e.approval = Some(Approval::User);
                }
            });
            if state != OffloadState::Running {
                tracing::info!(id, ?state, "handed-over request goes the usual way");
                return None;
            }
        }

        let _turn = self.inner.running.acquire().await.ok()?;
        let started = Instant::now();
        let task = match job.kind {
            TaskKind::Advisor => settings.advisor_task(),
            TaskKind::Subagent => settings.explore_task(),
            _ => settings.compact_task(),
        };
        let project = explore_dir.or_else(|| {
            settings
                .project_files
                .then(|| job.project.as_deref().and_then(project_dir))
                .flatten()
        });
        let timeout = if explore {
            EXPLORE_TIMEOUT
        } else {
            RUN_TIMEOUT
        };
        if let Some(dir) = &project {
            let dir = dir.to_string_lossy().into_owned();
            self.update(id, |e| e.files = Some(dir));
        }
        // Kept in memory as they come; written with the outcome.
        let progress: Progress = {
            let this = self.clone();
            Arc::new(move |steps| {
                if let Some(e) = this.lock().entries.iter_mut().find(|e| e.id == id) {
                    e.steps = steps;
                }
            })
        };
        let run = tokio::time::timeout(
            timeout,
            self.inner
                .agent
                .run(&job.prompt, &task, project.as_deref(), &settings, progress),
        );
        let outcome = match run.await {
            Ok(Ok(a)) if !a.text.trim().is_empty() => Ok(a),
            Ok(Ok(_)) => Err("the agent answered nothing".to_owned()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(format!("no answer within {} seconds", timeout.as_secs())),
        };
        let duration_ms = millis(started.elapsed());
        match outcome {
            Ok(answer) => {
                self.update(id, |e| {
                    e.state = OffloadState::Done;
                    e.duration_ms = duration_ms;
                    e.agent_model = Some(answer.model.clone());
                    e.answer_bytes = answer.text.len() as u64;
                    e.answer = Some(cut(&answer.text, ANSWER_KEPT).to_owned());
                    e.tokens = answer.tokens;
                    e.tool_calls = answer.tool_calls;
                    if !answer.steps.is_empty() {
                        e.steps = answer.steps.clone();
                    }
                });
                Some(OffloadAnswer {
                    text: answer.text,
                    model: answer.model,
                    tokens: answer.tokens,
                })
            }
            Err(error) => {
                tracing::warn!(id, %error, "antigravity failed; the request goes the usual way");
                self.update(id, |e| {
                    e.state = OffloadState::Failed;
                    e.duration_ms = duration_ms;
                    e.error = Some(error.chars().take(500).collect());
                });
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_route::Config;

    struct Fake {
        answer: Result<&'static str, &'static str>,
        delay: Duration,
    }

    #[async_trait::async_trait]
    impl Agent for Fake {
        async fn run(
            &self,
            prompt: &str,
            task: &TaskModel,
            project: Option<&Path>,
            _: &Antigravity,
            progress: Progress,
        ) -> Result<AgentAnswer, String> {
            progress(vec![Step::Thought {
                text: "Reading.".into(),
            }]);
            tokio::time::sleep(self.delay).await;
            assert!(prompt.starts_with("Summarize"));
            self.answer.map_err(str::to_owned).map(|t| AgentAnswer {
                steps: vec![
                    Step::Thought {
                        text: "Reading.".into(),
                    },
                    Step::Message { text: t.into() },
                ],
                text: t.to_owned(),
                model: format!("{}-{}", task.model, task.thought_level),
                tool_calls: u32::from(project.is_some()),
                tokens: Tokens {
                    input: 10,
                    output: 2,
                    ..Tokens::default()
                },
            })
        }
        async fn probe(&self, _: &Antigravity) -> AgentState {
            AgentState {
                version: Some("1.5.20".into()),
                signed_in: Some(true),
                ..AgentState::default()
            }
        }
        async fn sign_in(&self) -> Result<(), String> {
            tokio::time::sleep(self.delay).await;
            Ok(())
        }
        async fn sign_out(&self) -> Result<(), String> {
            Ok(())
        }
    }

    fn offloads(settings: &str, answer: Result<&'static str, &'static str>) -> Offloads {
        let config = Config::parse(&format!("[antigravity]\n{settings}")).unwrap();
        Offloads::memory(
            Arc::new(Routing::new(config)),
            Arc::new(Fake {
                answer,
                delay: Duration::from_millis(5),
            }),
        )
    }

    fn job(kind: TaskKind) -> OffloadJob {
        OffloadJob {
            kind,
            session: Some("s-1".into()),
            project: None,
            model: Some("claude-sonnet-5".into()),
            prompt: format!("Summarize{}", "x".repeat(20_000)),
        }
    }

    async fn wait_pending(o: &Offloads) -> u64 {
        for _ in 0..200 {
            if o.pending() > 0 {
                return o.report().entries[0].id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("nothing waits");
    }

    #[tokio::test]
    async fn auto_approved_tasks_run_and_are_kept() {
        let o = offloads("compact = true\nauto_approve = true", Ok("Summary."));
        let a = o.offload(job(TaskKind::Compact)).await.unwrap();
        assert_eq!(a.text, "Summary.");
        let e = &o.report().entries[0];
        assert_eq!(e.state, OffloadState::Done);
        assert_eq!(e.approval, Some(Approval::Auto));
        assert_eq!(e.answer.as_deref(), Some("Summary."));
        assert_eq!(e.steps.len(), 2);
        assert_eq!(e.agent_model.as_deref(), Some("gemini-neon-latest-low"));
        assert_eq!(e.prompt_bytes, 20_009);
        assert!(e.prompt_preview.len() < 7000 && e.prompt_preview.contains("bytes …]"));
        assert!(
            o.offload(job(TaskKind::Advisor)).await.is_none(),
            "advisor is off"
        );
        assert_eq!(o.report().entries.len(), 1);
    }

    #[tokio::test]
    async fn read_only_subagents_always_read_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_string_lossy().into_owned();
        let explore = |project: Option<&str>| OffloadJob {
            project: project.map(str::to_owned),
            ..job(TaskKind::Subagent)
        };
        let o = offloads("compact = true\nauto_approve = true", Ok("Found it."));
        assert!(
            o.offload(explore(Some(&project))).await.is_none(),
            "explore is off"
        );

        let o = offloads("explore = true\nauto_approve = true", Ok("Found it."));
        let a = o.offload(explore(Some(&project))).await.unwrap();
        assert_eq!(a.text, "Found it.");
        let e = &o.report().entries[0];
        let canonical = dir.path().canonicalize().unwrap();
        assert_eq!(
            e.files.as_deref(),
            canonical.to_str(),
            "without project_files"
        );
        assert_eq!(e.agent_model.as_deref(), Some("gemini-neon-latest-high"));
        assert_eq!(e.kind, TaskKind::Subagent);

        assert!(o.offload(explore(None)).await.is_none(), "no project");
        assert!(
            o.offload(explore(Some("/"))).await.is_none(),
            "not the root"
        );
        assert_eq!(o.report().entries.len(), 1, "no entry for those");
    }

    #[tokio::test]
    async fn project_files_are_offered_only_when_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_string_lossy().into_owned();
        let with = |project: &str| OffloadJob {
            project: Some(project.to_owned()),
            ..job(TaskKind::Compact)
        };

        let o = offloads("compact = true\nauto_approve = true", Ok("Summary."));
        o.offload(with(&project)).await.unwrap();
        let e = &o.report().entries[0];
        assert_eq!(
            (e.files.as_deref(), e.tool_calls),
            (None, 0),
            "off by default"
        );

        let o = offloads(
            "compact = true\nauto_approve = true\nproject_files = true",
            Ok("Summary."),
        );
        o.offload(with(&project)).await.unwrap();
        let e = &o.report().entries[0];
        let canonical = dir.path().canonicalize().unwrap();
        assert_eq!(e.files.as_deref(), canonical.to_str());
        assert_eq!(e.tool_calls, 1);

        for bad in ["relative/dir", "/", "/no/such/dir"] {
            o.offload(with(bad)).await.unwrap();
            assert_eq!(o.report().entries[0].files, None, "{bad}");
        }
        if let Some(home) = std::env::var_os("HOME") {
            o.offload(with(&home.to_string_lossy())).await.unwrap();
            assert_eq!(o.report().entries[0].files, None, "the home directory");
        }
    }

    #[tokio::test]
    async fn tasks_wait_for_the_user() {
        let o = offloads("compact = true\nadvisor = true", Ok("Advice."));
        let run = tokio::spawn({
            let o = o.clone();
            async move { o.offload(job(TaskKind::Advisor)).await }
        });
        let id = wait_pending(&o).await;
        assert_eq!(o.report().entries[0].state, OffloadState::Pending);
        o.decide(id, true);
        assert_eq!(run.await.unwrap().unwrap().text, "Advice.");
        let e = &o.report().entries[0];
        assert_eq!(e.agent_model.as_deref(), Some("gemini-neon-latest-high"));
        assert_eq!(
            (e.state, e.approval),
            (OffloadState::Done, Some(Approval::User))
        );
        assert_eq!(o.pending(), 0);

        let run = tokio::spawn({
            let o = o.clone();
            async move { o.offload(job(TaskKind::Compact)).await }
        });
        let id = wait_pending(&o).await;
        o.decide(id, false);
        assert!(run.await.unwrap().is_none());
        assert_eq!(o.report().entries[0].state, OffloadState::Rejected);
        o.decide(id, true);
        o.clear();
        assert!(o.report().entries.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_tasks_expire() {
        let o = offloads("compact = true", Ok("never"));
        assert!(o.offload(job(TaskKind::Compact)).await.is_none());
        let e = &o.report().entries[0];
        assert_eq!(e.state, OffloadState::Expired);
        assert!(e.waited_ms >= millis(APPROVAL_TIMEOUT));
        assert_eq!(o.pending(), 0);
    }

    #[tokio::test]
    async fn failures_go_the_usual_way() {
        let o = offloads("compact = true\nauto_approve = true", Err("not signed in"));
        assert!(o.offload(job(TaskKind::Compact)).await.is_none());
        let e = &o.report().entries[0];
        assert_eq!(e.state, OffloadState::Failed);
        assert_eq!(e.error.as_deref(), Some("not signed in"));
        // What the agent showed before failing stays.
        assert_eq!(
            e.steps,
            vec![Step::Thought {
                text: "Reading.".into()
            }]
        );
        let empty = offloads("compact = true\nauto_approve = true", Ok("  "));
        assert!(empty.offload(job(TaskKind::Compact)).await.is_none());
    }

    #[tokio::test]
    async fn only_the_latest_entries_keep_their_steps() {
        let o = offloads("compact = true\nauto_approve = true", Ok("Summary."));
        for _ in 0..MAX_TRACED + 2 {
            o.offload(job(TaskKind::Compact)).await.unwrap();
        }
        let entries = o.report().entries;
        assert!(entries[..MAX_TRACED].iter().all(|e| !e.steps.is_empty()));
        assert!(entries[MAX_TRACED..].iter().all(|e| e.steps.is_empty()));
    }

    #[tokio::test]
    async fn the_history_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("antigravity.json");
        let routing = Arc::new(Routing::new(
            Config::parse("[antigravity]\ncompact = true\nauto_approve = true").unwrap(),
        ));
        let agent: Arc<dyn Agent> = Arc::new(Fake {
            answer: Ok("Summary."),
            delay: Duration::ZERO,
        });
        let o = Offloads::open(routing.clone(), agent.clone(), path.clone());
        o.offload(job(TaskKind::Compact)).await.unwrap();
        o.lock().entries[0].state = OffloadState::Running;
        o.save();
        for _ in 0..200 {
            let saved = fs::read(&path).unwrap_or_default();
            let saved = String::from_utf8_lossy(&saved);
            if saved.contains("running") && saved.contains("Summary.") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let again = Offloads::open(routing, agent, path);
        let e = &again.report().entries[0];
        assert_eq!(e.state, OffloadState::Failed);
        assert_eq!(e.answer.as_deref(), Some("Summary."));
        assert_eq!(again.admit(&job(TaskKind::Compact), true).0, 2);
        assert_eq!(again.probe().await.version.as_deref(), Some("1.5.20"));
        assert!(again.report().agent.is_some());
    }

    #[tokio::test]
    async fn sign_in_runs_in_the_background() {
        let o = offloads("compact = true", Ok("x"));
        o.sign_in();
        assert!(o.report().agent.unwrap().signing_in);
        for _ in 0..200 {
            if o.report().agent.is_some_and(|a| !a.signing_in) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let a = o.report().agent.unwrap();
        assert_eq!((a.signing_in, a.signed_in), (false, Some(true)));
        o.sign_out().await;
    }
}
