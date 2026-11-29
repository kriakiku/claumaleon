//! The Antigravity agent: `agy acp` started for each task, with no file system and no terminal.

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use std::sync::Arc;

use claumaleon_acp::{AUTH_REQUIRED, AcpError, Client, Session, Step, auth};
use claumaleon_control::{AgentChoice, AgentState};
use claumaleon_daemon::{Agent, AgentAnswer, Progress, gemini_key_name};
use claumaleon_route::{Antigravity, TaskModel, models};
use claumaleon_secrets::SecretStore;
use claumaleon_usage::Tokens;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use zeroize::Zeroizing;

/// How often the steps of a running task are passed on at most.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

/// How long a probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// Where `agy` is looked for before `PATH` (launchd gives the daemon a short `PATH`).
const KNOWN: &[&str] = &[
    "/Applications/Gemini.app/Contents/Helpers/agy",
    "/opt/homebrew/bin/agy",
    "/usr/local/bin/agy",
];

/// What `agy` prints as its answer when the model call failed (the turn still "ends").
const EXECUTOR_ERROR: &str = "⚠ agent executor error";

/// The session mode that asks before every edit and command (which the client refuses).
const SAFE_MODE: &str = "default";

/// Starts `agy acp` for each task: in an empty private directory, or in the project's
/// directory (sandboxed, reading only) when project files are allowed.
pub struct AgyAgent {
    workspace: PathBuf,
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
    /// key from `secrets` when the settings ask for it.
    pub fn new(workspace: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        Self { workspace, secrets }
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

    /// Starts the agent, initializes it and signs it in with the key when there is one.
    /// Starts the agent for a task in `project` (else the empty workspace), sandboxed.
    async fn connect(
        &self,
        project: Option<&Path>,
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
        let mut agent = self.start(key.as_deref().map(String::as_str), Some(Path::new(&cwd)))?;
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
    /// workspace.
    fn start(&self, key: Option<&str>, task_dir: Option<&Path>) -> Result<Running, String> {
        let path = find_agy()
            .ok_or("agy not found: install Gemini.app (it bundles the Antigravity CLI)")?;
        let mut command = Command::new(&path);
        // The key reaches only the child; it is never logged.
        if let Some(key) = key {
            command.env("GEMINI_API_KEY", key);
        } else {
            command.env_remove("GEMINI_API_KEY");
        }
        command.arg("acp");
        if task_dir.is_some() {
            // Terminal restrictions on top of the denied permissions.
            command.arg("--sandbox");
        }
        let mut child = command
            .current_dir(task_dir.unwrap_or(&self.workspace))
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
            path,
        })
    }

    async fn answer(
        &self,
        prompt: &str,
        task: &TaskModel,
        project: Option<&Path>,
        settings: &Antigravity,
        progress: Progress,
    ) -> Result<AgentAnswer, String> {
        let (mut agent, cwd) = self.connect(project, settings).await?;
        let c = &mut agent.client;
        let session = c.new_session(&cwd).await.map_err(|e| explain(&e))?;
        let offered = choices(&session, "model");
        let model = models::resolve(&task.model, offered.iter().map(|m| m.value.as_str()))
            .ok_or_else(|| format!("Antigravity offers no model for {}", task.model))?;
        let level = &task.thought_level;
        c.set_option(&session.id, "model", &model)
            .await
            .map_err(|e| format!("model {model}: {}", explain(&e)))?;
        c.set_option(&session.id, "thought_level", level)
            .await
            .map_err(|e| format!("thinking level {level}: {}", explain(&e)))?;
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
        let answer = c
            .prompt_observed(&session.id, prompt, Some(&mut observe))
            .await
            .map_err(|e| explain(&e))?;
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
        if text.trim().is_empty() && answer.denied > 0 {
            return Err(format!(
                "the agent tried {} tool call(s), all refused, and answered nothing",
                answer.denied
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
        let mut agent = self.start(key.as_deref().map(String::as_str), None)?;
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
        let session = match c.new_session(&cwd).await {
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
        let mut agent = self.start(None, None)?;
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

#[async_trait::async_trait]
impl Agent for AgyAgent {
    async fn run(
        &self,
        prompt: &str,
        task: &TaskModel,
        project: Option<&Path>,
        settings: &Antigravity,
        progress: Progress,
    ) -> Result<AgentAnswer, String> {
        self.answer(prompt, task, project, settings, progress).await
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
