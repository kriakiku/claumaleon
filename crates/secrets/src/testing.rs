//! The conformance suite every [`SecretStore`] implementation runs.
//!
//! ```ignore
//! #[tokio::test]
//! async fn conformance() {
//!     claumaleon_secrets::testing::conformance(&MyStore::new(), "test").await;
//! }
//! ```

use crate::{MAX_SECRET, Secret, SecretName, SecretStore};

fn name(prefix: &str, suffix: &str) -> SecretName {
    SecretName::parse(&format!("{prefix}.{suffix}")).expect("test prefix makes a valid name")
}

fn secret(bytes: &[u8]) -> Secret {
    Secret::new(bytes.to_vec()).expect("test value fits")
}

/// Runs every check against `store`. Names start with `prefix.` so a store shared with real
/// data (the login Keychain) is touched only there; every name is deleted again at the end.
///
/// Panics on the first broken guarantee.
pub async fn conformance(store: &dyn SecretStore, prefix: &str) {
    let a = name(prefix, "a");
    let ab = name(prefix, "a-b");
    let big = name(prefix, "big");
    for n in [&a, &ab, &big] {
        store.delete(n).await.expect("cleanup before the suite");
    }

    assert!(
        store.get(&a).await.expect("get missing").is_none(),
        "missing name gives None"
    );

    store.put(&a, &secret(b"first")).await.expect("put");
    assert_eq!(
        store.get(&a).await.expect("get").expect("present").expose(),
        b"first"
    );

    store.put(&a, &secret(b"second")).await.expect("overwrite");
    assert_eq!(
        store.get(&a).await.expect("get").expect("present").expose(),
        b"second"
    );

    assert!(
        store.get(&ab).await.expect("get other").is_none(),
        "names are independent"
    );
    store.put(&ab, &secret(b"other")).await.expect("put other");
    assert_eq!(
        store.get(&a).await.expect("get").expect("present").expose(),
        b"second"
    );

    let bytes: Vec<u8> = (0..=255u8).cycle().take(MAX_SECRET).collect();
    store.put(&big, &secret(&bytes)).await.expect("put largest");
    assert_eq!(
        store
            .get(&big)
            .await
            .expect("get")
            .expect("present")
            .expose(),
        &bytes[..]
    );

    store.delete(&a).await.expect("delete");
    assert!(
        store.get(&a).await.expect("get deleted").is_none(),
        "deleted name gives None"
    );
    store.delete(&a).await.expect("delete is idempotent");
    assert_eq!(
        store
            .get(&ab)
            .await
            .expect("get")
            .expect("present")
            .expose(),
        b"other"
    );

    for n in [&a, &ab, &big] {
        store.delete(n).await.expect("cleanup after the suite");
    }
}
