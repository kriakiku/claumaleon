# claumaleon-secrets-keychain

`SecretStore` in the macOS login Keychain: one generic password per secret, service `dev.kriakiku.claumaleon` (`DEFAULT_SERVICE`), the secret name as account. Calls run on Tokio's blocking pool.

Quirks: items belong to the binary that created them. A binary with another code signature (every rebuild of an unsigned build) makes macOS ask for access; install the app once and let its daemon create the items; releases are signed with one certificate, so updates keep access. On other platforms every call fails with `SecretError::Backend`.

Errors carry only the Keychain status code. The conformance suite runs against the real Keychain under the service `dev.kriakiku.claumaleon.test`: `mise run keychain` (ignored in `cargo test`).
