# Agent guide

Read [docs/RULES.md](docs/RULES.md) first: the rules of every repository of the workspace, synced from dojo. Then [docs/PLAN.md](docs/PLAN.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). [docs/DECISIONS.md](docs/DECISIONS.md) records what was decided and why; [docs/QUESTIONS.md](docs/QUESTIONS.md) lists what the maintainer still has to decide.

claumaleon keeps Claude Code (CLI and the desktop app's Code tab) signed in to its Anthropic subscription and sends its inference wherever the user chooses: a local MITM proxy with its own CA decrypts only `api.anthropic.com`, re-signs subscription inference with a provider's API key and strips what identifies the account. It never decrypts another host, never sends the subscription token to a provider, and never forwards a request it could not fully rewrite. Its first user is the maintainer, on macOS. It is the maintainer's personal project (github.com/kriakiku/claumaleon, identifiers `dev.kriakiku.claumaleon*`), not part of peleda-app; it follows dojo's rules by choice and registers itself through `dojo-registry.toml`.

Status: stage 1. Exists: routing config with per-model routes, the request rewrite, the Keychain secret store, the hudsucker proxy, the daemon with its control socket, the `claumaleon` binary (daemon and CLI client), the SwiftUI menu bar app that ships the daemon inside its bundle (SMAppService agent, proxy controls, Claude Code switch, providers, keys and routes) and a DMG build, advisor emulation (`advisor = "emulate"`), token and cost accounting per provider, model, kind of task and chat (usage log in the daemon, Usage tab in the app, `claumaleon usage`), the app icons, CI and a tag-driven release workflow with Sparkle updates from GitHub Releases. Does not exist yet: thinking-block handling across providers, provider test requests, a debug dump, a signed release build. Run `mise run check` before considering a change done.

## Layout

- `crates/route`: routing configuration, the pure rewrite, SSE decoding, message rebuilding and the pure part of advisor emulation (library)
- `crates/usage`: token accounting: request description, usage scanning, prices, reports (library)
- `crates/control`: the control protocol between daemon and clients (library)
- `crates/secrets`: contract for named secrets; `crates/secrets-keychain`, `crates/secrets-memory`: its implementations
- `crates/proxy`: the MITM proxy service (routing, usage tap, advisor emulation loop); `crates/daemon`: the daemon service (control socket, config file, usage log)
- `apps/claumaleon`: the binary, the only Rust composition root
- `apps/menubar`: the SwiftUI menu bar app (Swift package; `mise run menubar` builds the app, `mise run dmg` the disk image)
- `.github/workflows`: `ci.yml` (check, deny, app bundle, nightly fuzz; macOS runners) and `release.yml` (tag `v*` → signed, attested GitHub release with the Sparkle appcast)
- `fuzz/`: fuzz targets for every decoder of untrusted input
- `docs/`: project-wide docs; every crate and app also has its own `docs/README.md`

Crate directories drop the prefix, package names keep it: the prefix is `claumaleon-`, so `crates/secrets-keychain` is `claumaleon-secrets-keychain`.

## Rules for this repository

- **Trust boundaries.** Untrusted: request bodies and headers from Claude Code as far as their shape goes, everything a provider answers, the control socket's frames, the configuration file. Trusted: the user running the daemon. Parsers of these inputs have proptests and fuzz targets.
- **Decrypt one host.** Only `api.anthropic.com` is intercepted (`claumaleon_route::ANTHROPIC_HOST`); the CA carries a name constraint for that host alone. Never widen either without a decision in `docs/DECISIONS.md`.
- **Fail closed.** A request that should go to a provider is answered with an error when anything is missing or unreadable; it never falls back to the subscription and is never forwarded half-rewritten.
- **The subscription token never reaches a provider**, and no key, token, prompt, body or URL is logged. Logs carry provider ids, status codes and error kinds.
- **Keys live only in the Keychain**, written and read by the daemon. The menu bar app and the CLI hand keys to the daemon and keep no copy; responses never carry one.
- **No real network in tests.** Proxy tests run against fakes on loopback; a test configuration never targets the subscription with a request the proxy would forward to Anthropic. The Keychain suite is `#[ignore]`d and runs with `mise run keychain`.
- **Swift code** in `apps/menubar` follows the same rules (English, no secrets kept, the daemon decides); it talks to the daemon only through the control protocol of `crates/control`, and changes to that protocol update both sides.
