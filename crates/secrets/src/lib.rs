//! Named secrets: provider API keys and the private key of the local CA.
//!
//! A [`SecretStore`] keeps secrets under a [`SecretName`]. Values travel as [`Secret`]: wiped
//! from memory on drop, never printed by `Debug`, never carried in an error.
//!
//! This crate holds only the trait, its types and [`SecretError`]. Implementations:
//! `claumaleon-secrets-keychain` (the macOS login Keychain) and `claumaleon-secrets-memory`
//! (tests). The conformance suite lives in [`testing`] behind the `testing` feature.

#[cfg(feature = "testing")]
pub mod testing;

use std::fmt;

use async_trait::async_trait;
use zeroize::Zeroizing;

/// The largest secret value, in bytes.
pub const MAX_SECRET: usize = 16 * 1024;

/// The longest secret name, in bytes.
pub const MAX_SECRET_NAME: usize = 64;

/// Errors of the secret store contract. No variant ever carries a secret value.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// A name that breaks [`SecretName`]'s rules. Nothing was read or written.
    #[error("invalid secret name")]
    InvalidName,
    /// A value larger than [`MAX_SECRET`]. Nothing was written.
    #[error("secret too large")]
    TooLarge,
    /// The store is at its capacity. Nothing was written.
    #[error("secret store full")]
    Full,
    /// The backend failed; the call may be retried. A failed `put` or `delete` may or may not
    /// have taken effect. The wrapped error never contains a secret value.
    #[error("secret backend failed: {0}")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl SecretError {
    /// Wraps a backend error. The caller makes sure it holds no secret value.
    pub fn backend(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Backend(e.into())
    }
}

/// The name of a secret: 1 to [`MAX_SECRET_NAME`] bytes of `[a-z0-9._-]`.
///
/// One spelling per secret, usable as a Keychain account or a file name as is.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretName(String);

impl SecretName {
    /// Checks and wraps `value`.
    pub fn parse(value: &str) -> Result<Self, SecretError> {
        let ok = !value.is_empty()
            && value.len() <= MAX_SECRET_NAME
            && value.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            });
        if ok {
            Ok(Self(value.to_owned()))
        } else {
            Err(SecretError::InvalidName)
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// A secret value: at most [`MAX_SECRET`] bytes, wiped from memory when dropped (every clone
/// too), never shown by `Debug`.
#[derive(Clone)]
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    /// Wraps `bytes`. A value over [`MAX_SECRET`] is wiped and refused.
    pub fn new(bytes: Vec<u8>) -> Result<Self, SecretError> {
        let bytes = Zeroizing::new(bytes);
        if bytes.len() > MAX_SECRET {
            return Err(SecretError::TooLarge);
        }
        Ok(Self(bytes))
    }

    /// The bytes. Callers hand them to the one place that needs them and keep no copy.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    /// The value as text, when it is UTF-8.
    pub fn expose_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.0).ok()
    }

    /// The length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the value is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// A store of named secrets.
///
/// Guarantees every implementation gives (checked by [`testing::conformance`]):
/// - `get` of a name never written, or deleted, is `Ok(None)`;
/// - `put` replaces any earlier value; a later `get` returns exactly the bytes written;
/// - `delete` is idempotent; deleting a missing name is `Ok(())`;
/// - names are independent: no write to one name changes another;
/// - values of any bytes up to [`MAX_SECRET`] round-trip.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// The value stored under `name`, if any.
    async fn get(&self, name: &SecretName) -> Result<Option<Secret>, SecretError>;
    /// Stores `value` under `name`, replacing any earlier value.
    async fn put(&self, name: &SecretName, value: &Secret) -> Result<(), SecretError>;
    /// Removes `name`; a missing name is not an error.
    async fn delete(&self, name: &SecretName) -> Result<(), SecretError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn names() {
        for ok in ["a", "provider.relay-2", "ca_key"] {
            assert!(SecretName::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["", "A", "a/b", "a b", "ä", &"a".repeat(65)] {
            assert!(SecretName::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn values_are_bounded_and_hidden() {
        assert!(matches!(
            Secret::new(vec![0; MAX_SECRET + 1]),
            Err(SecretError::TooLarge)
        ));
        let s = Secret::new(b"pk-123".to_vec()).unwrap();
        assert_eq!(format!("{s:?}"), "Secret(..)");
        assert_eq!(s.expose_str(), Some("pk-123"));
    }

    proptest! {
        #[test]
        fn accepted_names_only_hold_the_alphabet(value in ".{0,80}") {
            if let Ok(name) = SecretName::parse(&value) {
                prop_assert!(name.as_str().bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')));
                prop_assert!(name.as_str().len() <= MAX_SECRET_NAME);
            }
        }
    }
}
