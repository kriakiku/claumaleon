# claumaleon (binary)

The composition root: picks the Keychain secret store and wires proxy, daemon and control socket. Shipped inside the app as `Claumaleon.app/Contents/MacOS/claumaleond`; the app starts it with `run` through `SMAppService`, every other command is a client of a running daemon.

| Command | Does |
| --- | --- |
| `run [--listen 127.0.0.1:8789]` | The daemon in the foreground (what the app's LaunchAgent runs). Creates the private directory, loads or creates the CA, serves the proxy and `control.sock`; stops on SIGTERM or SIGINT. |
| `status` | Active target, providers (key stored or missing), routes. |
| `switch <subscription\|id>` | Changes the default target. |
| `provider add <id> --url --auth [--model A=B] [--drop-tool P] [--drop-beta P] [--advisor pass\|emulate\|drop] [--price-percent N]` / `provider remove <id>` | Edits providers. |
| `key set <id>` / `key delete <id>` | Reads a key from stdin (no echo on a terminal) and hands it to the daemon. |
| `routes [PATTERN=TARGET ...]` | Replaces the per-model routes; none clears them. |
| `usage [--hours 24]` | Tokens and estimated cost by provider, model, kind of task and chat. |
| `claude on\|off` | Asks the daemon to point Claude Code at the proxy, or to stop (`connect_claude`). |

Files: `~/Library/Application Support/claumaleon/` (`config.toml`, `ca.pem`, `control.sock`, `usage.jsonl`; `CLAUMALEON_HOME` overrides the directory). `RUST_LOG` sets the log filter. The log goes to stderr on a terminal, else to `~/Library/Logs/claumaleon.log` (kept under 4 MiB, one older file `.log.1`).
