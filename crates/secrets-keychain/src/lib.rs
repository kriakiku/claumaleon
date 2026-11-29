//! A [`SecretStore`] backed by generic passwords in the macOS login Keychain.
//!
//! Each secret is one item with the store's service name and the [`SecretName`] as account.
//! Keychain calls block, so each runs on Tokio's blocking pool. Items are created by the
//! process that writes them, so the Keychain lets that same signed binary read them without a
//! prompt; a binary with another code signature is asked about by macOS.
//!
//! On other platforms every call fails with [`SecretError::Backend`].

use async_trait::async_trait;
use claumaleon_secrets::{Secret, SecretError, SecretName, SecretStore};

/// The service name claumaleon's items use in the login Keychain.
pub const DEFAULT_SERVICE: &str = "dev.kriakiku.claumaleon";

/// A secret store in the login Keychain.
#[derive(Debug, Clone)]
pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    /// A store whose items carry `service` as their service name.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        name: &SecretName,
        f: impl FnOnce(&str, &str) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, SecretError> {
        let service = self.service.clone();
        let account = name.as_str().to_owned();
        tokio::task::spawn_blocking(move || f(&service, &account))
            .await
            .map_err(SecretError::backend)?
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new(DEFAULT_SERVICE)
    }
}

#[async_trait]
impl SecretStore for KeychainStore {
    async fn get(&self, name: &SecretName) -> Result<Option<Secret>, SecretError> {
        self.blocking(name, |service, account| match sys::get(service, account)? {
            Some(bytes) => Secret::new(bytes).map(Some),
            None => Ok(None),
        })
        .await
    }

    async fn put(&self, name: &SecretName, value: &Secret) -> Result<(), SecretError> {
        let value = value.clone();
        self.blocking(name, move |service, account| {
            sys::set(service, account, value.expose())
        })
        .await
    }

    async fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
        self.blocking(name, sys::delete).await
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use claumaleon_secrets::SecretError;
    use security_framework::passwords;
    use zeroize::Zeroizing;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    /// A Keychain status code; carries no item data.
    #[derive(Debug)]
    pub struct KeychainError(i32);

    impl std::error::Error for KeychainError {}

    fn wrap(e: security_framework::base::Error) -> SecretError {
        SecretError::backend(KeychainError(e.code()))
    }

    pub fn get(service: &str, account: &str) -> Result<Option<Vec<u8>>, SecretError> {
        match passwords::get_generic_password(service, account) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                Ok(Some(bytes.to_vec()))
            }
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(wrap(e)),
        }
    }

    pub fn set(service: &str, account: &str, value: &[u8]) -> Result<(), SecretError> {
        passwords::set_generic_password(service, account, value).map_err(wrap)
    }

    pub fn delete(service: &str, account: &str) -> Result<(), SecretError> {
        match passwords::delete_generic_password(service, account) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(wrap(e)),
        }
    }

    impl std::fmt::Display for KeychainError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "keychain status {}", self.0)
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    use claumaleon_secrets::SecretError;

    fn unsupported() -> SecretError {
        SecretError::backend("the Keychain exists only on macOS")
    }

    pub fn get(_: &str, _: &str) -> Result<Option<Vec<u8>>, SecretError> {
        Err(unsupported())
    }

    pub fn set(_: &str, _: &str, _: &[u8]) -> Result<(), SecretError> {
        Err(unsupported())
    }

    pub fn delete(_: &str, _: &str) -> Result<(), SecretError> {
        Err(unsupported())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Touches the real login Keychain (items under a test service), so it runs only on request:
    /// `mise run keychain`.
    #[tokio::test]
    #[ignore = "uses the login Keychain; run with `mise run keychain`"]
    async fn keychain_conformance() {
        let store = KeychainStore::new("dev.kriakiku.claumaleon.test");
        claumaleon_secrets::testing::conformance(&store, "test").await;
    }

    #[test]
    fn default_service() {
        assert_eq!(KeychainStore::default().service, DEFAULT_SERVICE);
    }
}
