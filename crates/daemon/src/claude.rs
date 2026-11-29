//! Claude Code's user settings (`~/.claude/settings.json`).
//!
//! Claude Code reads `env` from this file, and it wins over the process environment; the
//! desktop app's Code tab runs the same Claude Code and reads the same file. The CA is trusted
//! only through `NODE_EXTRA_CA_CERTS`, never system-wide. Only `env.HTTPS_PROXY` and
//! `env.NODE_EXTRA_CA_CERTS` are ever written; key order and every other setting are kept.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use claumaleon_control::ClaudeLink;
use serde_json::{Map, Value};

/// The largest settings file read, in bytes.
pub const MAX_SETTINGS_BYTES: usize = 1024 * 1024;

const PROXY: &str = "HTTPS_PROXY";
const CA: &str = "NODE_EXTRA_CA_CERTS";

/// Settings that send Claude Code somewhere else than the proxy.
const CONFLICTING: [&str; 3] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
];

/// Why the settings could not be used. Carries no file content.
#[derive(Debug, thiserror::Error)]
pub enum ClaudeError {
    /// The file is larger than [`MAX_SETTINGS_BYTES`].
    #[error("Claude Code settings are larger than {MAX_SETTINGS_BYTES} bytes")]
    TooLarge,
    /// The file is not a JSON object with an object `env`.
    #[error("Claude Code settings are not valid JSON settings; fix ~/.claude/settings.json")]
    Invalid,
    /// The file system refused.
    #[error("Claude Code settings: {0}")]
    Io(std::io::ErrorKind),
}

impl From<std::io::Error> for ClaudeError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.kind())
    }
}

/// What the proxy expects in the settings.
#[derive(Debug, Clone)]
pub struct ClaudeTarget {
    /// The settings file.
    pub settings: PathBuf,
    /// The `HTTPS_PROXY` value.
    pub proxy_url: String,
    /// The `NODE_EXTRA_CA_CERTS` value.
    pub ca_cert: String,
}

fn read(path: &Path) -> Result<Value, ClaudeError> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Object(Map::new())),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err(ClaudeError::TooLarge);
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ClaudeError::Invalid)?;
    match &value {
        Value::Object(o) if o.get("env").is_none_or(Value::is_object) => Ok(value),
        _ => Err(ClaudeError::Invalid),
    }
}

/// The link between `settings` and the proxy, as seen in the parsed file.
pub fn link_of(settings: &Value, target: &ClaudeTarget) -> ClaudeLink {
    let env = settings.get("env").and_then(Value::as_object);
    let get = |k: &str| env.and_then(|e| e.get(k)).and_then(Value::as_str);
    ClaudeLink {
        connected: get(PROXY) == Some(target.proxy_url.as_str())
            && get(CA) == Some(target.ca_cert.as_str()),
        conflicts: CONFLICTING
            .iter()
            .filter(|k| env.is_some_and(|e| e.contains_key(**k)))
            .map(|k| (*k).to_owned())
            .collect(),
        problem: None,
    }
}

/// Reads the settings and reports the link; an unreadable file is reported, not an error.
pub fn link(target: &ClaudeTarget) -> ClaudeLink {
    match read(&target.settings) {
        Ok(v) => link_of(&v, target),
        Err(e) => ClaudeLink {
            problem: Some(e.to_string()),
            ..ClaudeLink::default()
        },
    }
}

/// Sets (`enabled`) or removes the two proxy settings in `settings`.
pub fn apply(
    settings: &mut Value,
    target: &ClaudeTarget,
    enabled: bool,
) -> Result<(), ClaudeError> {
    let root = settings.as_object_mut().ok_or(ClaudeError::Invalid)?;
    let env = root
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()));
    let env = env.as_object_mut().ok_or(ClaudeError::Invalid)?;
    if enabled {
        env.insert(PROXY.into(), Value::String(target.proxy_url.clone()));
        env.insert(CA.into(), Value::String(target.ca_cert.clone()));
    } else {
        env.remove(PROXY);
        env.remove(CA);
    }
    if env.is_empty() {
        root.remove("env");
    }
    Ok(())
}

/// Connects or disconnects Claude Code: reads the file, changes the two settings, writes it
/// back atomically through any symlink (the file a dotfiles manager links to is updated in
/// place of the link). Nothing is written when nothing changes.
pub fn connect(target: &ClaudeTarget, enabled: bool) -> Result<(), ClaudeError> {
    let path = fs::canonicalize(&target.settings).unwrap_or_else(|_| target.settings.clone());
    let before = read(&path)?;
    let mut after = before.clone();
    apply(&mut after, target, enabled)?;
    if after == before {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(&after).map_err(|_| ClaudeError::Invalid)? + "\n";
    let tmp = path.with_extension("json.claumaleon.tmp");
    let _ = fs::remove_file(&tmp);
    let mode =
        fs::metadata(&path).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()));
    let written = fs::File::create_new(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| match mode {
            Ok(mode) => {
                fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(mode))
            }
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(dir: &Path) -> ClaudeTarget {
        ClaudeTarget {
            settings: dir.join("settings.json"),
            proxy_url: "http://127.0.0.1:8789".into(),
            ca_cert: "/ca.pem".into(),
        }
    }

    #[test]
    fn connects_and_disconnects_without_touching_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let t = target(dir.path());
        fs::write(
            &t.settings,
            r#"{"model":"opus","env":{"FOO":"1","ANTHROPIC_BASE_URL":"x"},"z":1}"#,
        )
        .unwrap();
        assert!(!link(&t).connected);
        connect(&t, true).unwrap();
        let l = link(&t);
        assert!(l.connected);
        assert_eq!(l.conflicts, ["ANTHROPIC_BASE_URL"]);
        let v: Value = serde_json::from_str(&fs::read_to_string(&t.settings).unwrap()).unwrap();
        assert_eq!(v["model"], "opus");
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "env", "z"], "key order is kept");
        connect(&t, false).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&t.settings).unwrap()).unwrap();
        assert_eq!(
            v,
            json!({"model":"opus","env":{"FOO":"1","ANTHROPIC_BASE_URL":"x"},"z":1})
        );
    }

    #[test]
    fn missing_file_is_created_and_emptied_env_removed() {
        let dir = tempfile::tempdir().unwrap();
        let t = ClaudeTarget {
            settings: dir.path().join("sub/settings.json"),
            ..target(dir.path())
        };
        connect(&t, false).unwrap();
        assert!(!t.settings.exists(), "nothing to change, nothing written");
        connect(&t, true).unwrap();
        connect(&t, false).unwrap();
        assert_eq!(fs::read_to_string(&t.settings).unwrap(), "{}\n");
    }

    #[test]
    fn writes_through_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        fs::write(&real, "{}").unwrap();
        let t = target(dir.path());
        std::os::unix::fs::symlink(&real, &t.settings).unwrap();
        connect(&t, true).unwrap();
        assert!(
            fs::symlink_metadata(&t.settings)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(fs::read_to_string(&real).unwrap().contains("HTTPS_PROXY"));
    }

    #[test]
    fn hostile_files_are_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let t = target(dir.path());
        for bad in ["[1]", "{\"env\":1}", "{nope", "\"x\""] {
            fs::write(&t.settings, bad).unwrap();
            assert!(
                matches!(connect(&t, true), Err(ClaudeError::Invalid)),
                "{bad}"
            );
            assert_eq!(fs::read_to_string(&t.settings).unwrap(), bad);
            assert!(link(&t).problem.is_some());
        }
        fs::write(&t.settings, " ".repeat(MAX_SETTINGS_BYTES + 1)).unwrap();
        assert!(matches!(connect(&t, true), Err(ClaudeError::TooLarge)));
    }
}
