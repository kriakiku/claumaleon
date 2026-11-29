//! A [`SecretStore`] backed by one generic password in the macOS login Keychain.
//!
//! All secrets live in one item, the vault (the store's service name, account
//! [`VAULT_ACCOUNT`]), encoded by [`encode`]. macOS ties each item to the code hash of the
//! binaries it let in (its partition list): without an Apple Team ID every update is a new
//! hash and asks once per item, so one item means one question per update. Secrets earlier
//! versions kept as one item each (account = the secret's name) are moved into the vault when
//! first read and their items deleted.
//!
//! Keychain calls block, so each runs on Tokio's blocking pool, one at a time per store. On
//! other platforms every call fails with [`SecretError::Backend`].

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use claumaleon_secrets::{MAX_SECRET, Secret, SecretError, SecretName, SecretStore};
use zeroize::Zeroizing;

/// The service name claumaleon's items use in the login Keychain.
pub const DEFAULT_SERVICE: &str = "dev.kriakiku.claumaleon";

/// The account of the vault item; `:` is never part of a [`SecretName`].
pub const VAULT_ACCOUNT: &str = ":vault";

/// The most secrets the vault holds.
pub const MAX_VAULT_ENTRIES: usize = 256;

/// The secrets of the vault, by name; values wiped when dropped.
pub type Vault = Vec<(SecretName, Secret)>;

/// The vault as stored: one line per secret, `name hex(value)`, sorted by name.
pub fn encode(vault: &Vault) -> Zeroizing<Vec<u8>> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let size = vault
        .iter()
        .map(|(n, v)| n.as_str().len() + 2 + v.len() * 2)
        .sum();
    let mut out = Zeroizing::new(Vec::with_capacity(size));
    let mut sorted: Vec<&(SecretName, Secret)> = vault.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, value) in sorted {
        out.extend_from_slice(name.as_str().as_bytes());
        out.push(b' ');
        for b in value.expose() {
            out.push(HEX[usize::from(b >> 4)]);
            out.push(HEX[usize::from(b & 15)]);
        }
        out.push(b'\n');
    }
    out
}

/// Reads what [`encode`] wrote; anything else (a bad name or digit, a repeated name, a value
/// over [`MAX_SECRET`], more than [`MAX_VAULT_ENTRIES`]) is refused, never half read.
pub fn decode(bytes: &[u8]) -> Result<Vault, SecretError> {
    let bad = || SecretError::backend("the Keychain vault is damaged");
    let mut vault: Vault = Vec::new();
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let at = line.iter().position(|b| *b == b' ').ok_or_else(bad)?;
        let name = std::str::from_utf8(&line[..at]).map_err(|_| bad())?;
        let name = SecretName::parse(name).map_err(|_| bad())?;
        let hex = &line[at + 1..];
        if hex.len() % 2 != 0 || hex.len() / 2 > MAX_SECRET {
            return Err(bad());
        }
        let digit = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        let mut value = Zeroizing::new(Vec::with_capacity(hex.len() / 2));
        for pair in hex.chunks(2) {
            let (Some(hi), Some(lo)) = (digit(pair[0]), digit(pair[1])) else {
                return Err(bad());
            };
            value.push(hi << 4 | lo);
        }
        if vault.iter().any(|(n, _)| *n == name) || vault.len() >= MAX_VAULT_ENTRIES {
            return Err(bad());
        }
        vault.push((name, Secret::new(value.to_vec())?));
    }
    Ok(vault)
}

/// A secret store in the login Keychain.
#[derive(Debug, Clone)]
pub struct KeychainStore {
    service: String,
    // One read-change-write of the vault at a time.
    lock: Arc<Mutex<()>>,
}

impl KeychainStore {
    /// A store whose items carry `service` as their service name.
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            lock: Arc::new(Mutex::new(())),
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&str) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, SecretError> {
        let service = self.service.clone();
        let lock = self.lock.clone();
        tokio::task::spawn_blocking(move || {
            let _turn = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&service)
        })
        .await
        .map_err(SecretError::backend)?
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new(DEFAULT_SERVICE)
    }
}

fn load(service: &str) -> Result<Vault, SecretError> {
    match sys::get(service, VAULT_ACCOUNT)? {
        Some(bytes) => decode(&Zeroizing::new(bytes)),
        None => Ok(Vec::new()),
    }
}

fn save(service: &str, vault: &Vault) -> Result<(), SecretError> {
    if vault.is_empty() {
        sys::delete(service, VAULT_ACCOUNT)
    } else {
        sys::set(service, VAULT_ACCOUNT, &encode(vault))
    }
}

fn set(vault: &mut Vault, name: &SecretName, value: Secret) -> Result<(), SecretError> {
    if let Some(entry) = vault.iter_mut().find(|(n, _)| n == name) {
        entry.1 = value;
    } else if vault.len() >= MAX_VAULT_ENTRIES {
        return Err(SecretError::backend("too many secrets"));
    } else {
        vault.push((name.clone(), value));
    }
    Ok(())
}

#[async_trait]
impl SecretStore for KeychainStore {
    async fn get(&self, name: &SecretName) -> Result<Option<Secret>, SecretError> {
        let name = name.clone();
        self.blocking(move |service| {
            let mut vault = load(service)?;
            if let Some((_, v)) = vault.iter().find(|(n, _)| *n == name) {
                return Ok(Some(v.clone()));
            }
            // A secret of an earlier version: moved into the vault, its own item deleted.
            let Some(bytes) = sys::get(service, name.as_str())? else {
                return Ok(None);
            };
            let value = Secret::new(bytes)?;
            set(&mut vault, &name, value.clone())?;
            save(service, &vault)?;
            sys::delete(service, name.as_str())?;
            Ok(Some(value))
        })
        .await
    }

    async fn put(&self, name: &SecretName, value: &Secret) -> Result<(), SecretError> {
        let (name, value) = (name.clone(), value.clone());
        self.blocking(move |service| {
            let mut vault = load(service)?;
            set(&mut vault, &name, value)?;
            save(service, &vault)?;
            sys::delete(service, name.as_str())
        })
        .await
    }

    async fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
        let name = name.clone();
        self.blocking(move |service| {
            let mut vault = load(service)?;
            let before = vault.len();
            vault.retain(|(n, _)| *n != name);
            if vault.len() != before {
                save(service, &vault)?;
            }
            sys::delete(service, name.as_str())
        })
        .await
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
        let service = "dev.kriakiku.claumaleon.test";
        let store = KeychainStore::new(service);
        claumaleon_secrets::testing::conformance(&store, "test").await;
        // A secret of an earlier version moves into the vault.
        let old = name("test.legacy");
        sys::set(service, old.as_str(), b"old").unwrap();
        let got = store.get(&old).await.unwrap().unwrap();
        assert_eq!(got.expose(), b"old");
        assert_eq!(sys::get(service, old.as_str()).unwrap(), None, "moved");
        assert_eq!(store.get(&old).await.unwrap().unwrap().expose(), b"old");
        store.delete(&old).await.unwrap();
        assert_eq!(
            sys::get(service, VAULT_ACCOUNT).unwrap(),
            None,
            "empty: gone"
        );
    }

    #[test]
    fn default_service() {
        assert_eq!(KeychainStore::default().service, DEFAULT_SERVICE);
    }

    fn name(s: &str) -> SecretName {
        SecretName::parse(s).unwrap()
    }

    #[test]
    fn the_vault_round_trips_sorted() {
        let vault: Vault = vec![
            (
                name("provider.waibee"),
                Secret::new(b"sk-1".to_vec()).unwrap(),
            ),
            (name("ca.key"), Secret::new(vec![0, 255, 10, 32]).unwrap()),
            (name("empty"), Secret::new(Vec::new()).unwrap()),
        ];
        let bytes = encode(&vault);
        assert_eq!(
            &bytes[..],
            b"ca.key 00ff0a20\nempty \nprovider.waibee 736b2d31\n"
        );
        let back = decode(&bytes).unwrap();
        let names: Vec<&str> = back.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["ca.key", "empty", "provider.waibee"]);
        assert_eq!(back[0].1.expose(), [0, 255, 10, 32]);
        assert_eq!(back[2].1.expose(), b"sk-1");
        assert!(decode(b"").unwrap().is_empty());
    }

    #[test]
    fn a_damaged_vault_is_refused() {
        for bad in [
            &b"ca.key 0"[..],
            b"ca.key zz",
            b"CA 00",
            b"noseparator",
            b"a 00\na 01",
            b"a 0A",
        ] {
            assert!(decode(bad).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
        let big = format!("a {}", "00".repeat(MAX_SECRET + 1));
        assert!(decode(big.as_bytes()).is_err());
        let many: String = (0..=MAX_VAULT_ENTRIES)
            .map(|i| format!("s{i} 00\n"))
            .collect();
        assert!(decode(many.as_bytes()).is_err());
    }

    #[test]
    fn the_vault_account_is_no_secret_name() {
        assert!(SecretName::parse(VAULT_ACCOUNT).is_err());
    }
}
