# claumaleon-proxy

The MITM proxy service, on hudsucker.

- `serve(listener, &CaMaterial, Arc<Routing>, Arc<dyn SecretStore>, UsageSink, Arc<dyn Offloader>, shutdown)`: serves until `shutdown` completes. Intercepts only `CONNECT api.anthropic.com`; every other CONNECT is tunnelled without being read. Keys are read from the store per request.
- `Routing`: the configuration in force, replaced whole (`replace`), read once per request (`current`).
- `CaMaterial::generate(year)`: a P-256 CA valid from January 1 of the previous year for `CA_YEARS`, `pathlen 0`, name-constrained to `api.anthropic.com`. `check()` verifies that certificate and key parse and match.
- `provider_key_name(id)` = `provider.<id>`, `ca_key_name()` = `ca.key`.

Per request (see `claumaleon-route` for the rewrite): API-key requests lose `claude-code-*` and go on; subscription requests that are not inference go on unchanged; inference goes to its target. A provider target with a missing key, an unreadable, compressed or oversized body is answered with an Anthropic-shaped JSON error (502, or 413 for size) and nothing is forwarded. Upstream connection failures are a 502 too. A Message Thread request (`thread` in the body) is answered with a 400 naming the `message-threads-2026-08-12` beta when its target is a provider or Antigravity takes compaction or the advisor: it holds only the newest messages, and Claude Code then drops the beta for the session and sends whole conversations. Responses stream.

Usage: every `POST /v1/messages` (subscription and providers; not `count_tokens`) is described (`claumaleon_usage::describe`) and its response is read on the way (`tap.rs`, `Scanner`); one `Record` goes to the `UsageSink` when the body ends, fails or is dropped (status 499 then). Anthropic's own advisor iterations become extra `advisor` records. `try_send`: a full sink loses the record, never delays the response. Inference requests are sent with `accept-encoding: identity`.

Advisor emulation (`emulate.rs`, providers with `advisor = "emulate"`): the proxy drives the turn with its own HTTP client (reqwest, rustls, no proxy, 30 s connect, 600 s read): relays the provider's stream, turns its `advisor` tool call into `server_tool_use`, consults the advisor model (resolved through the routes; the subscription with Claude Code's own credentials, a provider with its key) with pings every 15 s and a 300 s limit, emits `advisor_tool_result`, and continues the provider's turn, at most `MAX_ADVISOR_CALLS` consultations. Non-streaming requests get the same as one JSON message.

Antigravity (`Offloader`, `OFFLOAD_TARGET` = `antigravity`; `NoOffload` hands nothing over): with `[antigravity] compact = true`, a compaction request (`TaskKind::Compact`, any target) is turned into a text prompt (`route::offload::compact_prompt`) and offered to the offloader, with pings every 15 s on a stream while it waits; an answer becomes an Anthropic message (JSON or SSE) under the requested model name, plus a usage record with target `antigravity` and the agent's model; `None` sends the request the usual way. With `advisor = true`, every emulated consultation asks the offloader first (`route::offload::advisor_prompt`) and falls back to the advisor model; on the subscription the advisor tool is then emulated on Claude Code's own credentials (`route::emulate_advisor`) so Antigravity can answer it.

Logs: `routed` with the provider id, refusals with their kind, upstream status codes. Never headers, bodies, URLs or keys.

Tests: `tests/proxy.rs` runs a client that trusts a generated CA through the proxy to a fake provider on loopback (TLS interception, name constraint, routing, fail-closed paths, usage records, advisor emulation end to end, compaction and advisor handed to a fake offloader, declined and switched off, Message Threads refused).
