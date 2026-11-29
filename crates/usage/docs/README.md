# claumaleon-usage

Token accounting for Claude Code traffic. Pure: no I/O, no clock (times come from the caller).

- `describe(&HeaderMap, body) -> RequestInfo`: what a Messages request is for. Session from `x-claude-code-session-id` or `metadata.user_id` (`…_session_<id>` or a JSON string with `session_id`), at most `MAX_SESSION` bytes; project from the system prompt's `working directory:` line, at most `MAX_PROJECT` bytes; kind (`TaskKind`): `main`, `subagent` (subagent system prompt), `compact` (Claude Code compacting the conversation: the last user message asks for "a detailed summary of" it, `route::offload::is_compact`), `utility` (no tools: titles, summaries, suggestions), `advisor` (set by the proxy for emulated advisor calls).
- `Scanner::new(stream)`, `push(chunk)`, `finish() -> Scanned`: reads the usage the API reports while the response passes through. SSE: `message_start` and `message_delta` usage merged, model and stop reason, plus `usage.iterations` entries of type `advisor_message` (Anthropic's own advisor) as separate `(model, Tokens)`. JSON: the body up to `MAX_JSON_BYTES` (4 MiB); larger bodies are not counted.
- `Tokens`: input, output, 5m and 1h cache writes, cache reads (`from_usage` reads an API `usage` object).
- `Record`: one request as stored (time, target, model, session, project, kind, tokens, HTTP status, duration, stop reason). The daemon keeps them as JSON lines.
- `rate(model, prompt_tokens)` / `cost(model, &Tokens)`: Anthropic list prices per MTok (input, 5m write, 1h write, read, output), matched by the longest known prefix on a name boundary (`claude-opus-4-8-20260101` is `claude-opus-4-8`); Haiku 5.5's long-prompt tier applies above 100k prompt tokens. Unknown models have no price.
- `report(records, since_ms, percent) -> Report`: totals, by target, model and kind (costliest first), by chat (latest `MAX_SESSIONS`), hourly buckets per target, and the latest `MAX_RECENT` requests. Cost is list price × `percent(target)` / 100; for the subscription it shows what the same tokens would cost on the API. Requests without a price are counted in `unpriced`.

Prices are estimates from the public price list and must be updated when Anthropic changes it (`src/price.rs`).
