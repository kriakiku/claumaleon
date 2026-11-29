//! Claude Code's chats, read from its transcripts for the app's Chats tab.
//!
//! The chats are Claude Code's own files under `~/.claude/projects` ([`claumaleon_transcript`]
//! has the layout); nothing is copied or kept on disk. The list reads only the beginning and
//! the end of each transcript (title, working directory, latest prompt), and remembers it
//! until the file changes. A transcript that is shown is read once and then followed as
//! Claude Code appends to it; the latest [`CACHED_TRANSCRIPTS`] stay in memory. Blocks on the
//! file system: call it off the async threads.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use claumaleon_control::{AgentSummary, ChatDetail, ChatSummary, MAX_CHATS, WorkflowSummary};
use claumaleon_transcript::{
    ChatInfo, TranscriptBuilder, agent_meta, custom_title, is_id, workflow,
};

/// A transcript changed this recently counts as active.
pub const ACTIVE_WITHIN: Duration = Duration::from_secs(120);
/// Chats listed when the request does not say.
pub const DEFAULT_CHATS: u32 = 60;
/// Items of a transcript sent at most.
pub const VIEW_ITEMS: usize = 800;
/// About how many bytes of a transcript are sent at most (responses are 4 MiB at most).
pub const VIEW_BYTES: usize = 2 * 1024 * 1024;
/// Transcripts followed in memory.
pub const CACHED_TRANSCRIPTS: usize = 6;

const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 512 * 1024;
const MAX_META_BYTES: u64 = 64 * 1024;
const MAX_WORKFLOW_BYTES: u64 = 4 * 1024 * 1024;
const READ_CHUNK: usize = 8 * 1024 * 1024;
const MAX_AGENTS: usize = 1000;

fn millis(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn read_small(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(max)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

struct Followed {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
    builder: TranscriptBuilder,
}

#[derive(Default)]
struct State {
    /// Transcript → (size, change time, what its ends say).
    infos: HashMap<PathBuf, (u64, SystemTime, ChatInfo)>,
    /// Most recently used last.
    followed: Vec<Followed>,
}

/// Claude Code's chats under one `projects` directory.
pub struct Chats {
    root: PathBuf,
    state: Mutex<State>,
}

struct Found {
    path: PathBuf,
    dir: String,
    session: String,
    len: u64,
    modified: SystemTime,
}

impl Chats {
    /// The chats under `root` (`~/.claude/projects`).
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn transcripts(&self, only: Option<&str>) -> Vec<Found> {
        let mut out = Vec::new();
        let Ok(dirs) = fs::read_dir(&self.root) else {
            return out;
        };
        for dir in dirs.flatten() {
            let dir_name = dir.file_name().to_string_lossy().into_owned();
            if let Some(session) = only {
                let path = dir.path().join(format!("{session}.jsonl"));
                if let Ok(m) = fs::metadata(&path)
                    && m.is_file()
                {
                    out.push(Found {
                        path,
                        dir: dir_name,
                        session: session.to_owned(),
                        len: m.len(),
                        modified: m.modified().unwrap_or(UNIX_EPOCH),
                    });
                }
                continue;
            }
            let Ok(files) = fs::read_dir(dir.path()) else {
                continue;
            };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                let Some(session) = name.strip_suffix(".jsonl").filter(|s| is_id(s)) else {
                    continue;
                };
                let Ok(m) = f.metadata() else { continue };
                if m.is_file() {
                    out.push(Found {
                        path: f.path(),
                        dir: dir_name.clone(),
                        session: session.to_owned(),
                        len: m.len(),
                        modified: m.modified().unwrap_or(UNIX_EPOCH),
                    });
                }
            }
        }
        out
    }

    /// What the beginning and the end of a transcript say.
    fn info(&self, f: &Found) -> ChatInfo {
        if let Some((len, modified, info)) = self.lock().infos.get(&f.path)
            && *len == f.len
            && *modified == f.modified
        {
            return info.clone();
        }
        let info = read_ends(&f.path, f.len).unwrap_or_default();
        let mut s = self.lock();
        if s.infos.len() > 4 * MAX_CHATS as usize {
            s.infos.clear();
        }
        s.infos
            .insert(f.path.clone(), (f.len, f.modified, info.clone()));
        info
    }

    fn summary(&self, f: &Found, now_ms: u64) -> ChatSummary {
        let info = self.info(f);
        let session_dir = f.path.with_extension("");
        let title = read_small(&session_dir.join("custom-title.json"), MAX_META_BYTES)
            .and_then(|b| custom_title(&b))
            .or_else(|| info.best_title());
        let updated_ms = millis(f.modified);
        ChatSummary {
            session: f.session.clone(),
            dir: f.dir.clone(),
            project: info.cwd.clone(),
            title,
            last_prompt: info.last_prompt.or(info.first_prompt),
            updated_ms,
            bytes: f.len,
            agents: u32::try_from(agent_files(&session_dir).len()).unwrap_or(u32::MAX),
            active: now_ms.saturating_sub(updated_ms) < ACTIVE_WITHIN.as_millis() as u64,
        }
    }

    /// The chats, most recently changed first, at most `limit` ([`DEFAULT_CHATS`] when
    /// unset, never more than [`MAX_CHATS`]).
    pub fn list(&self, limit: Option<u32>, now_ms: u64) -> Vec<ChatSummary> {
        let limit = limit.unwrap_or(DEFAULT_CHATS).min(MAX_CHATS) as usize;
        let mut found = self.transcripts(None);
        found.sort_by_key(|f| std::cmp::Reverse(f.modified));
        found.truncate(limit);
        found.iter().map(|f| self.summary(f, now_ms)).collect()
    }

    /// Chat `session` with its subagents and workflow runs, and the transcript of the chat or
    /// of its subagent `agent`. Errors are for people.
    pub fn chat(
        &self,
        session: &str,
        agent: Option<&str>,
        now_ms: u64,
    ) -> Result<ChatDetail, String> {
        if !is_id(session) || agent.is_some_and(|a| !is_id(a)) {
            return Err("not a session or subagent id".to_owned());
        }
        let found = self
            .transcripts(Some(session))
            .into_iter()
            .max_by_key(|f| f.modified)
            .ok_or_else(|| format!("no chat {session}"))?;
        let chat = self.summary(&found, now_ms);
        let session_dir = found.path.with_extension("");
        let mut agents: Vec<(AgentSummary, PathBuf)> = agent_files(&session_dir)
            .into_iter()
            .map(|(path, workflow)| describe_agent(path, workflow, now_ms))
            .collect();
        agents.sort_by_key(|a| std::cmp::Reverse(a.0.updated_ms));
        let (path, sidechain) = match agent {
            Some(id) => (
                agents
                    .iter()
                    .find(|(a, _)| a.id == id)
                    .map(|(_, p)| p.clone())
                    .ok_or_else(|| format!("no subagent {id} in this chat"))?,
                true,
            ),
            None => (found.path.clone(), false),
        };
        let agents: Vec<AgentSummary> = agents.into_iter().map(|(a, _)| a).collect();
        let mut transcript = self.follow(&path, sidechain)?;
        if agent.is_none() {
            transcript.link_agents(&agents);
        }
        Ok(ChatDetail {
            chat,
            agents,
            workflows: workflows(&session_dir),
            agent: agent.map(str::to_owned),
            transcript,
        })
    }

    /// The transcript at `path`, reading only what was appended since it was last read.
    fn follow(
        &self,
        path: &Path,
        sidechain: bool,
    ) -> Result<claumaleon_control::Transcript, String> {
        let meta = fs::metadata(path).map_err(|e| format!("reading the transcript: {e}"))?;
        let (len, modified) = (meta.len(), meta.modified().unwrap_or(UNIX_EPOCH));
        let mut s = self.lock();
        let mut followed = match s.followed.iter().position(|f| f.path == path) {
            Some(i) => s.followed.remove(i),
            None => Followed {
                path: path.to_owned(),
                len: 0,
                modified: UNIX_EPOCH,
                builder: TranscriptBuilder::new(sidechain),
            },
        };
        drop(s);
        if len < followed.len {
            // Rewritten: read it again.
            followed.len = 0;
            followed.builder = TranscriptBuilder::new(sidechain);
        }
        if len != followed.len || modified != followed.modified {
            read_from(path, &mut followed).map_err(|e| format!("reading the transcript: {e}"))?;
            followed.modified = modified;
        }
        let view = followed.builder.view(VIEW_ITEMS, VIEW_BYTES);
        let mut s = self.lock();
        s.followed.push(followed);
        if s.followed.len() > CACHED_TRANSCRIPTS {
            s.followed.remove(0);
        }
        Ok(view)
    }
}

/// Feeds what follows `followed.len` to its builder, complete lines only.
fn read_from(path: &Path, followed: &mut Followed) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(followed.len))?;
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; READ_CHUNK];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        pending.extend_from_slice(&chunk[..n]);
        let used = followed.builder.push(&pending);
        followed.len += used as u64;
        pending.drain(..used);
        if pending.len() > claumaleon_transcript::MAX_LINE {
            // A line too long to read: skip it.
            followed.len += pending.len() as u64;
            pending.clear();
        }
    }
    Ok(())
}

/// What the first [`HEAD_BYTES`] and the last [`TAIL_BYTES`] of a transcript say.
fn read_ends(path: &Path, len: u64) -> std::io::Result<ChatInfo> {
    let mut file = File::open(path)?;
    let mut head = Vec::new();
    (&mut file).take(HEAD_BYTES).read_to_end(&mut head)?;
    let mut first = TranscriptBuilder::new(false);
    first.push(&head);
    let mut info = first.info().clone();
    if len > HEAD_BYTES {
        let start = len.saturating_sub(TAIL_BYTES).max(HEAD_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Vec::new();
        file.take(TAIL_BYTES).read_to_end(&mut tail)?;
        if let Some(nl) = tail.iter().position(|b| *b == b'\n') {
            let mut last = TranscriptBuilder::new(false);
            last.push(&tail[nl + 1..]);
            info = last.info().clone().or(info);
        }
    }
    Ok(info)
}

/// A chat's subagent transcripts, with the workflow run each belongs to.
fn agent_files(session_dir: &Path) -> Vec<(PathBuf, Option<String>)> {
    let mut out = Vec::new();
    let sub = session_dir.join("subagents");
    collect_agents(&sub, None, &mut out);
    if let Ok(runs) = fs::read_dir(sub.join("workflows")) {
        for run in runs.flatten() {
            let id = run.file_name().to_string_lossy().into_owned();
            if is_id(&id) {
                collect_agents(&run.path(), Some(id), &mut out);
            }
        }
    }
    out
}

fn collect_agents(dir: &Path, workflow: Option<String>, out: &mut Vec<(PathBuf, Option<String>)>) {
    let Ok(files) = fs::read_dir(dir) else { return };
    for f in files.flatten() {
        if out.len() >= MAX_AGENTS {
            return;
        }
        let name = f.file_name().to_string_lossy().into_owned();
        if name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".jsonl"))
            .is_some_and(is_id)
        {
            out.push((f.path(), workflow.clone()));
        }
    }
}

fn describe_agent(path: PathBuf, workflow: Option<String>, now_ms: u64) -> (AgentSummary, PathBuf) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let id = name
        .strip_prefix("agent-")
        .and_then(|n| n.strip_suffix(".jsonl"))
        .unwrap_or_default()
        .to_owned();
    let meta = fs::metadata(&path).ok();
    let updated_ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map_or(0, millis);
    let mut agent = AgentSummary {
        id,
        workflow,
        updated_ms,
        bytes: meta.map_or(0, |m| m.len()),
        active: now_ms.saturating_sub(updated_ms) < ACTIVE_WITHIN.as_millis() as u64,
        ..AgentSummary::default()
    };
    if let Some(bytes) = read_small(&path.with_extension("meta.json"), MAX_META_BYTES) {
        agent_meta(&bytes, &mut agent);
    }
    (agent, path)
}

/// A chat's workflow runs, newest first.
fn workflows(session_dir: &Path) -> Vec<WorkflowSummary> {
    let Ok(files) = fs::read_dir(session_dir.join("workflows")) else {
        return Vec::new();
    };
    let mut runs: Vec<(SystemTime, WorkflowSummary)> = files
        .flatten()
        .filter_map(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json").filter(|i| is_id(i))?.to_owned();
            let modified = f.metadata().ok()?.modified().unwrap_or(UNIX_EPOCH);
            let bytes = read_small(&f.path(), MAX_WORKFLOW_BYTES).unwrap_or_default();
            Some((modified, workflow(&id, &bytes)))
        })
        .take(MAX_AGENTS)
        .collect();
    runs.sort_by_key(|r| std::cmp::Reverse(r.0));
    runs.into_iter().map(|(_, w)| w).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use claumaleon_control::Item;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn line(kind: &str, content: &str) -> String {
        serde_json::json!({"type": kind, "cwd": "/Users/me/proj", "message": {"content": content}})
            .to_string()
            + "\n"
    }

    #[test]
    fn chats_their_subagents_and_transcripts_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("projects");
        let project = root.join("-Users-me-proj");
        let old = project.join("s-old.jsonl");
        write(&old, &line("user", "Old question"));
        std::thread::sleep(Duration::from_millis(20));
        let chat = project.join("s-new.jsonl");
        let call = serde_json::json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"toolu_1","name":"Agent","input":{"description":"Map it"}}]}});
        write(&chat, &format!("{}{call}\n", line("user", "Fix the bug")));
        write(
            &project.join("s-new/custom-title.json"),
            r#"{"customTitle":"Bug hunt"}"#,
        );
        let sub = project.join("s-new/subagents");
        write(&sub.join("agent-a1.jsonl"), &line("assistant", "Found it."));
        write(
            &sub.join("agent-a1.meta.json"),
            r#"{"agentType":"Explore","toolUseId":"toolu_1"}"#,
        );
        write(
            &sub.join("workflows/wf_1/agent-a2.jsonl"),
            &line("user", "Build"),
        );
        write(
            &project.join("s-new/workflows/wf_1.json"),
            r#"{"workflowName":"build","status":"completed"}"#,
        );
        write(&project.join("not a session.jsonl"), "");

        let chats = Chats::new(root);
        let now = millis(SystemTime::now());
        let list = chats.list(None, now);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].session, "s-new");
        assert_eq!(list[0].title.as_deref(), Some("Bug hunt"));
        assert_eq!(list[0].project.as_deref(), Some("/Users/me/proj"));
        assert_eq!(list[0].agents, 2);
        assert!(list[0].active);
        assert_eq!(list[1].last_prompt.as_deref(), Some("Old question"));
        assert_eq!(chats.list(Some(1), now).len(), 1);

        let detail = chats.chat("s-new", None, now).unwrap();
        assert_eq!(detail.agents.len(), 2);
        assert_eq!(detail.workflows[0].name.as_deref(), Some("build"));
        assert!(
            detail
                .agents
                .iter()
                .any(|a| a.id == "a2" && a.workflow.as_deref() == Some("wf_1"))
        );
        assert!(matches!(
            &detail.transcript.items[1],
            Item::Tool { agent: Some(a), .. } if a == "a1"
        ));

        // Followed as it grows.
        let mut f = fs::OpenOptions::new().append(true).open(&chat).unwrap();
        std::io::Write::write_all(&mut f, line("assistant", "Fixed.").as_bytes()).unwrap();
        drop(f);
        let again = chats.chat("s-new", None, now).unwrap();
        assert_eq!(again.transcript.items.len(), 3);

        let a1 = chats.chat("s-new", Some("a1"), now).unwrap();
        assert_eq!(a1.agent.as_deref(), Some("a1"));
        assert!(
            matches!(&a1.transcript.items[0], Item::Assistant { text, .. } if text == "Found it.")
        );

        assert!(chats.chat("s-new", Some("zz"), now).is_err());
        assert!(chats.chat("../etc", None, now).is_err());
        assert!(chats.chat("s-none", None, now).is_err());
    }
}
