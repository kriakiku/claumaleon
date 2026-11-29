//! A [`SecretStore`] in process memory, for tests and dry runs. Holds at most
//! [`MAX_ENTRIES`] secrets; values are wiped when replaced, deleted or dropped.

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use claumaleon_secrets::{Secret, SecretError, SecretName, SecretStore};

/// The most secrets one store holds.
pub const MAX_ENTRIES: usize = 1024;

/// An in-memory secret store.
#[derive(Default)]
pub struct MemoryStore {
    entries: Mutex<BTreeMap<SecretName, Secret>>,
}

impl MemoryStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<SecretName, Secret>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[async_trait]
impl SecretStore for MemoryStore {
    async fn get(&self, name: &SecretName) -> Result<Option<Secret>, SecretError> {
        Ok(self.entries().get(name).cloned())
    }

    async fn put(&self, name: &SecretName, value: &Secret) -> Result<(), SecretError> {
        let mut entries = self.entries();
        if !entries.contains_key(name) && entries.len() >= MAX_ENTRIES {
            return Err(SecretError::Full);
        }
        entries.insert(name.clone(), value.clone());
        Ok(())
    }

    async fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
        self.entries().remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conformance() {
        claumaleon_secrets::testing::conformance(&MemoryStore::new(), "test").await;
    }

    #[tokio::test]
    async fn refuses_new_names_when_full() {
        let store = MemoryStore::new();
        let v = Secret::new(b"v".to_vec()).unwrap();
        for i in 0..MAX_ENTRIES {
            store
                .put(&SecretName::parse(&format!("n{i}")).unwrap(), &v)
                .await
                .unwrap();
        }
        let extra = SecretName::parse("extra").unwrap();
        assert!(matches!(
            store.put(&extra, &v).await,
            Err(SecretError::Full)
        ));
        store
            .put(&SecretName::parse("n0").unwrap(), &v)
            .await
            .unwrap();
    }
}
