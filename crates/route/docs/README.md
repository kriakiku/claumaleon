# claumaleon-route

Routing configuration and the pure rewrite of Claude Code requests. No I/O, no clock, no randomness.

## Configuration

`Config::parse` reads TOML (at most `MAX_CONFIG_BYTES`) and validates it; `Config::to_toml` writes it back (providers in id order, deterministic).

```toml
default = "relay"

[antigravity]                     # hand tasks to Antigravity (`agy acp`); all off by default
compact = true                    # Claude Code's compaction
advisor = true                    # advisor consultations
explore = false                   # read-only subagents (Explore, Plan); they read the project
auto_approve = false              # else each waits for approval in the app
api_key = false                   # sign in with the stored Gemini API key, not the Google account
project_files = false             # let the agent read (only read) the chat's project files
compact_model = "gemini-neon-latest"   # optional; this is the default
compact_thought_level = "low"          # optional; default "low"
advisor_model = "claude-opus-latest"   # optional; default "gemini-neon-latest"
advisor_thought_level = "high"         # optional; default "high"
explore_model = "gemini-carbon-latest" # optional; default "gemini-neon-latest"
explore_thought_level = "high"         # optional; default "high"

[[routes]]                        # tried in order, first match wins
model = "claude-haiku-*"          # exact name, or prefix + one trailing `*`
target = "subscription"

[providers.relay]
url = "https://api.relay.example" # https; http only on loopback
auth = "bearer"                   # or "x-api-key"
drop_tools = ["advisor_"]         # tool type prefixes to remove, with their history blocks
drop_betas = ["context-management-"] # anthropic-beta prefixes to remove
advisor = "emulate"               # Anthropic's advisor tool: "pass" (default), "emulate" or "drop"
price_percent = 50                # price vs. Anthropic's list price, for estimates (0..=1000, default 100)
[providers.relay.models]
"claude-opus-5-5" = "vendor/opus" # renames
```

Guarantees: every target names an existing provider; provider ids are `[a-z0-9-]`, 1 to 32 bytes, never `subscription`; lists and maps are capped (`MAX_PROVIDERS`, `MAX_ROUTES`, `MAX_MODEL_RENAMES`, `MAX_LIST`); texts are visible ASCII up to `MAX_TEXT`; unknown fields are refused.

## Rewrite

- `credential(headers)`: `Subscription` when an `Authorization` bearer token starts with `sk-ant-oat`.
- `is_inference(method, path)`: `POST /v1/messages` and below.
- `request_model(body)`, `resolve(config, model)`: the target of a request.
- Message Threads (`message-threads-2026-08-12`): a threaded request (`thread` object, `is_threaded`) carries only the messages after the previous one; Anthropic keeps the rest. `threads_refusal()` is the error message the proxy answers with when the whole conversation is needed; it names the beta and `anthropic-beta`, which is what makes Claude Code drop the beta for the session and resend the request whole.
- `strip_client_betas(headers)`: removes `claude-code-*`, for API-key requests that stay with Anthropic.
- `route(provider, key, path_and_query, headers, body) -> Routed`: drops `Authorization`, `x-api-key`, `Cookie`, `Proxy-Authorization`, `Host` and framing headers; sets the key (marked sensitive); filters `anthropic-beta` (`claude-code-*`, `oauth-*`, `drop_betas`); removes `metadata.user_id`, `data_flow`, `diagnostics`, the dropped tools and their history blocks (an emptied message gets a `"."` text block); applies the model rename. Refuses (`RouteError`) bodies over `MAX_BODY_BYTES`, compressed bodies, bodies that are not a JSON object, keys that are not one visible-ASCII header value, and paths that do not make a URL.

Advisor (`advisor` module): with `emulate`, `route` swaps the `advisor_*` tool for an ordinary `advisor` tool and returns its `AdvisorSpec` (model, max tokens, uses) in `Routed::advisor`; history `server_tool_use` + `advisor_tool_result` become `tool_use` + `tool_result` (redacted advice becomes a placeholder, unanswered calls are removed). With `drop`, the tool, its blocks and a forced `tool_choice` go. With either, `advisor-tool-*` betas are removed. `continue_turn` appends the provider's turn and the advice; `advisor_body` builds the advisor's request from a bounded text transcript; `advice_of` reads its answer. The transcript (also what Antigravity reads) is: the system prompt (48 KiB at most), tool names, then Claude Code's memory pinned in a `<memory>` section (the `<system-reminder>` blocks of the first user message, where Claude Code puts `CLAUDE.md` and its auto memory; `MAX_MEMORY_BYTES`, 64 KiB), then as many of the latest messages as fit, so the memory survives when old messages are left out; `error_code` maps HTTP statuses to Anthropic's advisor error codes.

Antigravity: the `[antigravity]` section (`compact`, `advisor`, `explore`, `auto_approve`, `api_key`, `project_files`, optional `compact_model`, `compact_thought_level`, `advisor_model`, `advisor_thought_level`, `explore_model`, `explore_thought_level`, checked as texts; left out of the file while all off). Unset, a task uses `DEFAULT_COMPACT` (`gemini-neon-latest`, `low`), `DEFAULT_ADVISOR` or `DEFAULT_EXPLORE` (`gemini-neon-latest`, `high`); `compact_task()` / `advisor_task()` / `explore_task()` give the `TaskModel` in force. 0.1.1's single `model` / `thought_level` are still read and apply to both tasks, but never written. `models` module: `…-latest` aliases. A model's family is its name without the version parts (`-`-separated parts of digits and dots), its alias the family plus `-latest`: `claude-opus-5-5` → `claude-opus-latest`, `gemini-4-neon` → `gemini-neon-latest`, `gemini-3.8-flash` → `gemini-flash-latest`; names without a version (`gpt-oss-120b-medium`) have none. `resolve(wanted, available)` gives the newest model of the family (versions compared part by part) or the name itself when it is not an alias; `aliases(available)` lists every alias with its model. `offload` module: `is_compact(request)`, `compact_prompt(body, files)` (a summarizing preamble and a text transcript of up to 2 MiB) and `advisor_prompt(body, in_progress, files)` (the advisor's instructions and a transcript of up to 400 KiB); without `files` they say "no tools", with it that the working directory is the project's checkout, to be read when it helps and never changed, `is_read_only_start(agent, request)` (an Explore or Plan subagent by `x-claude-code-agent-type` (`READ_ONLY_AGENTS`), or without the header by Claude Code's `READ_ONLY_MARKER` in the system prompt, and only its first request: user messages, no assistant message yet) and `explore_prompt(body)` (a preamble that has the agent stand in for the subagent, read the project, never change it or run commands, and answer with the final report only, then a transcript of up to 400 KiB), and `message` / `message_events` (`message_start_event` + `message_rest_events` when the start must go out early) to answer Claude Code with the agent's text as an Anthropic message (JSON, or the SSE sequence); `overloaded_event` ends a stream with an `overloaded_error`. `emulate_advisor(path, headers, body)`: a subscription request whose advisor tool is emulated on its own credentials (host and framing headers and `advisor-tool-*` betas removed); `None` without an advisor tool.

Streams: `sse::Decoder` (incremental, events at most `MAX_EVENT_BYTES`, fails for good on oversize or bad UTF-8) and `sse::Event::encode`; `message::MessageBuilder` rebuilds a message from stream events (text, thinking, tool input JSON, citations, usage), bounded by `MAX_BODY_BYTES`.

Tests: unit tests, proptests for the parsers and for "the subscription token never survives"; fuzz targets `route_config`, `route_request` (all three advisor modes) `response_stream` (SSE, message rebuilding, advisor helpers) and `offload_request` (compaction and read-only subagent detection, prompts, synthesized answers).
