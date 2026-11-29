# claumaleon-daemon

The daemon service: the only writer of the configuration.

- `Daemon::handle(Request) -> Response`: applies one control request under a lock. Mutations build a new `Config`, validate it, write it with `save_config` and only then put it in force (`Routing::replace`); a refused request changes nothing. `switch` to a provider needs its key; a provider still targeted cannot be removed and its key cannot be deleted; removing a provider deletes its key afterwards.
- `Daemon::serve(listener, owner_uid, shutdown)`: one JSON line per request on a Unix socket. Peers with another uid are closed unanswered; at most `MAX_CONNECTIONS` (8) at once, more get `busy`; a frame over `MAX_FRAME` gets `bad_request` and the connection is closed.
- Claude Code (`ClaudeTarget`: settings path, proxy URL, CA path): `connect_claude` sets or removes only `env.HTTPS_PROXY` and `env.NODE_EXTRA_CA_CERTS` in `~/.claude/settings.json`, keeps every other key in its order, writes through symlinks atomically with the file's mode, writes nothing when nothing changes, and refuses files over `MAX_SETTINGS_BYTES` (1 MiB) or that are not a JSON object. Every status reports whether Claude Code is connected and which of `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY` it also sets.
- `load_config(path)`: missing file is the default (all on the subscription); reads at most `MAX_CONFIG_BYTES` + 1 bytes. `save_config(path, &config)`: temporary file with mode 0600, fsync, rename.

Errors (`StoreError`) carry only the configuration error or the I/O error kind.

Usage (`UsageLog`): `Daemon::record_usage(rx)` stores the proxy's `claumaleon_usage::Record`s, one JSON line each, appended to `usage.jsonl` (mode 0600). At start the file is read back (at most 64 MiB, lines over 16 KiB and unreadable lines skipped), records older than `RETENTION_MS` (90 days) or beyond `MAX_RECORDS` (50 000) are dropped and the file is rewritten atomically when anything was; it is compacted again once it holds twice `MAX_RECORDS` lines. A `usage {since_ms}` request answers with a `claumaleon_usage::Report`, each provider priced with its `price_percent`. Reports never carry keys or request content: only model names, session ids and working directories.
