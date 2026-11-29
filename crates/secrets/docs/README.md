# claumaleon-secrets

Contract for named secrets: provider API keys (`provider.<id>`) and the CA's private key (`ca.key`).

- `SecretName`: 1 to 64 bytes of `[a-z0-9._-]`.
- `Secret`: at most `MAX_SECRET` (16 KiB), wiped on drop, `Debug` prints `Secret(..)`.
- `SecretStore` (`Send + Sync`, object safe, async): `get` (missing is `Ok(None)`), `put` (replaces), `delete` (idempotent).
- `SecretError`: `InvalidName`, `TooLarge`, `Full`, `Backend` (never carries a value).

An implementation must keep names independent, round-trip any bytes up to `MAX_SECRET`, and never put a value in an error or a log. It proves it by running `claumaleon_secrets::testing::conformance(&store, "prefix").await` (feature `testing`); the suite only touches names under `prefix.` and cleans up after itself.
