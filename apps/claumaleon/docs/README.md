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
| `antigravity` | What is handed to Antigravity and the latest 20 requests (`--all` for every one, with the agent's models and aliases). |
| `antigravity set [--compact on\|off] [--advisor on\|off] [--auto-approve on\|off] [--api-key on\|off] [--project-files on\|off] [--compact-model M] [--compact-thinking L] [--advisor-model M] [--advisor-thinking L]` | Changes the settings; a model may be a `…-latest` alias (`claude-opus-latest`); `default` restores the default (compaction `gemini-neon-latest` / `low`, advisor `gemini-neon-latest` / `high`). |
| `antigravity login` / `logout` / `key set\|delete` | Signs Antigravity in with Google in the browser (waits until done) or out; stores (from stdin, hidden) or deletes the Gemini API key used with `set --api-key on`. |
| `antigravity approve <n>` / `reject <n>` / `show <n>` / `probe` / `clear` | Decides a waiting request, prints its prompt preview and answer, checks the agent, forgets finished entries. |
| `claude on\|off` | Asks the daemon to point Claude Code at the proxy, or to stop (`connect_claude`). |

Files: `~/Library/Application Support/claumaleon/` (`config.toml`, `ca.pem`, `control.sock`, `usage.jsonl`, `antigravity.json` (the history of requests handed to Antigravity), `antigravity-workspace/` (the empty directory the agent runs in); `CLAUMALEON_HOME` overrides the directory, and then the secrets (CA key, API keys) go to a Keychain service of its own, `dev.kriakiku.claumaleon.home-<hash of the path>`, so a trial never replaces the CA key of the installed app, which would break Claude Code's running sessions). `RUST_LOG` sets the log filter. The log goes to stderr on a terminal, else to `~/Library/Logs/claumaleon.log` (kept under 4 MiB, one older file `.log.1`).

Antigravity agent (`agent.rs`, `AgyAgent`): for each task starts `agy acp` (from `CLAUMALEON_AGY`, `/Applications/Gemini.app/Contents/Helpers/agy`, `~/Applications/Gemini.app/…`, Homebrew, `~/.local/bin`, then `PATH`) in `antigravity-workspace/` (with `project_files`, in the chat's project directory instead, with `--sandbox`), opens a session, resolves the task's model (a `…-latest` alias becomes the newest model of its family among the session's choices; none is a failure), sets it and the thinking level, sets the mode back to `default` (ask before edits and commands) when the user's agy defaults to another, sends the prompt and closes; the process is killed when the task ends or times out. It uses the account `agy` is signed in with (Gemini.app shares it). With `api_key` set, the stored Gemini API key is passed to that child only (`GEMINI_API_KEY`) and the agent is signed in with it (`gemini-api-key`); otherwise the variable is removed. A turn whose text is agy's "⚠ agent executor error" counts as a failure, not an answer, and so does a turn in which an edit or command completed; the answer is the text after the agent's last tool call. `antigravity show N` tells the model and, with project files, the directory and tool calls. The agent gets no file system or terminal and every tool permission is refused (`claumaleon-acp`).
