# claumaleon

Keep Claude Code on your subscription; send its inference wherever you choose.

A personal project of [kriakiku](https://github.com/kriakiku/claumaleon), built by the rules of [dojo](https://github.com/peleda-app/dojo) (copied to [docs/RULES.md](docs/RULES.md); `dojo-registry.toml` registers this repository for `mise run dojo`).

Claude Code (the CLI, and the Code tab of the desktop app) talks to `api.anthropic.com`. claumaleon runs a small proxy on your Mac that Claude Code uses through `HTTPS_PROXY`. The proxy decrypts only `api.anthropic.com` (with its own local CA, trusted by Claude Code alone) and leaves every other connection untouched. For each inference request (`POST /v1/messages`) it decides where it goes:

- **subscription**: on to Anthropic, unchanged;
- **a provider** (any Anthropic-compatible API): re-signed with that provider's API key, without the subscription token, the `claude-code-*` and `oauth-*` betas, the account id (`metadata.user_id`) and the session identifiers (`data_flow`, `diagnostics`), with per-provider fixes (dropped tools and betas, model renames). Anthropic's server-side advisor tool can be emulated for providers that cannot run it: the proxy answers the provider's advisor call by asking the advisor model itself (on the subscription or another provider) and hands Claude Code the result in Anthropic's shape.

Everything else (login, telemetry, MCP registry) stays on the subscription, so Claude Code keeps working as if nothing changed. Switching is instant and touches no Claude Code configuration.

The default target applies to every model; per-model routes (`claude-haiku-* → subscription`) are tried first.

Every inference request is counted: tokens (input, output, cache writes and reads) by provider, model, kind of task (main chat, subagents, background calls, advisor) and chat, with an estimated cost at Anthropic's list prices (scaled by each provider's price percentage; for the subscription, what the API would have charged). *Settings… → Usage* shows it with charts, together with what is left of the Claude subscription's and Antigravity's 5-hour and weekly limits; the menu shows today's total and the limits.

*Settings… → Chats* shows every Claude Code chat, newest first, with its subagents and workflow runs, and the whole transcript of each: prompts, answers, thinking and tool calls with their input and result, refreshed while they run (`claumaleon chats` in a terminal).

Optionally, Claude Code's compaction, advisor consultations, Explore and Plan subagents (each switched on its own; they read the project's files) and its background titles, session names, tool labels and recaps can go to Antigravity (Google's agent, through `agy acp`; Gemini.app bundles it and shares its sign-in). *Settings… → Antigravity* switches each on, picks the model and thinking level per task and a fallback (by default the newest Claude Opus, then the newest Gemini Neon, with low thinking for compaction and background requests and high for the advisor, Explore and Plan; "newest" choices such as `claude-opus-latest` follow new versions). A model is used until less than 15 % (adjustable) of its Antigravity limits is left in the 5-hour or the weekly window, then the fallback; when both run low, the request goes the usual way, and lists every request sent there with its prompt preview and answer. Each request waits for your approval in the menu (or a notification) unless **Approve automatically** is ticked (background requests never ask; their answer is checked against the format Claude Code expects, and only the requests whose format is known go at all); refused, expired or failed requests go the usual way. Sign in right there, with your Google account in the browser or with a Gemini API key; no terminal needed. Antigravity sees Claude Code's memory (`CLAUDE.md` and the auto memory stay in even when old messages are cut) and, by default, nothing else: no file or terminal access. **Let Antigravity read the project's files** lets it read (never change) the chat's project, for example its decision records. Whenever it reads files it may also read `/tmp` and Claude Code's own folders (transcripts and tool outputs, memory, plans, skills; never its settings), which can be switched off, and any folders you add under *More folders it may read*, run commands that only read (`git log`, `git diff`, `grep`, …; sandboxed, switchable) and search the web. Explore and Plan read the whole folder a chat worked in, not only its current checkout. **General-purpose subagents** (switched on their own) can go to Antigravity too: it reads and searches with its own tools, but changes files and runs commands only through Claude Code's own tools, which Claude Code runs as its subagent's calls, with your permission rules, hooks and checkpoints (Explore and Plan can get those tools as well). Note that Antigravity's terms do not cover third-party apps driving `agy` on a consumer Google plan; with a Gemini API key configured in agy this concern goes away.

## Install

Download [Claumaleon.dmg](https://github.com/kriakiku/claumaleon/releases/latest/download/Claumaleon.dmg) from the latest release, open it, drag Claumaleon to Applications and launch it. On first launch it starts the proxy in the background (it shows up as `claumaleond` in System Settings → General → Login Items, and keeps running at login with the menu closed). In *Settings… → General* turn on **Route Claude Code through Claumaleon** and restart Claude Code.

To remove it: *Settings… → General → Uninstall…* (disconnects Claude Code and stops the proxy), then move the app to the Trash.

The app updates itself from GitHub Releases (*Settings… → General → Updates*). Releases are signed with the project's own certificate. macOS still asks once after each update before the daemon may read its Keychain item (all keys are kept in one item; without an Apple Team ID macOS knows each release only by its hash): enter your password and choose *Always Allow*. Gatekeeper does not know that certificate, so the first launch needs *System Settings → Privacy & Security → Open Anyway*.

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
claumaleon chats                          # Claude Code's chats; chats SESSION [--agent ID]
```

## Limits

- The desktop app's ordinary chat uses claude.ai, not the API: it is not routed.
- Providers must speak the Anthropic Messages API. Server-side tools other than the advisor need `--drop-tool` when the provider cannot run them. An emulated advisor sees a text transcript (without thinking, long tool results cut), not the exact context Anthropic's would.
- Costs are estimates from the public price list; models without a known price are counted but not priced.
- The system prompt and the dangerous-tool classifier context still contain paths of your machine; the `User-Agent` still names Claude Code.

## Development

`mise run check` is the gate. See [AGENTS.md](AGENTS.md) and [docs/](docs/).
