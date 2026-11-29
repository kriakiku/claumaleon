//! Where claumaleon keeps its files.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use claumaleon_secrets_keychain::DEFAULT_SERVICE;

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
    /// The sockets of the tasks given Claude Code's tools (one each).
    pub bridges: PathBuf,
    /// The daemon's log when it runs under launchd.
    pub log: PathBuf,
    /// Claude Code's user settings.
    pub claude_settings: PathBuf,
    /// The Keychain service of this installation's secrets (CA key, API keys): the default
    /// one, or one of its own for a `CLAUMALEON_HOME`, so a trial never replaces the CA key
    /// the installed app and Claude Code rely on.
    pub keychain_service: String,
}

impl Paths {
    pub fn resolve() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        let (dir, keychain_service) = match std::env::var_os("CLAUMALEON_HOME") {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                let service = service_for(&dir);
                (dir, service)
            }
            None => (
                home.join("Library/Application Support/claumaleon"),
                DEFAULT_SERVICE.to_owned(),
            ),
        };
        Ok(Self {
            keychain_service,
            config: dir.join("config.toml"),
            ca_cert: dir.join("ca.pem"),
            socket: dir.join("control.sock"),
            bridges: dir.join("bridges"),
            usage: dir.join("usage.jsonl"),
            antigravity: dir.join("antigravity.json"),
            antigravity_workspace: dir.join("antigravity-workspace"),
            log: home.join("Library/Logs/claumaleon.log"),
            claude_settings: home.join(".claude/settings.json"),
            dir,
        })
    }
}

/// The Keychain service for secrets of the installation in `dir`: the default service with
/// a stable FNV-1a hash of the path.
fn service_for(dir: &Path) -> String {
    let hash = dir
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{DEFAULT_SERVICE}.home-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_homes_get_their_own_keychain_service() {
        let a = service_for(Path::new("/private/tmp/cm-home"));
        assert!(
            a.starts_with("dev.kriakiku.claumaleon.home-") && a.len() == 45,
            "{a}"
        );
        assert_eq!(a, service_for(Path::new("/private/tmp/cm-home")));
        assert_ne!(a, service_for(Path::new("/private/tmp/other")));
        assert_ne!(a, DEFAULT_SERVICE);
    }
}
