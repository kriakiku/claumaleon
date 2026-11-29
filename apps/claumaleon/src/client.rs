//! CLI commands that talk to the daemon over the control socket.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result, bail};
use claumaleon_control::{
    AntigravityReport, ApiKey, ChatDetail, Item, MAX_RESPONSE_FRAME, OffloadState, Request,
    Response, Status, Step, decode_response, encode_request,
};
use claumaleon_route::{ModelPattern, Provider, ProviderId, Route, Target};
use claumaleon_usage::{Group, Limits, Quota, Report, Row, Window};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use zeroize::Zeroizing;

use crate::paths::Paths;
use crate::{AntigravityArgs, ProviderArgs};

async fn call(paths: &Paths, request: &Request) -> Result<Status> {
    match exchange(paths, request).await? {
        Response::Ok(status) => Ok(status),
        Response::Err(f) => bail!("{}", f.message),
        _ => bail!("the daemon answered something else"),
    }
}

async fn antigravity_call(paths: &Paths, request: &Request) -> Result<AntigravityReport> {
    match exchange(paths, request).await? {
        Response::Antigravity(r) => Ok(*r),
        Response::Err(f) => bail!("{}", f.message),
        _ => bail!("the daemon answered something else"),
    }
}

async fn exchange(paths: &Paths, request: &Request) -> Result<Response> {
    let stream = UnixStream::connect(&paths.socket).await.with_context(|| {
        format!(
            "cannot reach the daemon at {}; open Claumaleon.app to start it",
            paths.socket.display()
        )
    })?;
    let mut stream = BufReader::new(stream);
    stream.get_mut().write_all(&encode_request(request)).await?;
    let mut line = Vec::new();
    (&mut stream)
        .take(MAX_RESPONSE_FRAME as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if line.pop() != Some(b'\n') {
        bail!("the daemon closed the connection without an answer");
    }
    Ok(decode_response(&line)?)
}

fn print_status(s: &Status) {
    println!("active:    {}", s.active);
    println!("proxy:     {}", s.proxy_url);
    println!("ca:        {}", s.ca_cert);
    println!("available:");
    let mark = |t: &Target| if *t == s.active { "*" } else { " " };
    println!(
        "  {} {:<16} anthropic, on the subscription",
        mark(&Target::Subscription),
        Target::SUBSCRIPTION
    );
    for p in &s.providers {
        let key = if p.has_key {
            "key stored"
        } else {
            "key missing"
        };
        let target = Target::Provider(p.id.clone());
        println!(
            "  {} {:<16} {}  ({key})",
            mark(&target),
            p.id.as_str(),
            p.provider.url
        );
    }
    let claude = if s.claude.connected {
        "connected"
    } else {
        "not connected (claumaleon claude on)"
    };
    println!("claude:    {claude}");
    for c in &s.claude.conflicts {
        println!("           warning: env.{c} is set and may bypass the proxy");
    }
    if let Some(p) = &s.claude.problem {
        println!("           {p}");
    }
    if !s.routes.is_empty() {
        println!("routes:");
        for r in &s.routes {
            println!("  {:<24} -> {}", r.model.as_str(), r.target);
        }
    }
}

pub async fn status(paths: &Paths) -> Result<()> {
    print_status(&call(paths, &Request::Status).await?);
    Ok(())
}

pub async fn switch(paths: &Paths, target: Target) -> Result<()> {
    print_status(&call(paths, &Request::Switch { target }).await?);
    Ok(())
}

fn pairs(items: &[String], what: &str) -> Result<Vec<(String, String)>> {
    items
        .iter()
        .map(|i| match i.split_once('=') {
            Some((a, b)) if !a.is_empty() && !b.is_empty() => Ok((a.to_owned(), b.to_owned())),
            _ => bail!("{what} must look like A=B"),
        })
        .collect()
}

pub async fn add_provider(paths: &Paths, a: ProviderArgs) -> Result<()> {
    let provider = Provider {
        url: a.url,
        auth: a.auth,
        models: pairs(&a.models, "--model")?.into_iter().collect(),
        drop_tools: a.drop_tools,
        drop_betas: a.drop_betas,
        advisor: a.advisor,
        price_percent: a.price_percent,
    };
    let status = call(
        paths,
        &Request::PutProvider {
            id: a.id.clone(),
            provider,
        },
    )
    .await?;
    print_status(&status);
    if status.providers.iter().any(|p| p.id == a.id && !p.has_key) {
        println!("\nnext: claumaleon key set {}", a.id);
    }
    Ok(())
}

pub async fn remove_provider(paths: &Paths, id: ProviderId) -> Result<()> {
    print_status(&call(paths, &Request::RemoveProvider { id }).await?);
    Ok(())
}

pub fn parse_routes(items: &[String]) -> Result<Vec<Route>> {
    pairs(items, "a route")?
        .into_iter()
        .map(|(model, target)| {
            Ok(Route {
                model: ModelPattern::parse(&model)?,
                target: Target::parse(&target)?,
            })
        })
        .collect()
}

pub async fn set_routes(paths: &Paths, items: &[String]) -> Result<()> {
    let routes = parse_routes(items)?;
    print_status(&call(paths, &Request::SetRoutes { routes }).await?);
    Ok(())
}

/// Reads one line from stdin without echo on a terminal.
fn read_key() -> Result<ApiKey> {
    let tty = std::io::stdin().is_terminal();
    if tty {
        eprint!("API key: ");
        std::io::stderr().flush()?;
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    let mut line = Zeroizing::new(String::new());
    let read = std::io::stdin().lock().read_line(&mut line);
    if tty {
        let _ = std::process::Command::new("stty").arg("echo").status();
        eprintln!();
    }
    read?;
    let key = line.trim().to_owned();
    ApiKey::new(key).context("the key must be one line of visible ASCII")
}

pub async fn set_key(paths: &Paths, id: ProviderId) -> Result<()> {
    let key = read_key()?;
    print_status(&call(paths, &Request::SetKey { id, key }).await?);
    Ok(())
}

pub async fn connect_claude(paths: &Paths, enabled: bool) -> Result<()> {
    print_status(&call(paths, &Request::ConnectClaude { enabled }).await?);
    println!("\nrestart Claude Code to apply");
    Ok(())
}

pub async fn delete_key(paths: &Paths, id: ProviderId) -> Result<()> {
    print_status(&call(paths, &Request::DeleteKey { id }).await?);
    Ok(())
}

pub async fn usage(paths: &Paths, hours: u64) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let since_ms = u64::try_from(now)?.saturating_sub(hours.saturating_mul(3_600_000));
    let report = match exchange(paths, &Request::Usage { since_ms }).await? {
        Response::Usage(r) => r,
        Response::Err(f) => bail!("{}", f.message),
        _ => bail!("the daemon answered something else"),
    };
    print_usage(&report, hours);
    Ok(())
}

fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

fn row(label: &str, r: &Row) {
    let unpriced = if r.unpriced > 0 { " +unpriced" } else { "" };
    println!(
        "  {label:<28} {:>6} req {:>8} in {:>8} out {:>8} cache-w {:>8} cache-r  ${:.2}{unpriced}",
        r.requests,
        tokens(r.input),
        tokens(r.output),
        tokens(r.cache_write),
        tokens(r.cache_read),
        r.cost,
    );
}

fn groups(title: &str, gs: &[Group]) {
    if gs.is_empty() {
        return;
    }
    println!("{title}:");
    for g in gs {
        row(&g.key, &g.row);
    }
}

fn until(ms: u64, now_ms: u64) -> String {
    let mins = ms.saturating_sub(now_ms) / 60_000;
    match mins {
        0..60 => format!("{mins}m"),
        60..1440 => format!("{}h {}m", mins / 60, mins % 60),
        _ => format!("{}d {}h", mins / 1440, mins % 1440 / 60),
    }
}

fn quota(name: &str, q: &Quota, now_ms: u64) {
    println!("{name}:");
    for l in &q.limits {
        let window = match l.window {
            Window::FiveHours => "5 h",
            Window::Week => "week",
        };
        let left = (100.0 - l.used * 100.0).max(0.0);
        let resets = l
            .resets_at_ms
            .map(|t| format!(", resets in {}", until(t, now_ms)))
            .unwrap_or_default();
        println!("  {:<28} {window:<5} {left:>5.1}% left{resets}", l.group);
    }
    if let Some(e) = &q.error {
        println!("  ({e})");
    } else if q.limits.is_empty() {
        println!("  (not read yet)");
    }
}

fn print_limits(l: &Limits) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    quota("Claude subscription limits", &l.claude, now_ms);
    quota("Antigravity limits", &l.antigravity, now_ms);
}

fn print_usage(r: &Report, hours: u64) {
    print_limits(&r.limits);
    println!("last {hours} h (estimated at API list prices):");
    row("total", &r.totals);
    groups("by provider", &r.by_target);
    groups("by model", &r.by_model);
    groups("by kind", &r.by_kind);
    if !r.by_session.is_empty() {
        println!("by chat:");
        for s in r.by_session.iter().take(10) {
            let name = s.project.as_deref().unwrap_or(&s.session);
            let name = name.rsplit('/').next().unwrap_or(name);
            row(name, &s.row);
        }
    }
}

fn on(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn print_antigravity(s: &Status, r: &AntigravityReport, all: bool) {
    let a = &s.antigravity;
    println!(
        "compact: {}  advisor: {}  explore: {}  plan: {}  utility: {}  auto-approve: {}",
        on(a.compact),
        on(a.advisor),
        on(a.explore),
        on(a.plan),
        on(a.utility),
        on(a.auto_approve)
    );
    println!(
        "general: {}  claude-tools for explore/plan: {}",
        on(a.general),
        on(a.claude_tools)
    );
    println!(
        "sign-in: {}{}",
        if a.api_key {
            "Gemini API key"
        } else {
            "Google account"
        },
        if s.gemini_key {
            " (a Gemini API key is stored)"
        } else {
            ""
        }
    );
    let aliases = r
        .agent
        .as_ref()
        .map(|g| g.aliases.as_slice())
        .unwrap_or_default();
    let shown = |task: claumaleon_route::TaskModel| {
        let model = match aliases.iter().find(|c| c.value == task.model) {
            Some(c) => format!("{} ({})", task.model, c.name),
            None => task.model,
        };
        format!("{model}, thinking {}", task.thought_level)
    };
    let chain = |tasks: Vec<claumaleon_route::TaskModel>| {
        tasks
            .into_iter()
            .map(shown)
            .collect::<Vec<_>>()
            .join("; then ")
    };
    println!(
        "files:   {}",
        if a.project_files {
            "the project's files may be read (never changed)"
        } else {
            "none; the transcript only"
        }
    );
    let home = std::env::var("HOME").ok();
    let more = a.extra_read_dirs(home.as_deref());
    if !more.is_empty() {
        println!(
            "also:    {} (read whenever files are, if they exist)",
            more.join(", ")
        );
    }
    if a.project_files || a.explore || a.plan {
        println!(
            "run:     {}",
            if a.read_commands() {
                "commands that only read (git log, grep, …), sandboxed, whenever files are read"
            } else {
                "no commands"
            }
        );
    }
    println!("compact: {}", chain(a.compact_chain()));
    println!("advisor: {}", chain(a.advisor_chain()));
    println!(
        "explore: {} (reads the project's files)",
        chain(a.explore_chain())
    );
    println!(
        "plan:    {} (reads the project's files)",
        chain(a.plan_chain())
    );
    if a.general {
        println!(
            "general: the explore models; changes files and runs commands only through Claude \
             Code's tools, as Claude Code allows"
        );
    }
    println!(
        "utility: {} (titles, labels, recaps; never asked about)",
        chain(a.utility_chain())
    );
    println!(
        "limits:  a model is passed over below {:.0}% of its Antigravity limits left, 5-hour or weekly",
        a.min_left_fraction() * 100.0
    );
    if let Some(g) = &r.agent {
        match &g.error {
            Some(e) => println!("agent:   {e}"),
            None if g.signing_in => println!("agent:   signing in (finish it in the browser)"),
            None if g.signed_in == Some(false) => {
                println!("agent:   not signed in (claumaleon antigravity login)")
            }
            None => println!(
                "agent:   agy {} ({}), {} models",
                g.version.as_deref().unwrap_or("?"),
                g.plan.as_deref().unwrap_or("unknown plan"),
                g.models.len()
            ),
        }
        if all {
            let values = |cs: &[claumaleon_control::AgentChoice]| {
                cs.iter()
                    .map(|c| c.value.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            println!("models:  {}", values(&g.models));
            let aliases = g
                .aliases
                .iter()
                .map(|c| format!("{} -> {}", c.value, c.name))
                .collect::<Vec<_>>()
                .join(", ");
            println!("aliases: {aliases}");
            println!("levels:  {}", values(&g.thought_levels));
        }
    }
    if r.entries.is_empty() {
        println!("no requests handed over yet");
        return;
    }
    println!("history (newest first):");
    for e in r.entries.iter().take(if all { usize::MAX } else { 20 }) {
        let state = format!("{:?}", e.state).to_lowercase();
        let project = e.project.as_deref().unwrap_or("-");
        let project = project.rsplit('/').next().unwrap_or(project);
        println!(
            "  #{:<4} {:<8} {:<9} {:<20} {:>8} in {:>8} out {:>6.1}s  {}",
            e.id,
            match e.agent.as_deref() {
                Some(claumaleon_route::offload::GENERAL_AGENT) => "general".to_owned(),
                Some(a) => a.to_owned(),
                None => format!("{:?}", e.kind).to_lowercase(),
            },
            state,
            project,
            tokens(e.tokens.input),
            tokens(e.tokens.output),
            e.duration_ms as f64 / 1000.0,
            e.error.as_deref().unwrap_or_default(),
        );
    }
    let waiting: Vec<_> = r
        .entries
        .iter()
        .filter(|e| e.state == OffloadState::Pending)
        .map(|e| e.id)
        .collect();
    if !waiting.is_empty() {
        println!("\nwaiting: {waiting:?}; claumaleon antigravity approve ID (or reject ID)");
    }
}

fn switch_flag(v: Option<String>, current: bool) -> bool {
    v.map_or(current, |v| v == "on")
}

/// Empty or `default` means the built-in default.
fn choice(v: Option<String>, current: Option<String>) -> Option<String> {
    match v {
        Some(v) if v.is_empty() || v == "default" => None,
        Some(v) => Some(v),
        None => current,
    }
}

pub async fn antigravity(paths: &Paths, args: AntigravityArgs) -> Result<()> {
    use crate::AntigravityCommand as C;
    let report = match args.command {
        None => antigravity_call(paths, &Request::Antigravity).await?,
        Some(C::Set(set)) => {
            let crate::AntigravitySet {
                compact,
                advisor,
                auto_approve,
                api_key,
                project_files,
                read_dir,
                forget_read_dir,
                claude_dirs,
                read_commands,
                compact_model,
                compact_thinking,
                advisor_model,
                advisor_thinking,
                explore,
                general,
                claude_tools,
                explore_model,
                explore_thinking,
                compact_fallback_model,
                compact_fallback_thinking,
                advisor_fallback_model,
                advisor_fallback_thinking,
                explore_fallback_model,
                explore_fallback_thinking,
                plan,
                utility,
                plan_model,
                plan_thinking,
                utility_model,
                utility_thinking,
                plan_fallback_model,
                plan_fallback_thinking,
                utility_fallback_model,
                utility_fallback_thinking,
                min_left,
            } = *set;
            let a = call(paths, &Request::Status).await?.antigravity;
            let min_left = match choice(min_left, a.min_left.map(|m| m.to_string())) {
                Some(m) => Some(
                    m.parse::<u8>()
                        .ok()
                        .filter(|m| *m <= 100)
                        .context("--min-left is a percentage from 0 to 100")?,
                ),
                None => None,
            };
            let mut read_dirs = a.read_dirs.clone();
            for dir in &forget_read_dir {
                let full = std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
                let canonical = dir.canonicalize().ok();
                read_dirs.retain(|d| {
                    let d = std::path::Path::new(d);
                    d != full && Some(d) != canonical.as_deref()
                });
            }
            for dir in &read_dir {
                let dir = dir
                    .canonicalize()
                    .with_context(|| format!("{}", dir.display()))?;
                anyhow::ensure!(dir.is_dir(), "{} is not a directory", dir.display());
                if let Some(home) = std::env::var_os("HOME")
                    .and_then(|h| std::path::Path::new(&h).canonicalize().ok())
                {
                    anyhow::ensure!(
                        !home.starts_with(&dir),
                        "{} holds the home directory: Antigravity would see every file",
                        dir.display()
                    );
                }
                let dir = dir
                    .to_str()
                    .with_context(|| format!("{} is not UTF-8", dir.display()))?
                    .to_owned();
                claumaleon_route::check_read_dir(&dir)
                    .with_context(|| format!("{dir} cannot be read by Antigravity"))?;
                if !read_dirs.contains(&dir) {
                    read_dirs.push(dir);
                }
            }
            let claude_dirs = match claude_dirs.as_deref() {
                Some("off") => Some(false),
                Some(_) => None,
                None => a.claude_dirs,
            };
            let read_commands = match read_commands.as_deref() {
                Some("off") => Some(false),
                Some(_) => None,
                None => a.read_commands,
            };
            let settings = claumaleon_route::Antigravity {
                read_dirs,
                claude_dirs,
                read_commands,
                compact: switch_flag(compact, a.compact),
                advisor: switch_flag(advisor, a.advisor),
                explore: switch_flag(explore, a.explore),
                plan: switch_flag(plan, a.plan),
                general: switch_flag(general, a.general),
                claude_tools: switch_flag(claude_tools, a.claude_tools),
                utility: switch_flag(utility, a.utility),
                plan_model: choice(plan_model, a.plan_model),
                plan_thought_level: choice(plan_thinking, a.plan_thought_level),
                utility_model: choice(utility_model, a.utility_model),
                utility_thought_level: choice(utility_thinking, a.utility_thought_level),
                plan_fallback_model: choice(plan_fallback_model, a.plan_fallback_model),
                plan_fallback_thought_level: choice(
                    plan_fallback_thinking,
                    a.plan_fallback_thought_level,
                ),
                utility_fallback_model: choice(utility_fallback_model, a.utility_fallback_model),
                utility_fallback_thought_level: choice(
                    utility_fallback_thinking,
                    a.utility_fallback_thought_level,
                ),
                auto_approve: switch_flag(auto_approve, a.auto_approve),
                api_key: switch_flag(api_key, a.api_key),
                project_files: switch_flag(project_files, a.project_files),
                compact_model: choice(compact_model, a.compact_model),
                compact_thought_level: choice(compact_thinking, a.compact_thought_level),
                advisor_model: choice(advisor_model, a.advisor_model),
                advisor_thought_level: choice(advisor_thinking, a.advisor_thought_level),
                explore_model: choice(explore_model, a.explore_model),
                explore_thought_level: choice(explore_thinking, a.explore_thought_level),
                compact_fallback_model: choice(compact_fallback_model, a.compact_fallback_model),
                compact_fallback_thought_level: choice(
                    compact_fallback_thinking,
                    a.compact_fallback_thought_level,
                ),
                advisor_fallback_model: choice(advisor_fallback_model, a.advisor_fallback_model),
                advisor_fallback_thought_level: choice(
                    advisor_fallback_thinking,
                    a.advisor_fallback_thought_level,
                ),
                explore_fallback_model: choice(explore_fallback_model, a.explore_fallback_model),
                explore_fallback_thought_level: choice(
                    explore_fallback_thinking,
                    a.explore_fallback_thought_level,
                ),
                min_left,
                ..Default::default()
            };
            call(
                paths,
                &Request::SetAntigravity {
                    settings: Box::new(settings),
                },
            )
            .await?;
            antigravity_call(paths, &Request::Antigravity).await?
        }
        Some(C::Approve { id }) => {
            antigravity_call(paths, &Request::DecideOffload { id, approve: true }).await?
        }
        Some(C::Reject { id }) => {
            antigravity_call(paths, &Request::DecideOffload { id, approve: false }).await?
        }
        Some(C::Probe) => antigravity_call(paths, &Request::ProbeAntigravity).await?,
        Some(C::Login) => {
            antigravity_call(paths, &Request::SignInAntigravity).await?;
            eprintln!("finish the sign-in in your browser…");
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let r = antigravity_call(paths, &Request::Antigravity).await?;
                if !r.agent.as_ref().is_some_and(|a| a.signing_in) {
                    break r;
                }
            }
        }
        Some(C::Logout) => antigravity_call(paths, &Request::SignOutAntigravity).await?,
        Some(C::Key { action }) => {
            if action == "set" {
                let key = read_key()?;
                call(paths, &Request::SetGeminiKey { key }).await?;
            } else {
                call(paths, &Request::DeleteGeminiKey).await?;
            }
            antigravity_call(paths, &Request::Antigravity).await?
        }
        Some(C::Clear) => antigravity_call(paths, &Request::ClearOffloads).await?,
        Some(C::Show { id }) => {
            let r = antigravity_call(paths, &Request::Antigravity).await?;
            let e = r
                .entries
                .iter()
                .find(|e| e.id == id)
                .context("no such entry")?;
            if let Some(model) = &e.agent_model {
                println!("answered by {model}");
            }
            if let Some(why) = &e.fallback {
                println!("fell back because {why}");
            }
            if let Some(dir) = &e.files {
                println!("could read {dir}; {} tool call(s)", e.tool_calls);
            }
            if !e.read_dirs.is_empty() {
                println!("and also {}", e.read_dirs.join(", "));
            }
            println!(
                "--- prompt ({} bytes) ---\n{}",
                e.prompt_bytes, e.prompt_preview
            );
            if !e.steps.is_empty() {
                println!("--- steps ---");
                print_steps(&e.steps);
            }
            println!(
                "--- answer ({} bytes) ---\n{}",
                e.answer_bytes,
                e.answer.as_deref().unwrap_or("(none)")
            );
            if let Some(error) = &e.error {
                println!("--- error ---\n{error}");
            }
            return Ok(());
        }
    };
    let status = call(paths, &Request::Status).await?;
    print_antigravity(&status, &report, args.all);
    Ok(())
}

fn print_steps(steps: &[Step]) {
    for s in steps {
        match s {
            Step::Thought { text } => println!("[thinks] {}", text.trim()),
            Step::Message { text } => println!("[writes] {}", text.trim()),
            Step::Tool {
                title,
                kind,
                status,
                paths,
                denied,
                ..
            } => {
                let refused = if *denied { ", refused" } else { "" };
                println!("[{kind}] {title} ({status}{refused})");
                for p in paths {
                    println!("         {p}");
                }
            }
            Step::Cut => println!("[… later steps not kept]"),
        }
    }
}

fn ago(ms: u64, now_ms: u64) -> String {
    let mins = now_ms.saturating_sub(ms) / 60_000;
    match mins {
        0 => "now".to_owned(),
        1..60 => format!("{mins}m ago"),
        60..1440 => format!("{}h ago", mins / 60),
        _ => format!("{}d ago", mins / 1440),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Lists Claude Code's chats, or shows one (`session`) or one of its subagents (`agent`).
pub async fn chats(
    paths: &Paths,
    session: Option<String>,
    agent: Option<String>,
    limit: Option<u32>,
) -> Result<()> {
    let now = now_ms();
    let Some(session) = session else {
        let list = match exchange(paths, &Request::Chats { limit }).await? {
            Response::Chats(l) => l,
            Response::Err(f) => bail!("{}", f.message),
            _ => bail!("the daemon answered something else"),
        };
        for c in list {
            let project = c.project.as_deref().unwrap_or(&c.dir);
            let project = project.rsplit('/').next().unwrap_or(project);
            let title = c
                .title
                .or(c.last_prompt)
                .unwrap_or_else(|| "(untitled)".into());
            println!(
                "{} {:<36} {:>8}  {:<18} {:>3} agents  {}",
                if c.active { "●" } else { " " },
                c.session,
                ago(c.updated_ms, now),
                project,
                c.agents,
                title.chars().take(60).collect::<String>(),
            );
        }
        return Ok(());
    };
    let detail = match exchange(paths, &Request::Chat { session, agent }).await? {
        Response::Chat(d) => d,
        Response::Err(f) => bail!("{}", f.message),
        _ => bail!("the daemon answered something else"),
    };
    print_chat(&detail, now);
    Ok(())
}

fn print_chat(d: &ChatDetail, now: u64) {
    let c = &d.chat;
    println!(
        "{} — {}",
        c.title.as_deref().unwrap_or("(untitled)"),
        c.project.as_deref().unwrap_or(&c.dir)
    );
    if !d.agents.is_empty() {
        println!("subagents (newest first):");
        for a in &d.agents {
            println!(
                "  {} {:<18} {:>8}  {:<18} {}{}",
                if a.active { "●" } else { " " },
                a.id,
                ago(a.updated_ms, now),
                a.agent_type.as_deref().unwrap_or("?"),
                a.description.as_deref().unwrap_or_default(),
                a.workflow
                    .as_deref()
                    .map(|w| format!(" [{w}]"))
                    .unwrap_or_default(),
            );
        }
    }
    match &d.agent {
        Some(a) => println!("--- subagent {a} ---"),
        None => println!("--- chat ---"),
    }
    if d.transcript.earlier > 0 {
        println!("[… {} earlier items]", d.transcript.earlier);
    }
    let short = |s: &str, n: usize| -> String {
        let s: String = s.chars().take(n).collect();
        s.replace('\n', "\n    ")
    };
    for item in &d.transcript.items {
        match item {
            Item::User { text, .. } => println!("> {}", short(text, 2000)),
            Item::Assistant { text, .. } => println!("{}", short(text, 4000)),
            Item::Thinking { text } if text.is_empty() => println!("[thinks]"),
            Item::Thinking { text } => println!("[thinks] {}", short(text, 300)),
            Item::Tool {
                name,
                summary,
                result,
                error,
                agent,
                ..
            } => {
                let state = match (result, error) {
                    (None, _) => " (running)",
                    (Some(_), true) => " (error)",
                    _ => "",
                };
                let started = agent
                    .as_deref()
                    .map(|a| format!(" -> subagent {a}"))
                    .unwrap_or_default();
                println!("[{name}] {summary}{state}{started}");
            }
            Item::Note { text } => println!("[note] {}", short(text, 120)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_parse() {
        let r = parse_routes(&["claude-haiku-*=subscription".into(), "x=relay".into()]).unwrap();
        assert_eq!(r[0].target, Target::Subscription);
        assert_eq!(
            r[1].target,
            Target::Provider(ProviderId::parse("relay").unwrap())
        );
        assert!(parse_routes(&["nope".into()]).is_err());
        assert!(parse_routes(&["a=".into()]).is_err());
        assert!(parse_routes(&["a=Bad Id".into()]).is_err());
    }
}
