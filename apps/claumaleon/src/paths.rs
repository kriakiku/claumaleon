//! Where claumaleon keeps its files.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// The files of one installation. `CLAUMALEON_HOME` overrides the directory (tests, trials).
pub struct Paths {
    /// `~/Library/Application Support/claumaleon`, private to the user.
    pub dir: PathBuf,
    /// The routing configuration.
    pub config: PathBuf,
    /// The CA certificate (public).
    pub ca_cert: PathBuf,
    /// The usage log, one JSON line per inference request.
    pub usage: PathBuf,
    /// The history of requests handed to Antigravity.
    pub antigravity: PathBuf,
    /// The empty directory Antigravity works in.
    pub antigravity_workspace: PathBuf,
    /// The control socket.
    pub socket: PathBuf,
    /// The daemon's log when it runs under launchd.
    pub log: PathBuf,
    /// Claude Code's user settings.
    pub claude_settings: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let dir = match std::env::var_os("CLAUMALEON_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => home.join("Library/Application Support/claumaleon"),
        };
        Ok(Self {
            config: dir.join("config.toml"),
            ca_cert: dir.join("ca.pem"),
            socket: dir.join("control.sock"),
            usage: dir.join("usage.jsonl"),
            antigravity: dir.join("antigravity.json"),
            antigravity_workspace: dir.join("antigravity-workspace"),
            log: home.join("Library/Logs/claumaleon.log"),
            claude_settings: home.join(".claude/settings.json"),
            dir,
        })
    }
}
