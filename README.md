# claumaleon

Keep Claude Code on your subscription; send its inference wherever you choose.

A personal project of [kriakiku](https://github.com/kriakiku/claumaleon), built by the rules of [dojo](https://github.com/peleda-app/dojo) (copied to [docs/RULES.md](docs/RULES.md); `dojo-registry.toml` registers this repository for `mise run dojo`).

Claude Code (the CLI, and the Code tab of the desktop app) talks to `api.anthropic.com`. claumaleon runs a small proxy on your Mac that Claude Code uses through `HTTPS_PROXY`. The proxy decrypts only `api.anthropic.com` (with its own local CA, trusted by Claude Code alone) and leaves every other connection untouched. For each inference request (`POST /v1/messages`) it decides where it goes:

- **subscription**: on to Anthropic, unchanged;
- **a provider** (any Anthropic-compatible API): re-signed with that provider's API key, without the subscription token, the `claude-code-*` and `oauth-*` betas, the account id (`metadata.user_id`) and the session identifiers (`data_flow`, `diagnostics`), with per-provider fixes (dropped tools and betas, model renames). Anthropic's server-side advisor tool can be emulated for providers that cannot run it: the proxy answers the provider's advisor call by asking the advisor model itself (on the subscription or another provider) and hands Claude Code the result in Anthropic's shape.

Everything else (login, telemetry, MCP registry) stays on the subscription, so Claude Code keeps working as if nothing changed. Switching is instant and touches no Claude Code configuration.

The default target applies to every model; per-model routes (`claude-haiku-* → subscription`) are tried first.

Every inference request is counted: tokens (input, output, cache writes and reads) by provider, model, kind of task (main chat, subagents, background calls, advisor) and chat, with an estimated cost at Anthropic's list prices (scaled by each provider's price percentage; for the subscription, what the API would have charged). *Settings… → Usage* shows it with charts, together with what is left of the Claude subscription's and Antigravity's 5-hour and weekly limits; the menu shows today's total and the limits.

Optionally, Claude Code's compaction, advisor consultations and read-only subagents (Explore, Plan; they read the project's files) can go to Antigravity (Google's agent, through `agy acp`; Gemini.app bundles it and shares its sign-in). *Settings… → Antigravity* switches each on, picks the model and thinking level per task (by default the newest Gemini Neon, low thinking for compaction and high for the advisor and Explore; "newest" choices such as `claude-opus-latest` follow new versions), and lists every request sent there with its prompt preview and answer. Each request waits for your approval in the menu (or a notification) unless **Approve automatically** is ticked; refused, expired or failed requests go the usual way. Sign in right there, with your Google account in the browser or with a Gemini API key; no terminal needed. Antigravity sees Claude Code's memory (`CLAUDE.md` and the auto memory stay in even when old messages are cut) and, by default, nothing else: no file or terminal access. **Let Antigravity read the project's files** lets it read (never change) the chat's project, for example its decision records. Note that Antigravity's terms do not cover third-party apps driving `agy` on a consumer Google plan; with a Gemini API key configured in agy this concern goes away.

## Install

Download [Claumaleon.dmg](https://github.com/kriakiku/claumaleon/releases/latest/download/Claumaleon.dmg) from the latest release, open it, drag Claumaleon to Applications and launch it. On first launch it starts the proxy in the background (it shows up as `claumaleond` in System Settings → General → Login Items, and keeps running at login with the menu closed). In *Settings… → General* turn on **Route Claude Code through Claumaleon** and restart Claude Code.

To remove it: *Settings… → General → Uninstall…* (disconnects Claude Code and stops the proxy), then move the app to the Trash.

The app updates itself from GitHub Releases (*Settings… → General → Updates*). Releases are signed with the project's own certificate, so the Keychain keeps its permission across updates; Gatekeeper does not know that certificate, so the first launch needs *System Settings → Privacy & Security → Open Anyway*.

Build the disk image yourself with `mise run dmg` (gives `apps/menubar/build/Claumaleon.dmg`).

## Use

From the menu bar: pick where inference goes. *Settings…* adds providers, their keys and per-model routes. Keys live in the login Keychain (service `dev.kriakiku.claumaleon`), the configuration in `~/Library/Application Support/claumaleon/config.toml`, the usage log in `usage.jsonl` beside it (90 days at most), the log in `~/Library/Logs/claumaleon.log`.

The daemon inside the app is also a command-line client, for scripts:

```sh
alias claumaleon=/Applications/Claumaleon.app/Contents/MacOS/claumaleond
claumaleon provider add relay --url https://api.relay.example --auth bearer \
  --advisor emulate --price-percent 50
claumaleon key set relay                  # reads the key, hidden
claumaleon switch relay                   # or: claumaleon switch subscription
claumaleon routes 'claude-haiku-*=subscription'
claumaleon claude on                      # or off
claumaleon status
claumaleon usage --hours 24
claumaleon antigravity set --compact on --advisor on --auto-approve off
claumaleon antigravity                    # history; approve N / reject N
```

## Limits

- The desktop app's ordinary chat uses claude.ai, not the API: it is not routed.
- Providers must speak the Anthropic Messages API. Server-side tools other than the advisor need `--drop-tool` when the provider cannot run them. An emulated advisor sees a text transcript (without thinking, long tool results cut), not the exact context Anthropic's would.
- Costs are estimates from the public price list; models without a known price are counted but not priced.
- The system prompt and the dangerous-tool classifier context still contain paths of your machine; the `User-Agent` still names Claude Code.

## Development

`mise run check` is the gate. See [AGENTS.md](AGENTS.md) and [docs/](docs/).
