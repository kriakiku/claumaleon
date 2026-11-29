# claumaleon-secrets-keychain

`SecretStore` in the macOS login Keychain: every secret in one generic password, the vault (service `dev.kriakiku.claumaleon`, `DEFAULT_SERVICE`; account `:vault`, `VAULT_ACCOUNT`, which no `SecretName` can be). `encode` / `decode`: one line per secret, `name hex(value)`, sorted by name; a damaged vault (bad name or digit, a repeated name, a value over `MAX_SECRET`, more than `MAX_VAULT_ENTRIES`) is refused whole. `get`, `put` and `delete` read the vault, change it and write it back, one at a time per store, on Tokio's blocking pool; an empty vault is deleted.

Why one item: macOS ties each item to the code hashes of the binaries it let in (the item's partition list). A binary without an Apple Team ID is known only by its hash, so every update is a new binary and macOS asks once per item; with one item it asks once per update. The designated requirement (identifier and certificate, the same across releases) keeps the trusted-application list valid, but cannot change the partition list. No question at all would take a Developer ID (a Team ID) or Apple's data-protection Keychain, which needs one too.

Migration: secrets of earlier versions, one item each (the secret's name as account), are moved into the vault when first read, and their items deleted; `put` and `delete` remove such an item too.

Quirks: a binary with another code signature (every update, every rebuild) makes macOS ask once for the vault. On other platforms every call fails with `SecretError::Backend`.

Errors carry only the Keychain status code. The conformance suite (and the migration) runs against the real Keychain under the service `dev.kriakiku.claumaleon.test`: `mise run keychain` (ignored in `cargo test`).
