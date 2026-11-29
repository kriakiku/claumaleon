//! The daemon service: the one writer of the configuration.
//!
//! [`Daemon::handle`] applies a control request entirely or not at all: the new configuration
//! is validated, written to disk (atomically, mode 0600) and only then put in force for the
//! proxy. [`Daemon::serve`] answers requests on a Unix socket, one JSON line each, for clients
//! running as the socket owner only. [`Daemon::record_usage`] stores the proxy's usage records
//! ([`UsageLog`]), which `usage` requests report on.

mod claude;
mod store;
mod usage;

use std::path::PathBuf;
use std::sync::Arc;

use claumaleon_control::{
    ErrorCode, Failure, MAX_FRAME, ProviderStatus, Request, Response, Status, decode_request,
    encode_response,
};
use claumaleon_proxy::{Routing, provider_key_name};
use claumaleon_route::{Config, ConfigError, ProviderId, Target};
use claumaleon_secrets::{Secret, SecretStore};
use claumaleon_usage::Record;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Semaphore, mpsc};

pub use claude::{ClaudeError, ClaudeTarget, MAX_SETTINGS_BYTES};
pub use store::{StoreError, load_config, save_config};
pub use usage::{MAX_RECORDS, RETENTION_MS, UsageLog};

/// The most control connections served at once; more are answered `busy` and closed.
pub const MAX_CONNECTIONS: usize = 8;

/// The daemon: routing state, secrets and where the configuration lives.
pub struct Daemon {
    routing: Arc<Routing>,
    secrets: Arc<dyn SecretStore>,
    config_path: PathBuf,
    claude: ClaudeTarget,
    write: Mutex<()>,
    usage: std::sync::Mutex<UsageLog>,
}

impl Daemon {
    /// A daemon over `routing` (already holding the configuration read from `config_path`).
    /// `claude` says where Claude Code's settings are and what they should point at; its proxy
    /// URL and CA path are also reported in [`Status`]. `usage` holds the usage stored so far.
    pub fn new(
        routing: Arc<Routing>,
        secrets: Arc<dyn SecretStore>,
        config_path: PathBuf,
        claude: ClaudeTarget,
        usage: UsageLog,
    ) -> Self {
        Self {
            routing,
            secrets,
            config_path,
            claude,
            write: Mutex::new(()),
            usage: std::sync::Mutex::new(usage),
        }
    }

    /// Stores the records the proxy sends until it closes the channel.
    pub async fn record_usage(self: Arc<Self>, mut records: mpsc::Receiver<Record>) {
        while let Some(record) = records.recv().await {
            let daemon = self.clone();
            let stored = tokio::task::spawn_blocking(move || {
                if let Ok(mut log) = daemon.usage.lock() {
                    log.push(record);
                }
            });
            let _ = stored.await;
        }
    }

    /// Usage since `since_ms`, priced with each provider's price percentage.
    pub fn usage_report(&self, since_ms: u64) -> claumaleon_usage::Report {
        let config = self.routing.current();
        let percent = |target: &str| {
            ProviderId::parse(target)
                .ok()
                .and_then(|id| config.providers.get(&id))
                .map_or(100, |p| p.price_percent)
        };
        match self.usage.lock() {
            Ok(log) => claumaleon_usage::report(log.records(), since_ms, percent),
            Err(_) => claumaleon_usage::Report::default(),
        }
    }

    /// The current state. A provider whose key cannot be read is reported without a key.
    pub async fn status(&self) -> Status {
        let config = self.routing.current();
        let mut providers = Vec::with_capacity(config.providers.len());
        for (id, provider) in &config.providers {
            let has_key = matches!(self.secrets.get(&provider_key_name(id)).await, Ok(Some(_)));
            providers.push(ProviderStatus {
                id: id.clone(),
                provider: provider.clone(),
                has_key,
            });
        }
        Status {
            active: config.default.clone(),
            routes: config.routes.clone(),
            providers,
            proxy_url: self.claude.proxy_url.clone(),
            ca_cert: self.claude.ca_cert.clone(),
            claude: claude::link(&self.claude),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Applies `request`; on success the answer is the state afterwards.
    pub async fn handle(&self, request: Request) -> Response {
        if let Request::Usage { since_ms } = request {
            return Response::Usage(Box::new(self.usage_report(since_ms)));
        }
        let result = {
            let _guard = self.write.lock().await;
            self.apply(request).await
        };
        match result {
            Ok(()) => Response::Ok(self.status().await),
            Err(f) => Response::Err(f),
        }
    }

    async fn apply(&self, request: Request) -> Result<(), Failure> {
        match request {
            Request::Status | Request::Usage { .. } => Ok(()),
            Request::Switch { target } => self.switch(target).await,
            Request::PutProvider { id, provider } => {
                let mut c = (*self.routing.current()).clone();
                c.providers.insert(id, provider);
                self.commit(c)
            }
            Request::RemoveProvider { id } => self.remove_provider(id).await,
            Request::SetRoutes { routes } => {
                let mut c = (*self.routing.current()).clone();
                c.routes = routes;
                self.commit(c)
            }
            Request::SetKey { id, key } => {
                self.known(&id)?;
                let secret = Secret::new(key.expose().as_bytes().to_vec())
                    .map_err(|e| fail(ErrorCode::BadRequest, e))?;
                self.secrets
                    .put(&provider_key_name(&id), &secret)
                    .await
                    .map_err(secrets_failed)
            }
            Request::ConnectClaude { enabled } => claude::connect(&self.claude, enabled)
                .map_err(|e| fail(ErrorCode::ClaudeSettings, e)),
            Request::DeleteKey { id } => {
                self.known(&id)?;
                if self.routing.current().uses(&id) {
                    Err(in_use(&id))
                } else {
                    self.secrets
                        .delete(&provider_key_name(&id))
                        .await
                        .map_err(secrets_failed)
                }
            }
        }
    }

    async fn switch(&self, target: Target) -> Result<(), Failure> {
        if let Target::Provider(id) = &target {
            self.known(id)?;
            match self.secrets.get(&provider_key_name(id)).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(fail(ErrorCode::NoKey, format!("no key for provider {id}")));
                }
                Err(e) => return Err(secrets_failed(e)),
            }
        }
        let mut c = (*self.routing.current()).clone();
        c.default = target;
        self.commit(c)
    }

    async fn remove_provider(&self, id: ProviderId) -> Result<(), Failure> {
        self.known(&id)?;
        let mut c = (*self.routing.current()).clone();
        if c.uses(&id) {
            return Err(in_use(&id));
        }
        c.providers.remove(&id);
        self.commit(c)?;
        if let Err(e) = self.secrets.delete(&provider_key_name(&id)).await {
            tracing::warn!(provider = %id, error = %e, "provider removed, its key was not deleted");
        }
        Ok(())
    }

    fn known(&self, id: &ProviderId) -> Result<(), Failure> {
        if self.routing.current().providers.contains_key(id) {
            Ok(())
        } else {
            Err(fail(
                ErrorCode::UnknownProvider,
                format!("unknown provider {id}"),
            ))
        }
    }

    /// Validates, writes, then puts in force. Called with the write lock held.
    fn commit(&self, config: Config) -> Result<(), Failure> {
        config.validate().map_err(|e| match e {
            ConfigError::UnknownProvider(_) => fail(ErrorCode::UnknownProvider, e),
            _ => fail(ErrorCode::InvalidConfig, e),
        })?;
        save_config(&self.config_path, &config).map_err(|e| fail(ErrorCode::Storage, e))?;
        self.routing.replace(config);
        Ok(())
    }

    /// Serves control connections on `listener` until `shutdown` completes. Connections from a
    /// user other than `owner_uid` are closed unanswered.
    pub async fn serve(
        self: Arc<Self>,
        listener: UnixListener,
        owner_uid: u32,
        shutdown: impl Future<Output = ()>,
    ) {
        let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        tokio::pin!(shutdown);
        loop {
            let stream = tokio::select! {
                () = &mut shutdown => return,
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(e) => {
                        tracing::warn!(error = %e, "control accept failed");
                        continue;
                    }
                },
            };
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == owner_uid => {}
                _ => {
                    tracing::warn!("control connection from another user refused");
                    continue;
                }
            }
            let Ok(permit) = permits.clone().try_acquire_owned() else {
                let mut stream = stream;
                let busy = Response::error(ErrorCode::Busy, "too many control connections");
                let _ = stream.write_all(&encode_response(&busy)).await;
                continue;
            };
            let daemon = self.clone();
            tokio::spawn(async move {
                daemon.connection(stream).await;
                drop(permit);
            });
        }
    }

    async fn connection(&self, stream: UnixStream) {
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        loop {
            let mut line = Vec::new();
            let limit = MAX_FRAME as u64 + 1;
            match (&mut reader).take(limit).read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let complete = line.last() == Some(&b'\n');
            if complete {
                line.pop();
            }
            let response = if !complete && line.len() > MAX_FRAME {
                Response::error(
                    ErrorCode::BadRequest,
                    claumaleon_control::ControlError::TooLarge,
                )
            } else {
                match decode_request(&line) {
                    Ok(request) => self.handle(request).await,
                    Err(e) => Response::error(ErrorCode::BadRequest, e),
                }
            };
            let refused = matches!(response, Response::Err(_)) && !complete;
            if write.write_all(&encode_response(&response)).await.is_err() || refused || !complete {
                return;
            }
        }
    }
}

fn secrets_failed(e: claumaleon_secrets::SecretError) -> Failure {
    tracing::warn!(error = %e, "secret store failed");
    fail(ErrorCode::Secrets, "secret store failed")
}

fn in_use(id: &ProviderId) -> Failure {
    fail(
        ErrorCode::InUse,
        format!("provider {id} is still a target; switch away or change the routes first"),
    )
}

fn fail(code: ErrorCode, message: impl std::fmt::Display) -> Failure {
    Failure {
        code,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests;
