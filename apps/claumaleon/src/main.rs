//! claumaleon: keeps Claude Code on its subscription and sends inference wherever you choose.
//!
//! `claumaleon run` is the daemon: Claumaleon.app registers it as a LaunchAgent (the binary
//! ships inside the app as `claumaleond`). Every other command is a client of the daemon's
//! control socket, for people who prefer a terminal to the menu bar.

mod client;
mod paths;
mod run;

use std::net::SocketAddr;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use claumaleon_route::{AdvisorMode, AuthScheme, ProviderId, Target};

/// The proxy's default listen address.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8789";

#[derive(Parser)]
#[command(
    name = "claumaleon",
    version,
    about = "Route Claude Code's inference between providers"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in the foreground: the proxy and the control socket.
    Run {
        /// Where the proxy listens.
        #[arg(long, default_value = DEFAULT_LISTEN)]
        listen: SocketAddr,
    },
    /// Show the active target, providers and routes.
    Status,
    /// Send inference to a provider, or `subscription` for Anthropic on the subscription.
    Switch {
        /// `subscription` or a provider id.
        target: Target,
    },
    /// Add, replace or remove providers.
    #[command(subcommand)]
    Provider(ProviderCommand),
    /// Store or delete a provider's API key (kept in the login Keychain by the daemon).
    #[command(subcommand)]
    Key(KeyCommand),
    /// Replace the per-model routes: `MODEL_PATTERN=TARGET`, tried in order; none clears them.
    Routes {
        /// Routes like `claude-haiku-*=subscription`.
        routes: Vec<String>,
    },
    /// Point Claude Code at the proxy (`on`) or stop doing so (`off`).
    Claude {
        /// `on` or `off`.
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Token usage and estimated cost by provider, model, kind of task and chat.
    Usage {
        /// The period, in hours back from now.
        #[arg(long, default_value_t = 24)]
        hours: u64,
    },
}

#[derive(Subcommand)]
enum ProviderCommand {
    /// Add or replace a provider (its key is kept).
    Add(ProviderArgs),
    /// Remove a provider and its key.
    Remove {
        /// The provider id.
        id: ProviderId,
    },
}

#[derive(Args)]
struct ProviderArgs {
    /// The provider id: lowercase letters, digits and `-`.
    id: ProviderId,
    /// Base URL of its Anthropic-compatible API.
    #[arg(long)]
    url: String,
    /// How it takes the key: `bearer` or `x-api-key`.
    #[arg(long, value_parser = parse_auth)]
    auth: AuthScheme,
    /// Model rename `FROM=TO` (repeatable).
    #[arg(long = "model")]
    models: Vec<String>,
    /// Tool type prefix the provider cannot serve (repeatable).
    #[arg(long = "drop-tool")]
    drop_tools: Vec<String>,
    /// anthropic-beta prefix to remove (repeatable).
    #[arg(long = "drop-beta")]
    drop_betas: Vec<String>,
    /// Anthropic's advisor tool: `pass` it on, `emulate` it in the proxy, or `drop` it.
    #[arg(long, default_value = "pass", value_parser = parse_advisor)]
    advisor: AdvisorMode,
    /// The provider's price as a percentage of Anthropic's list price, for cost estimates.
    #[arg(long, default_value_t = 100)]
    price_percent: u32,
}

#[derive(Subcommand)]
enum KeyCommand {
    /// Read a key from stdin (hidden on a terminal) and store it.
    Set {
        /// The provider id.
        id: ProviderId,
    },
    /// Delete a provider's key.
    Delete {
        /// The provider id.
        id: ProviderId,
    },
}

fn parse_auth(s: &str) -> Result<AuthScheme, String> {
    match s {
        "bearer" => Ok(AuthScheme::Bearer),
        "x-api-key" => Ok(AuthScheme::XApiKey),
        _ => Err("expected `bearer` or `x-api-key`".into()),
    }
}

fn parse_advisor(s: &str) -> Result<AdvisorMode, String> {
    match s {
        "pass" => Ok(AdvisorMode::Pass),
        "emulate" => Ok(AdvisorMode::Emulate),
        "drop" => Ok(AdvisorMode::Drop),
        _ => Err("expected `pass`, `emulate` or `drop`".into()),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let paths = paths::Paths::resolve()?;
    runtime.block_on(async move {
        match cli.command {
            Command::Run { listen } => run::run(&paths, listen).await,
            Command::Status => client::status(&paths).await,
            Command::Switch { target } => client::switch(&paths, target).await,
            Command::Provider(ProviderCommand::Add(a)) => client::add_provider(&paths, a).await,
            Command::Provider(ProviderCommand::Remove { id }) => {
                client::remove_provider(&paths, id).await
            }
            Command::Key(KeyCommand::Set { id }) => client::set_key(&paths, id).await,
            Command::Key(KeyCommand::Delete { id }) => client::delete_key(&paths, id).await,
            Command::Routes { routes } => client::set_routes(&paths, &routes).await,
            Command::Claude { state } => client::connect_claude(&paths, state == "on").await,
            Command::Usage { hours } => client::usage(&paths, hours).await,
        }
    })
}
