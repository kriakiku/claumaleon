//! CLI commands that talk to the daemon over the control socket.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result, bail};
use claumaleon_control::{
    ApiKey, MAX_RESPONSE_FRAME, Request, Response, Status, decode_response, encode_request,
};
use claumaleon_route::{ModelPattern, Provider, ProviderId, Route, Target};
use claumaleon_usage::{Group, Report, Row};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use zeroize::Zeroizing;

use crate::ProviderArgs;
use crate::paths::Paths;

async fn call(paths: &Paths, request: &Request) -> Result<Status> {
    match exchange(paths, request).await? {
        Response::Ok(status) => Ok(status),
        Response::Usage(_) => bail!("the daemon answered with a usage report"),
        Response::Err(f) => bail!("{}", f.message),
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
        Response::Ok(_) => bail!("the daemon answered with a status"),
        Response::Err(f) => bail!("{}", f.message),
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

fn print_usage(r: &Report, hours: u64) {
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
