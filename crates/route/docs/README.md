# claumaleon-route

Routing configuration and the pure rewrite of Claude Code requests. No I/O, no clock, no randomness.

## Configuration

`Config::parse` reads TOML (at most `MAX_CONFIG_BYTES`) and validates it; `Config::to_toml` writes it back (providers in id order, deterministic).

```toml
default = "relay"

[antigravity]                     # hand tasks to Antigravity (`agy acp`); all off by default
compact = true                    # Claude Code's compaction
advisor = true                    # advisor consultations
explore = false                   # Explore subagents; they read the project
plan = false                      # Plan subagents; they read the project
utility = false                   # titles, session names, tool labels, recaps; never asked about
auto_approve = false              # else each waits for approval in the app
api_key = false                   # sign in with the stored Gemini API key, not the Google account
project_files = false             # let the agent read (only read) the chat's project files
claude_dirs = true                # also /tmp and Claude Code's folders whenever it reads files (default)
read_dirs = ["/Users/me/notes"]   # more folders it may read whenever it reads files
compact_model = "claude-opus-latest"   # optional; this is the default
compact_thought_level = "low"          # optional; default "low"
advisor_model = "gemini-carbon-latest" # optional; default "claude-opus-latest"
advisor_thought_level = "high"         # optional; default "high"
explore_model = "claude-opus-latest"   # optional; this is the default
explore_thought_level = "high"         # optional; default "high"
plan_model = "claude-opus-latest"      # optional; this is the default (plan_thought_level "high")
utility_model = "claude-opus-latest"   # optional; this is the default (utility_thought_level "low")
compact_fallback_model = "gemini-neon-latest"  # optional; the default, "none" for none
explore_fallback_thought_level = "high"        # optional; per task like the above
min_left = 15                     # optional; pass a model over below 15% of its limits left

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

Antigravity: the `[antigravity]` section (`compact`, `advisor`, `explore`, `plan`, `utility`, `general` (general-purpose subagents, with the Explore models), `claude_tools` (Claude Code's tools for Explore and Plan too), `auto_approve`, `api_key`, `project_files`, `read_dirs` (absolute paths checked by `check_read_dir`: at most `MAX_READ_DIR` bytes, no control characters, `.` or `..` parts, not `/`; at most `MAX_LIST`), `claude_dirs` (on when unset: `claude_dirs()`), `read_commands` (on when unset: `read_commands()`; read-only shell commands, sandboxed, whenever files are read), optional `{compact,advisor,explore,plan,utility}_model` and `…_thought_level`, the same with `_fallback_` (`compact_fallback_model`, …), checked as texts, and `min_left`, a percentage up to 100; left out of the file while all off). Unset, a task prefers `DEFAULT_COMPACT` (`claude-opus-latest`, `low`), `DEFAULT_ADVISOR`, `DEFAULT_EXPLORE` or `DEFAULT_PLAN` (`claude-opus-latest`, `high`), `DEFAULT_UTILITY` (`claude-opus-latest`, `low`) and falls back to `DEFAULT_COMPACT_FALLBACK` / `DEFAULT_UTILITY_FALLBACK` (`gemini-neon-latest`, `low`), `DEFAULT_ADVISOR_FALLBACK`, `DEFAULT_EXPLORE_FALLBACK` or `DEFAULT_PLAN_FALLBACK` (`gemini-neon-latest`, `high`); a fallback model `NO_FALLBACK` (`none`) or equal to the preferred one means none. `{compact,advisor,explore,plan,utility}_task()` give the preferred `TaskModel`, `…_chain()` the models in order, `min_left_fraction()` the share of limits a model needs left (`DEFAULT_MIN_LEFT`, 15 %, when unset), `extra_read_dirs(home)` every directory the agent may read besides the task's own: with `claude_dirs` `SYSTEM_READ_DIRS` (`/private/tmp`) and `CLAUDE_READ_DIRS` under the home directory (`~/.claude/projects`, `plans`, `skills`, `plugins`, `agents`, `commands`, `todos`, `uploads`; never `~/.claude` as a whole, whose settings, shell snapshots and session environments may hold secrets), then `read_dirs`, without repeats. 0.1.1's single `model` / `thought_level` are still read and apply to both tasks, but never written. `models` module: `…-latest` aliases. A model's family is its name without the version parts (`-`-separated parts of digits and dots), its alias the family plus `-latest`: `claude-opus-5-5` → `claude-opus-latest`, `gemini-4-neon` → `gemini-neon-latest`, `gemini-3.8-flash` → `gemini-flash-latest`; names without a version (`gpt-oss-120b-medium`) have none. `resolve(wanted, available)` gives the newest model of the family (versions compared part by part) or the name itself when it is not an alias; `aliases(available)` lists every alias with its model. `QuotaGroup::of_model` puts a model in Antigravity's limit group (`gemini…` → `Gemini`, `claude…` / `gpt…` → `ClaudeGpt`), `QuotaGroup::of_limit` an `agy /usage` group name. `offload` module: `is_compact(request)`, `compact_prompt(body, files)` (a summarizing preamble and a text transcript of up to 2 MiB) and `advisor_prompt(body, in_progress, files)` (the advisor's instructions and a transcript of up to 400 KiB); without `files` they say "no tools", with it that the working directory is the folder the conversation worked in, to be read when it helps and never changed, that nothing outside it can be read (and the advisor still advises then), `is_read_only_start(agent, request)` (an Explore or Plan subagent by `x-claude-code-agent-type` (`READ_ONLY_AGENTS`), or without the header by Claude Code's `READ_ONLY_MARKER` in the system prompt, and only its first request: user messages, no assistant message yet), `read_only_agent(agent, body)` (`Plan` by the header or, without it, `PLAN_MARKER` in the system prompt; else `Explore`) and `explore_prompt(body)` (a preamble that has the agent stand in for the subagent, read the project, search the web when it needs outside facts, never change files, and answer with the final report only, then a transcript of up to 400 KiB); `READ_COMMANDS_NOTE` / `NO_COMMANDS_NOTE` end a prompt that reads files with which commands may run; `is_general_start(agent, request)` and `general_prompt(body)` (`GENERAL_PREAMBLE`: read with your own tools, change files and run commands only with the `mcp_claude_*` tools, name the files changed) for general-purpose subagents (`GENERAL_AGENT`), `CLAUDE_TOOLS_NOTE` for Explore and Plan given the tools (MCP server `CLAUDE_TOOLS_SERVER`, `claude`). The bridge (`offload/bridge.rs`): `claude_tools(request)` (the request's custom tools with a name and an object schema, at most `MAX_TOOLS` / `MAX_TOOLS_BYTES`; typed server tools left out), `tool_use_id(token, n)` / `token_of(id)` (`TOOL_ID_PREFIX` `toolu_cmln`, an alphanumeric token of at most `MAX_TOKEN`), `tool_results(request)` (the results in the last user message when all are ours and of one token, as MCP content: text, base64 images, anything else named but left out) and `fit_input(schema, input)` (only the schema's properties unless it allows more; Antigravity adds `toolSummary`). `message` / `message_events` take the calls too (`ToolUse`, rendered as `tool_use` blocks with `stop_reason: tool_use`); `message` / `message_events` (`message_start_event` + `message_rest_events` when the start must go out early) to answer Claude Code with the agent's text as an Anthropic message (JSON, or the SSE sequence); `overloaded_event` ends a stream with an `overloaded_error`. Background requests (`offload/helper.rs`): `helper_task(body)` recognizes Claude Code's `Helper`s by their exact instructions: the session title (`TITLE_MARKER` in the system prompt, `{"title"}`), the `/rename` name (`NAME_MARKER`, `{"name"}`), a remote session's title and branch (`BRANCH_MARKER` in the user message, `{"title","branch"}`), each without tools and with an `output_config.format` (or older `output_format`) JSON schema of exactly those string fields; the tool-call label (`LABEL_MARKER`, no tools, one line); and the recap shown on coming back (the last user message starts with `RECAP_MARKER`; Claude Code sends it as a fork of the whole conversation, tools included, so the prompt carries a transcript of up to `MAX_RECAP_TRANSCRIPT_BYTES`). Anything else, a schema of other fields included, is not recognized, so security classifiers and permission checks never leave. It gives a `HelperTask {helper, prompt, format}`: the instructions and input (each at most `MAX_HELPER_INPUT_BYTES`) and what to answer. `check_answer(format, text)` takes JSON from the first `{` to the last `}` and writes back only the expected fields (each one line, at most `MAX_FIELD_CHARS`), a label as one line without quotes or a `Label:` prefix (`MAX_LABEL_CHARS`), a recap as plain text without code (`MAX_RECAP_CHARS`); anything else is an error. `emulate_advisor(path, headers, body)`: a subscription request whose advisor tool is emulated on its own credentials (host and framing headers and `advisor-tool-*` betas removed); `None` without an advisor tool.

Streams: `sse::Decoder` (incremental, events at most `MAX_EVENT_BYTES`, fails for good on oversize or bad UTF-8) and `sse::Event::encode`; `message::MessageBuilder` rebuilds a message from stream events (text, thinking, tool input JSON, citations, usage), bounded by `MAX_BODY_BYTES`.

Tests: unit tests, proptests for the parsers and for "the subscription token never survives"; fuzz targets `route_config`, `route_request` (all three advisor modes) `response_stream` (SSE, message rebuilding, advisor helpers) and `offload_request` (compaction and read-only subagent detection, prompts, synthesized answers).
