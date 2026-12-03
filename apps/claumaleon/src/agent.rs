//! The Antigravity agent: `agy acp` started for each task, with no file system and no terminal;
//! a task given Claude Code's tools also gets them as an MCP server ([`crate::bridge`]).

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use std::sync::Arc;

use claumaleon_acp::{AUTH_REQUIRED, AcpError, Client, Permissions, Session, Step, auth};
use claumaleon_control::{AgentChoice, AgentState};
use claumaleon_daemon::{Access, Agent, AgentAnswer, Progress, gemini_key_name};
use claumaleon_route::{Antigravity, TaskModel, models};
use claumaleon_secrets::SecretStore;
use claumaleon_usage::Tokens;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use zeroize::Zeroizing;

/// How often the steps of a running task are passed on at most.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

/// How long a probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// How long a task waits before starting agy again when it took itself for signed out.
const SIGNED_OUT_RETRY: Duration = Duration::from_secs(3);

/// Held while an `agy` reads its sign-in: several starting together sometimes fail to read
/// the token from the Keychain and take themselves for signed out.
static SIGN_IN_READS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Waits until no other `agy` started here is reading its sign-in; hold the guard until the
/// new one has opened its session or answered.
pub(crate) async fn one_sign_in_read() -> tokio::sync::MutexGuard<'static, ()> {
    SIGN_IN_READS.lock().await
}

/// Where `agy` is looked for before `PATH` (launchd gives the daemon a short `PATH`).
const KNOWN: &[&str] = &[
    "/Applications/Gemini.app/Contents/Helpers/agy",
    "/opt/homebrew/bin/agy",
    "/usr/local/bin/agy",
];

/// What `agy` prints as its answer when the model call failed (the turn still "ends").
const EXECUTOR_ERROR: &str = "⚠ agent executor error";

/// Sent once in the same session when the agent ended its turn with no answer after tool
/// calls that got nothing (a read outside its directory is refused): it often gives up there.
const ANSWER_NOW: &str = "Some of your tool calls were refused or failed: you can read only \
files inside your working directory and the directories you were given, and you cannot \
change anything. Do not try those calls again. Answer now, from the transcript and whatever \
you could read, in the form the task asks for.";

/// [`ANSWER_NOW`] for an agent that has Claude Code's tools.
const ANSWER_NOW_WITH_TOOLS: &str = "Some of your tool calls were refused or failed. Do not try \
those calls again. Answer now, from the transcript and what you could do, in the form the task \
asks for, naming the files you changed.";

/// The session mode that asks before every edit and command (which the client refuses).
const SAFE_MODE: &str = "default";

/// Starts `agy acp` for each task: in an empty private directory, or in the project's
/// directory (sandboxed, reading only) when project files are allowed.
pub struct AgyAgent {
    workspace: PathBuf,
    bridges: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

struct Running {
    client: Client<ChildStdout, ChildStdin>,
    // Killed when dropped: a task that times out or is abandoned stops the agent.
    _child: Child,
    path: PathBuf,
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The `agy` executable: `CLAUMALEON_AGY`, the known places, `~/.local/bin`, then `PATH`.
pub(crate) fn find_agy() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CLAUMALEON_AGY") {
        return Some(PathBuf::from(p)).filter(|p| is_executable(p));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let user = home.iter().flat_map(|h| {
        [
            h.join("Applications/Gemini.app/Contents/Helpers/agy"),
            h.join(".local/bin/agy"),
        ]
    });
    let path = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join("agy"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    KNOWN
        .iter()
        .map(PathBuf::from)
        .chain(user)
        .chain(path)
        .find(|p| is_executable(p))
}

fn explain(e: &AcpError) -> String {
    match e {
        AcpError::Remote { code, .. } if *code == AUTH_REQUIRED => {
            "not signed in to Antigravity".to_owned()
        }
        e => e.to_string(),
    }
}

fn needs_sign_in(e: &AcpError) -> bool {
    matches!(e, AcpError::Remote { code, .. } if *code == AUTH_REQUIRED)
}

/// Why an agent could not be started and given a session.
enum OpenError {
    /// The agent answered with an error (`auth_required` when it took itself for signed out).
    Agent(AcpError),
    /// It could not be started or set up.
    Start(String),
}

impl OpenError {
    fn signed_out(&self) -> bool {
        matches!(self, Self::Agent(e) if needs_sign_in(e))
    }

    fn explain(self) -> String {
        match self {
            Self::Agent(e) => explain(&e),
            Self::Start(e) => e,
        }
    }
}

/// Runs `attempt`, and once more after `wait` when it found agy signed out.
async fn twice_if_signed_out<T, F, Fut>(wait: Duration, mut attempt: F) -> Result<T, OpenError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, OpenError>>,
{
    match attempt().await {
        Err(e) if e.signed_out() => {
            tracing::warn!("agy took itself for signed out; trying once more");
            tokio::time::sleep(wait).await;
            attempt().await
        }
        done => done,
    }
}

/// Whether the `agy` at `path` is signed in with Google, asked over ACP in `cwd`, which never
/// opens a browser; the caller holds [`one_sign_in_read`].
pub(crate) async fn signed_in(path: &Path, cwd: &Path) -> Result<bool, String> {
    let cwd_str = cwd.to_str().ok_or("the directory is not UTF-8")?;
    let mut agent = spawn(path, None, cwd, false, &[])?;
    let c = &mut agent.client;
    c.initialize().await.map_err(|e| explain(&e))?;
    match c.new_session(cwd_str).await {
        Ok(s) => {
            let _ = c.close(&s.id).await;
            Ok(true)
        }
        Err(e) if needs_sign_in(&e) => Ok(false),
        Err(e) => Err(explain(&e)),
    }
}

/// Starts `agy acp` at `path` in `dir`, sandboxed when asked, signed in with `key` when given;
/// `read_dirs` join its workspace (`--add-dir`).
fn spawn(
    path: &Path,
    key: Option<&str>,
    dir: &Path,
    sandbox: bool,
    read_dirs: &[PathBuf],
) -> Result<Running, String> {
    let mut command = Command::new(path);
    // The key reaches only the child; it is never logged.
    if let Some(key) = key {
        command.env("GEMINI_API_KEY", key);
    } else {
        command.env_remove("GEMINI_API_KEY");
    }
    command.arg("acp");
    // The user's global git config may include files the sandbox keeps the agent's
    // commands from reading (an identity under ~/.config), and then every `git log`
    // fails; reading needs none of it.
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    if sandbox {
        // Terminal restrictions on top of the denied permissions.
        command.arg("--sandbox");
    }
    for dir in read_dirs {
        command.arg("--add-dir").arg(dir);
    }
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", path.display()))?;
    let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
        return Err("agy started without pipes".to_owned());
    };
    Ok(Running {
        client: Client::new(stdout, stdin),
        _child: child,
        path: path.to_owned(),
    })
}

fn choices(session: &Session, id: &str) -> Vec<AgentChoice> {
    session
        .options
        .iter()
        .find(|o| o.id == id)
        .map(|o| {
            o.choices
                .iter()
                .map(|c| AgentChoice {
                    value: c.value.clone(),
                    name: c.name.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

impl AgyAgent {
    /// An agent working in `workspace` (created, private, kept empty), reading the Gemini API
    /// key from `secrets` when the settings ask for it; the sockets of tasks given Claude
    /// Code's tools go in `bridges` (created, private).
    pub fn new(workspace: PathBuf, bridges: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            workspace,
            bridges,
            secrets,
        }
    }

    /// The Gemini API key when `settings` sign in with it.
    async fn key(&self, settings: &Antigravity) -> Result<Option<Zeroizing<String>>, String> {
        if !settings.api_key {
            return Ok(None);
        }
        let secret = self
            .secrets
            .get(&gemini_key_name())
            .await
            .map_err(|e| format!("reading the Gemini API key: {e}"))?
            .ok_or("no Gemini API key stored")?;
        let key = secret
            .expose_str()
            .ok_or("the stored Gemini API key is not text")?;
        Ok(Some(Zeroizing::new(key.to_owned())))
    }

    /// Starts the agent for a task in `project` (else the empty workspace), sandboxed, with
    /// `read_dirs` added to its workspace (it reads there without asking), initializes it
    /// and signs it in with the key when there is one. In a project it may run read-only
    /// commands when the settings let it ([`Antigravity::read_commands`]), and it calls the
    /// tools of the MCP server named by `mcp_tools` (a tool name prefix) when given.
    async fn connect(
        &self,
        project: Option<&Path>,
        read_dirs: &[PathBuf],
        mcp_tools: Option<String>,
        settings: &Antigravity,
    ) -> Result<(Running, String), String> {
        let workspace = self.workspace()?;
        let cwd = match project {
            Some(dir) => dir
                .to_str()
                .map(str::to_owned)
                .ok_or("the project path is not UTF-8")?,
            None => workspace,
        };
        let key = self.key(settings).await?;
        let mut agent = self.start(
            key.as_deref().map(String::as_str),
            Some(Path::new(&cwd)),
            read_dirs,
        )?;
        if project.is_some() && settings.read_commands() {
            agent.client = agent.client.with_permissions(Permissions::ReadCommands);
        }
        if let Some(prefix) = mcp_tools {
            agent.client = agent.client.with_mcp_tools(prefix);
        }
        agent.client.initialize().await.map_err(|e| explain(&e))?;
        if key.is_some() {
            agent
                .client
                .authenticate(auth::GEMINI_API_KEY)
                .await
                .map_err(|e| format!("the Gemini API key: {}", explain(&e)))?;
        }
        Ok((agent, cwd))
    }

    fn workspace(&self) -> Result<String, String> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.workspace)
            .map_err(|e| format!("cannot create {}: {e}", self.workspace.display()))?;
        self.workspace
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| "the workspace path is not UTF-8".to_owned())
    }

    /// Starts `agy acp`; for a task (`task_dir`) in that directory and sandboxed, else in the
    /// workspace; `read_dirs` join its workspace (`--add-dir`).
    fn start(
        &self,
        key: Option<&str>,
        task_dir: Option<&Path>,
        read_dirs: &[PathBuf],
    ) -> Result<Running, String> {
        let path = find_agy()
            .ok_or("agy not found: install Gemini.app (it bundles the Antigravity CLI)")?;
        spawn(
            &path,
            key,
            task_dir.unwrap_or(&self.workspace),
            task_dir.is_some(),
            read_dirs,
        )
    }

    async fn answer(
        &self,
        prompt: &str,
        task: &TaskModel,
        project: Option<&Path>,
        access: &Access,
        settings: &Antigravity,
        progress: Progress,
    ) -> Result<AgentAnswer, String> {
        // Listening before agy starts; the socket goes when the task ends.
        let bridge = access
            .claude
            .as_ref()
            .map(|c| crate::bridge::listen(&self.bridges, c.tools.clone(), c.calls.clone()))
            .transpose()?;
        let servers: Vec<_> = bridge.iter().map(|b| b.server.clone()).collect();
        let mcp_tools = bridge.as_ref().map(|_| crate::bridge::tool_prefix());
        let (mut agent, session) = twice_if_signed_out(SIGNED_OUT_RETRY, || async {
            let _one = one_sign_in_read().await;
            let (mut agent, cwd) = self
                .connect(project, &access.read_dirs, mcp_tools.clone(), settings)
                .await
                .map_err(OpenError::Start)?;
            let session = agent
                .client
                .new_session_with(&cwd, &servers)
                .await
                .map_err(OpenError::Agent)?;
            Ok((agent, session))
        })
        .await
        .map_err(OpenError::explain)?;
        let c = &mut agent.client;
        let offered = choices(&session, "model");
        let model = models::resolve(&task.model, offered.iter().map(|m| m.value.as_str()))
            .ok_or_else(|| format!("Antigravity offers no model for {}", task.model))?;
        let mut level = task.thought_level.as_str();
        c.set_option(&session.id, "model", &model)
            .await
            .map_err(|e| format!("model {model}: {}", explain(&e)))?;
        let mut set = c.set_option(&session.id, "thought_level", level).await;
        // Claude models think up to `high`; `xhigh` is Gemini's (a fallback may share it).
        if set.is_err() && level == "xhigh" {
            level = "high";
            set = c.set_option(&session.id, "thought_level", level).await;
        }
        set.map_err(|e| format!("thinking level {level}: {}", explain(&e)))?;
        // The user's agy may default to a mode that edits or runs commands without asking.
        if session.current("mode").is_some_and(|m| m != SAFE_MODE) {
            c.set_option(&session.id, "mode", SAFE_MODE)
                .await
                .map_err(|e| format!("mode {SAFE_MODE}: {}", explain(&e)))?;
        }
        // The app follows the queue every 2 s; passing on every chunk would only cost copies.
        let mut shown: Option<Instant> = None;
        let show = progress.clone();
        let mut observe = move |steps: &[Step]| {
            if shown.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                shown = Some(Instant::now());
                show(steps.to_vec());
            }
        };
        let mut answer = c
            .prompt_observed(&session.id, prompt, Some(&mut observe))
            .await
            .map_err(|e| explain(&e))?;
        if answers_nothing(&answer) {
            let before = answer.steps.clone();
            let mut shown: Option<Instant> = None;
            let mut observe_more = |steps: &[Step]| {
                if shown.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                    shown = Some(Instant::now());
                    let mut all = before.clone();
                    all.extend_from_slice(steps);
                    progress(all);
                }
            };
            let again = if bridge.is_some() {
                ANSWER_NOW_WITH_TOOLS
            } else {
                ANSWER_NOW
            };
            let more = c
                .prompt_observed(&session.id, again, Some(&mut observe_more))
                .await
                .map_err(|e| explain(&e))?;
            answer.and_then(more);
        }
        progress(answer.steps.clone());
        let _ = c.close(&session.id).await;
        let model = format!("{model}-{level}");
        if answer.changed > 0 {
            return Err(format!(
                "the agent changed files or ran commands {} time(s) without permission; its \
                 answer is not used",
                answer.changed
            ));
        }
        let text = answer.final_text();
        if let Some(error) = text.trim().strip_prefix(EXECUTOR_ERROR) {
            let error = error.trim_start_matches(':').trim();
            return Err(format!(
                "Antigravity: {}",
                error.chars().take(300).collect::<String>()
            ));
        }
        if text.trim().is_empty() && answer.blocked() > 0 {
            return Err(format!(
                "the agent answered nothing, even when asked again; {} of its {} tool call(s) \
                 were refused or failed (it can read only inside its working directory)",
                answer.blocked(),
                answer.tool_calls.max(answer.blocked())
            ));
        }
        Ok(AgentAnswer {
            text: text.to_owned(),
            model,
            tool_calls: answer.tool_calls,
            steps: answer.steps.clone(),
            tokens: Tokens {
                input: answer.usage.input,
                output: answer.usage.output + answer.usage.thought,
                cache_read: answer.usage.cache_read,
                ..Tokens::default()
            },
        })
    }

    async fn look(&self, settings: &Antigravity) -> Result<AgentState, String> {
        let cwd = self.workspace()?;
        let key = self.key(settings).await?;
        let one = one_sign_in_read().await;
        let mut agent = self.start(key.as_deref().map(String::as_str), None, &[])?;
        let c = &mut agent.client;
        let info = c.initialize().await.map_err(|e| explain(&e))?;
        let mut state = AgentState {
            path: agent.path.to_str().map(str::to_owned),
            version: Some(info.version).filter(|v| !v.is_empty()),
            ..AgentState::default()
        };
        if key.is_some() {
            c.authenticate(auth::GEMINI_API_KEY)
                .await
                .map_err(|e| format!("the Gemini API key: {}", explain(&e)))?;
        }
        let opened = c.new_session(&cwd).await;
        drop(one);
        let session = match opened {
            Ok(s) => s,
            Err(e) if needs_sign_in(&e) => {
                state.signed_in = Some(false);
                return Ok(state);
            }
            Err(e) => return Err(explain(&e)),
        };
        let _ = c.close(&session.id).await;
        state.signed_in = Some(true);
        state.plan = if key.is_some() {
            Some("Gemini API key".to_owned())
        } else {
            session.plan.clone()
        };
        state.models = choices(&session, "model");
        state.aliases = models::aliases(state.models.iter().map(|m| m.value.as_str()))
            .into_iter()
            .map(|(value, name)| AgentChoice { value, name })
            .collect();
        state.thought_levels = choices(&session, "thought_level");
        Ok(state)
    }

    async fn google(&self, sign_in: bool) -> Result<(), String> {
        self.workspace()?;
        let mut agent = self.start(None, None, &[])?;
        let c = &mut agent.client;
        c.initialize().await.map_err(|e| explain(&e))?;
        if sign_in {
            c.authenticate(auth::GOOGLE).await
        } else {
            c.logout().await
        }
        .map_err(|e| explain(&e))
    }
}

/// Whether a turn ended with no answer after tool calls that got nothing (and changed
/// nothing, and is not `agy`'s error): worth asking once more.
fn answers_nothing(answer: &claumaleon_acp::Answer) -> bool {
    let text = answer.final_text().trim();
    text.is_empty() && answer.changed == 0 && answer.blocked() > 0
}

#[async_trait::async_trait]
impl Agent for AgyAgent {
    async fn run(
        &self,
        prompt: &str,
        task: &TaskModel,
        project: Option<&Path>,
        access: &Access,
        settings: &Antigravity,
        progress: Progress,
    ) -> Result<AgentAnswer, String> {
        self.answer(prompt, task, project, access, settings, progress)
            .await
    }

    async fn sign_in(&self) -> Result<(), String> {
        self.google(true).await
    }

    async fn sign_out(&self) -> Result<(), String> {
        self.google(false).await
    }

    async fn probe(&self, settings: &Antigravity) -> AgentState {
        let looked = tokio::time::timeout(PROBE_TIMEOUT, self.look(settings)).await;
        let mut state = match looked {
            Ok(Ok(s)) => s,
            Ok(Err(error)) => AgentState {
                path: find_agy().and_then(|p| p.to_str().map(str::to_owned)),
                error: Some(error),
                ..AgentState::default()
            },
            Err(_) => AgentState {
                error: Some(format!(
                    "agy did not answer within {} seconds",
                    PROBE_TIMEOUT.as_secs()
                )),
                ..AgentState::default()
            },
        };
        state.checked_ms = crate::run::now_ms();
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_acp::Answer;

    fn read(status: &str, denied: bool) -> Step {
        Step::Tool {
            id: "1".into(),
            title: "File ../hallway/docs/QUESTIONS.md".into(),
            kind: "read".into(),
            status: status.into(),
            paths: Vec::new(),
            denied,
        }
    }

    fn signed_out() -> OpenError {
        OpenError::Agent(AcpError::Remote {
            code: AUTH_REQUIRED,
            message: "auth required".into(),
        })
    }

    async fn attempts(answers: Vec<Result<u8, OpenError>>) -> (Result<u8, String>, usize) {
        let answers = std::sync::Mutex::new(answers.into_iter());
        let tried = std::sync::atomic::AtomicUsize::new(0);
        let got = twice_if_signed_out(Duration::ZERO, || async {
            tried.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            answers.lock().unwrap().next().unwrap()
        })
        .await;
        (got.map_err(OpenError::explain), tried.into_inner())
    }

    #[tokio::test]
    async fn an_agent_signed_out_once_is_started_again() {
        assert_eq!(attempts(vec![Err(signed_out()), Ok(7)]).await, (Ok(7), 2));
    }

    #[tokio::test]
    async fn an_agent_signed_out_twice_is_given_up() {
        let (got, tried) = attempts(vec![Err(signed_out()), Err(signed_out()), Ok(7)]).await;
        assert_eq!(
            (got.unwrap_err().as_str(), tried),
            ("not signed in to Antigravity", 2)
        );
    }

    #[tokio::test]
    async fn other_failures_are_not_retried() {
        let start = Err(OpenError::Start("agy not found".into()));
        assert_eq!(
            attempts(vec![start, Ok(7)]).await,
            (Err("agy not found".into()), 1)
        );
        let refused = Err(OpenError::Agent(AcpError::Remote {
            code: -32603,
            message: "internal".into(),
        }));
        assert_eq!(attempts(vec![refused, Ok(7)]).await.1, 1);
    }

    #[test]
    fn an_agent_stopped_by_refused_reads_is_asked_again() {
        let mut given_up = Answer::default();
        given_up.denied = 1;
        given_up.tool_calls = 4;
        given_up.steps = vec![read("failed", true), read("failed", false)];
        assert!(answers_nothing(&given_up));
        let mut answered = given_up.clone();
        answered.text = "Advice.".into();
        assert!(!answers_nothing(&answered));
        let mut changed = given_up.clone();
        changed.changed = 1;
        assert!(!answers_nothing(&changed), "its answer is not used anyway");
        let mut silent = given_up;
        silent.steps = vec![read("completed", false)];
        silent.denied = 0;
        assert!(!answers_nothing(&silent), "nothing got in its way");
    }
}
