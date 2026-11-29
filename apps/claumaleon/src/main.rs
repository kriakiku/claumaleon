//! claumaleon: keeps Claude Code on its subscription and sends inference wherever you choose.
//!
//! `claumaleon run` is the daemon: Claumaleon.app registers it as a LaunchAgent (the binary
//! ships inside the app as `claumaleond`). Every other command is a client of the daemon's
//! control socket, for people who prefer a terminal to the menu bar.

mod agent;
mod client;
mod limits;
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
    /// Hand Claude Code's compaction, advisor and read-only subagent requests to Antigravity
    /// (`agy acp`), and
    /// approve or refuse them; without a subcommand, the settings and the history.
    Antigravity(AntigravityArgs),
    /// Token usage and estimated cost by provider, model, kind of task and chat.
    Usage {
        /// The period, in hours back from now.
        #[arg(long, default_value_t = 24)]
        hours: u64,
    },
}

#[derive(Args)]
struct AntigravityArgs {
    #[command(subcommand)]
    command: Option<AntigravityCommand>,
    /// Show the whole history, not the latest 20.
    #[arg(long, global = true)]
    all: bool,
}

/// The options of `antigravity set`.
#[derive(Args)]
struct AntigravitySet {
    /// Hand compaction over: `on` or `off`.
    #[arg(long, value_parser = ["on", "off"])]
    compact: Option<String>,
    /// Hand advisor consultations over: `on` or `off`.
    #[arg(long, value_parser = ["on", "off"])]
    advisor: Option<String>,
    /// Hand read-only subagents (Explore, Plan) over; they always read the project's
    /// files: `on` or `off`.
    #[arg(long, value_parser = ["on", "off"])]
    explore: Option<String>,
    /// Run handed-over requests without asking: `on` or `off`.
    #[arg(long, value_parser = ["on", "off"])]
    auto_approve: Option<String>,
    /// Sign in with the stored Gemini API key (`on`) or the Google account (`off`).
    #[arg(long, value_parser = ["on", "off"])]
    api_key: Option<String>,
    /// Let Antigravity read (only read) the project's files: `on` or `off`.
    #[arg(long, value_parser = ["on", "off"])]
    project_files: Option<String>,
    /// The model for compaction (see `probe --all`), or a `…-latest` alias such as
    /// `gemini-neon-latest`; `default` for gemini-neon-latest.
    #[arg(long)]
    compact_model: Option<String>,
    /// The thinking level for compaction; `default` for low.
    #[arg(long)]
    compact_thinking: Option<String>,
    /// The model for advisor consultations, or an alias such as `claude-opus-latest`;
    /// `default` for gemini-neon-latest.
    #[arg(long)]
    advisor_model: Option<String>,
    /// The thinking level for advisor consultations; `default` for high.
    #[arg(long)]
    advisor_thinking: Option<String>,
    /// The model for read-only subagents, or an alias such as `gemini-carbon-latest`;
    /// `default` for gemini-neon-latest.
    #[arg(long)]
    explore_model: Option<String>,
    /// The thinking level for read-only subagents; `default` for high.
    #[arg(long)]
    explore_thinking: Option<String>,
}

#[derive(Subcommand)]
enum AntigravityCommand {
    /// Change what is handed over; options left out keep their value.
    Set(Box<AntigravitySet>),
    /// Let a waiting request go to Antigravity.
    Approve {
        /// The entry's number.
        id: u64,
    },
    /// Send a waiting request the usual way.
    Reject {
        /// The entry's number.
        id: u64,
    },
    /// Print an entry's prompt preview and answer.
    Show {
        /// The entry's number.
        id: u64,
    },
    /// Start the agent once to check it and list its models.
    Probe,
    /// Sign Antigravity in with a Google account in the browser (waits until it is done).
    Login,
    /// Sign Antigravity out (also Gemini.app and `agy`, which share the sign-in).
    Logout,
    /// Store (`set`, read from stdin) or delete (`delete`) the Gemini API key.
    Key {
        /// `set` or `delete`.
        #[arg(value_parser = ["set", "delete"])]
        action: String,
    },
    /// Forget the finished entries.
    Clear,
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
            Command::Antigravity(a) => client::antigravity(&paths, a).await,
            Command::Usage { hours } => client::usage(&paths, hours).await,
        }
    })
}
