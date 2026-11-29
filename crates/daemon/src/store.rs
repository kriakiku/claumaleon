//! The configuration file: bounded reads, atomic private writes.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use claumaleon_route::{Config, ConfigError, MAX_CONFIG_BYTES};

/// Why the configuration file could not be read or written. Carries no file content.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The file holds an invalid configuration.
    #[error("{0}")]
    Config(#[from] ConfigError),
    /// The file system refused.
    #[error("configuration file: {0}")]
    Io(std::io::ErrorKind),
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.kind())
    }
}

/// Reads the configuration at `path`; a missing file is the default configuration (everything
/// on the subscription). Reads at most [`MAX_CONFIG_BYTES`] + 1 bytes.
pub fn load_config(path: &Path) -> Result<Config, StoreError> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(e.into()),
    };
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    Ok(Config::parse(&text)?)
}

/// Writes `config` to `path` atomically (a private temporary file renamed over it), readable
/// only by the owner. A crash leaves the old file or the new one, never a mix.
pub fn save_config(path: &Path, config: &Config) -> Result<(), StoreError> {
    let tmp = path.with_extension("toml.tmp");
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = file
        .write_all(config.to_toml().as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)))
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}
