//! The MITM proxy service.
//!
//! Claude Code reaches the network through `HTTPS_PROXY` and trusts the local CA through
//! `NODE_EXTRA_CA_CERTS`. The proxy decrypts only `CONNECT api.anthropic.com:443`; every other
//! host is tunnelled byte for byte without being looked at. Decrypted requests go through
//! [`claumaleon_route`]: subscription inference is re-signed with a provider key and sent to the
//! provider, everything else goes on to Anthropic unchanged (requests on an API key only lose
//! the `claude-code-*` beta). Responses stream back as they arrive.
//!
//! Failure is closed: when a request should go to a provider and anything is missing (the key,
//! the provider, a readable body), the client gets an error response and nothing is forwarded.

mod ca;
mod emulate;
mod handler;
mod offload;
mod tap;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};

use claumaleon_route::{Config, ProviderId};
use claumaleon_secrets::{Secret, SecretName, SecretStore};
use claumaleon_usage::Limit;
use hudsucker::Proxy;
use hudsucker::certificate_authority::RcgenAuthority;
use hudsucker::rcgen::{Issuer, KeyPair};
use hudsucker::rustls::crypto::aws_lc_rs;
use hudsucker::rustls::pki_types::CertificateDer;
use hudsucker::rustls::pki_types::pem::PemObject;

pub use ca::{CA_NAME, CA_YEARS, CaMaterial};
pub use offload::{NoOffload, OFFLOAD_TARGET, OffloadAnswer, OffloadJob, Offloader};
pub use tap::UsageSink;

/// The most leaf certificates kept in memory (there is one host, so one is enough to spare).
const CERT_CACHE: u64 = 8;

/// Errors of the proxy service. Never carries a key or request content.
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    /// The CA certificate or key does not parse, or they do not belong together.
    #[error("invalid CA material")]
    Ca,
    /// The listener could not be served.
    #[error("proxy failed: {0}")]
    Serve(String),
}

/// The configuration the proxy routes with; replaced as a whole, read once per request, so a
/// request never sees half of a change. Also holds what the proxy saw of the subscription.
pub struct Routing {
    config: RwLock<Arc<Config>>,
    bearer: Mutex<Option<Secret>>,
    limits: Mutex<Option<(Vec<Limit>, u64)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Routing {
    /// Routing with `config`.
    pub fn new(config: Config) -> Self {
        Self {
            config: RwLock::new(Arc::new(config)),
            bearer: Mutex::new(None),
            limits: Mutex::new(None),
        }
    }

    /// The subscription's OAuth token on Claude Code's latest request, kept in memory only
    /// (Claude Code refreshes it; this follows). Used for nothing but reading the
    /// subscription's limits from Anthropic.
    pub fn subscription_token(&self) -> Option<Secret> {
        lock(&self.bearer).clone()
    }

    /// The limits on the latest subscription response from Anthropic, and when it came
    /// (milliseconds since the Unix epoch).
    pub fn subscription_limits(&self) -> Option<(Vec<Limit>, u64)> {
        lock(&self.limits).clone()
    }

    /// Keeps `token` as the subscription's latest OAuth token.
    pub fn saw_token(&self, token: &str) {
        let mut bearer = lock(&self.bearer);
        if bearer.as_ref().and_then(Secret::expose_str) != Some(token)
            && let Ok(s) = Secret::new(token.as_bytes().to_vec())
        {
            *bearer = Some(s);
        }
    }

    /// Keeps `limits` (unless empty) as the latest seen on a subscription response, at `at_ms`.
    pub fn saw_limits(&self, limits: Vec<Limit>, at_ms: u64) {
        if !limits.is_empty() {
            *lock(&self.limits) = Some((limits, at_ms));
        }
    }

    /// The configuration in force now.
    pub fn current(&self) -> Arc<Config> {
        self.config
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Puts `config` in force for every request that starts from now on.
    pub fn replace(&self, config: Config) {
        *self.config.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(config);
    }
}

/// The name of a provider's API key in the secret store: `provider.<id>`.
pub fn provider_key_name(id: &ProviderId) -> SecretName {
    SecretName::parse(&format!("provider.{id}")).expect("provider ids are a subset of secret names")
}

/// The name of the CA's private key in the secret store.
pub fn ca_key_name() -> SecretName {
    SecretName::parse("ca.key").expect("valid name")
}

fn issuer(ca: &CaMaterial) -> Result<Issuer<'static, KeyPair>, ProxyError> {
    let key = KeyPair::from_pem(&ca.key_pem).map_err(|_| ProxyError::Ca)?;
    let der = CertificateDer::from_pem_slice(ca.cert_pem.as_bytes()).map_err(|_| ProxyError::Ca)?;
    let public = key.public_key_raw();
    if public.is_empty() || !der.windows(public.len()).any(|w| w == public) {
        return Err(ProxyError::Ca);
    }
    Issuer::from_ca_cert_pem(&ca.cert_pem, key).map_err(|_| ProxyError::Ca)
}

/// Serves the proxy on `listener` until `shutdown` completes.
///
/// Keys are read from `secrets` per request, so a key change applies to the next request.
/// Every inference request ends as one [`claumaleon_usage::Record`] on `usage` (more with
/// advisor calls). Compactions and advisor consultations go to `offloader` when the
/// configuration's `antigravity` section says so.
pub async fn serve(
    listener: tokio::net::TcpListener,
    ca: &CaMaterial,
    routing: Arc<Routing>,
    secrets: Arc<dyn SecretStore>,
    usage: UsageSink,
    offloader: Arc<dyn Offloader>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ProxyError> {
    // The proxy's own requests (advisor emulation) go straight out, never through a proxy
    // from the environment (which may be this one).
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(30))
        .read_timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| ProxyError::Serve(e.to_string()))?;
    let authority = RcgenAuthority::new(issuer(ca)?, CERT_CACHE, aws_lc_rs::default_provider());
    let proxy = Proxy::builder()
        .with_listener(listener)
        .with_ca(authority)
        .with_rustls_connector(aws_lc_rs::default_provider())
        .with_http_handler(handler::Handler::new(
            routing, secrets, client, usage, offloader,
        ))
        .with_graceful_shutdown(shutdown)
        .build()
        .map_err(|e| ProxyError::Serve(e.to_string()))?;
    proxy
        .start()
        .await
        .map_err(|e| ProxyError::Serve(e.to_string()))
}

/// The `HTTPS_PROXY` value for a proxy listening on `addr`.
pub fn proxy_url(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names() {
        let id = ProviderId::parse("relay-2").unwrap();
        assert_eq!(provider_key_name(&id).as_str(), "provider.relay-2");
        assert_eq!(ca_key_name().as_str(), "ca.key");
    }

    #[test]
    fn routing_replaces_whole_configs() {
        let r = Routing::new(Config::default());
        let before = r.current();
        let mut c = Config::default();
        c.routes.clear();
        r.replace(Config::parse("").unwrap());
        assert_eq!(*before, Config::default());
        assert_eq!(*r.current(), c);
    }
}
