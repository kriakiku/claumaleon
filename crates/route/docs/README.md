# claumaleon-route

Routing configuration and the pure rewrite of Claude Code requests. No I/O, no clock, no randomness.

## Configuration

`Config::parse` reads TOML (at most `MAX_CONFIG_BYTES`) and validates it; `Config::to_toml` writes it back (providers in id order, deterministic).

```toml
default = "relay"                 # "subscription" or a provider id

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
- `strip_client_betas(headers)`: removes `claude-code-*`, for API-key requests that stay with Anthropic.
- `route(provider, key, path_and_query, headers, body) -> Routed`: drops `Authorization`, `x-api-key`, `Cookie`, `Proxy-Authorization`, `Host` and framing headers; sets the key (marked sensitive); filters `anthropic-beta` (`claude-code-*`, `oauth-*`, `drop_betas`); removes `metadata.user_id`, `data_flow`, `diagnostics`, the dropped tools and their history blocks (an emptied message gets a `"."` text block); applies the model rename. Refuses (`RouteError`) bodies over `MAX_BODY_BYTES`, compressed bodies, bodies that are not a JSON object, keys that are not one visible-ASCII header value, and paths that do not make a URL.

Advisor (`advisor` module): with `emulate`, `route` swaps the `advisor_*` tool for an ordinary `advisor` tool and returns its `AdvisorSpec` (model, max tokens, uses) in `Routed::advisor`; history `server_tool_use` + `advisor_tool_result` become `tool_use` + `tool_result` (redacted advice becomes a placeholder, unanswered calls are removed). With `drop`, the tool, its blocks and a forced `tool_choice` go. With either, `advisor-tool-*` betas are removed. `continue_turn` appends the provider's turn and the advice; `advisor_body` builds the advisor's request from a bounded text transcript; `advice_of` reads its answer; `error_code` maps HTTP statuses to Anthropic's advisor error codes.

Streams: `sse::Decoder` (incremental, events at most `MAX_EVENT_BYTES`, fails for good on oversize or bad UTF-8) and `sse::Event::encode`; `message::MessageBuilder` rebuilds a message from stream events (text, thinking, tool input JSON, citations, usage), bounded by `MAX_BODY_BYTES`.

Tests: unit tests, proptests for the parsers and for "the subscription token never survives"; fuzz targets `route_config`, `route_request` (all three advisor modes) and `response_stream` (SSE, message rebuilding, advisor helpers).
