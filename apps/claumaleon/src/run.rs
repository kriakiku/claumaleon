//! `claumaleon run`: the composition root of the daemon.

use std::fs;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use claumaleon_daemon::{ClaudeTarget, Daemon, Offloads, Quotas, UsageLog, load_config};
use claumaleon_proxy::{CaMaterial, Offloader, Routing, ca_key_name, proxy_url, serve};
use claumaleon_secrets::{Secret, SecretStore};
use claumaleon_secrets_keychain::KeychainStore;
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};
use zeroize::Zeroizing;

use crate::agent::AgyAgent;
use crate::paths::Paths;

/// Usage records waiting to be stored; more are dropped (and not counted) while the disk lags.
const USAGE_QUEUE: usize = 1024;

/// The log file is rotated to `<name>.1` when it is larger than this at start.
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

/// Logs to stderr on a terminal, else (under launchd) to `~/Library/Logs/claumaleon.log`.
fn init_logging(paths: &Paths) -> Result<()> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,hudsucker=warn,tokio_graceful=warn".into());
    if std::io::stderr().is_terminal() {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
        return Ok(());
    }
    fs::create_dir_all(paths.log.parent().context("log dir")?)?;
    if fs::metadata(&paths.log).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        fs::rename(&paths.log, paths.log.with_extension("log.1"))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)?;
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(file))
        .init();
    Ok(())
}

pub async fn run(paths: &Paths, listen: SocketAddr) -> Result<()> {
    init_logging(paths)?;

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&paths.dir)?;
    fs::set_permissions(&paths.dir, fs::Permissions::from_mode(0o700))?;
    let owner_uid = fs::metadata(&paths.dir)?.uid();

    let secrets: Arc<dyn SecretStore> =
        Arc::new(KeychainStore::new(paths.keychain_service.clone()));
    let ca = load_or_create_ca(paths, secrets.as_ref()).await?;
    let config = load_config(&paths.config).context("reading the configuration")?;
    let routing = Arc::new(Routing::new(config));

    let tcp = TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    let unix = bind_socket(paths)?;
    let usage_log = tokio::task::spawn_blocking({
        let path = paths.usage.clone();
        move || UsageLog::open(path, now_ms())
    })
    .await?;
    let quotas = Quotas::new(
        routing.clone(),
        Arc::new(crate::limits::Reader::new(routing.clone())?),
    );
    let offloads = tokio::task::spawn_blocking({
        let routing = routing.clone();
        let limits = Arc::new(quotas.clone());
        let agent = Arc::new(AgyAgent::new(
            paths.antigravity_workspace.clone(),
            paths.bridges.clone(),
            secrets.clone(),
        ));
        let path = paths.antigravity.clone();
        move || Offloads::open(routing, agent, limits, path)
    })
    .await?;
    let offloader: Arc<dyn Offloader> = Arc::new(offloads.clone());
    let daemon = Arc::new(Daemon::new(
        routing.clone(),
        secrets.clone(),
        paths.config.clone(),
        ClaudeTarget {
            settings: paths.claude_settings.clone(),
            proxy_url: proxy_url(listen),
            ca_cert: paths
                .ca_cert
                .to_str()
                .context("the CA path is not UTF-8")?
                .to_owned(),
        },
        usage_log,
        offloads,
        quotas,
    ));
    let (usage_tx, usage_rx) = mpsc::channel(USAGE_QUEUE);
    let recorder = tokio::spawn(daemon.clone().record_usage(usage_rx));

    let (stop_tx, stop_rx) = watch::channel(false);
    let stopped = |mut rx: watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stop| *stop).await;
    };
    let proxy = tokio::spawn({
        let shutdown = stopped(stop_rx.clone());
        async move { serve(tcp, &ca, routing, secrets, usage_tx, offloader, shutdown).await }
    });
    let control = tokio::spawn(daemon.serve(unix, owner_uid, stopped(stop_rx)));
    tracing::info!(%listen, "claumaleon running");

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    tracing::info!("stopping");
    let _ = stop_tx.send(true);
    let _ = control.await;
    let _ = fs::remove_file(&paths.socket);
    proxy.await??;
    // The proxy and its in-flight responses are gone, so the channel closes and the last
    // records are stored.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), recorder).await;
    Ok(())
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The CA from the Keychain and `ca.pem`, or a new one when either is missing or they do not
/// match. A new CA means Claude Code must restart to read the new certificate.
async fn load_or_create_ca(paths: &Paths, secrets: &dyn SecretStore) -> Result<CaMaterial> {
    let key = secrets
        .get(&ca_key_name())
        .await
        .context("reading the CA key")?;
    let cert = fs::read_to_string(&paths.ca_cert).ok();
    if let (Some(key), Some(cert_pem)) = (key, cert) {
        let key_pem = Zeroizing::new(key.expose_str().unwrap_or_default().to_owned());
        let ca = CaMaterial { cert_pem, key_pem };
        if ca.check().is_ok() {
            return Ok(ca);
        }
        tracing::warn!("the stored CA is unusable; generating a new one");
    }
    let year = 1970 + (SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 31_556_952) as i32;
    let ca = CaMaterial::generate(year)?;
    let secret = Secret::new(ca.key_pem.as_bytes().to_vec())?;
    secrets
        .put(&ca_key_name(), &secret)
        .await
        .context("storing the CA key")?;
    let tmp = paths.ca_cert.with_extension("pem.tmp");
    fs::write(&tmp, &ca.cert_pem)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, &paths.ca_cert)?;
    tracing::warn!("generated a new CA; restart Claude Code so it reads the certificate");
    Ok(ca)
}

/// Binds the control socket, replacing a stale socket file but nothing else.
fn bind_socket(paths: &Paths) -> Result<UnixListener> {
    match fs::symlink_metadata(&paths.socket) {
        Ok(m) if m.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(&paths.socket).is_ok() {
                bail!("another claumaleon is already running");
            }
            fs::remove_file(&paths.socket)?;
        }
        Ok(_) => bail!("{} exists and is not a socket", paths.socket.display()),
        Err(_) => {}
    }
    let listener = UnixListener::bind(&paths.socket)?;
    fs::set_permissions(&paths.socket, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}
