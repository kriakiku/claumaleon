# Architecture

```
Claude Code ──HTTPS_PROXY──▶ claumaleon proxy (127.0.0.1:8789)
                               │ CONNECT other hosts ─────────▶ tunnelled byte for byte
                               │ CONNECT api.anthropic.com ──▶ TLS with the local CA
                               ▼
                         route::credential / is_inference / resolve
                               │ subscription, not inference ─▶ api.anthropic.com unchanged
                               │ API key request ─────────────▶ api.anthropic.com minus claude-code-*
                               │ inference, target = provider ▶ route::route ─▶ provider URL
                               ▼
                         error JSON (fail closed) when the key, provider or body is missing
                               │ provider with advisor = emulate ▶ emulate loop (below)
                               ▼
                         response tap: usage Scanner ─▶ Record ─▶ mpsc ─▶ daemon ─▶ usage.jsonl

menu bar app / CLI ──JSON lines──▶ control.sock ──▶ daemon ──▶ config.toml (atomic, 0600)
                                                     │      └▶ Routing (in memory, swapped whole)
                                                     └──────▶ Keychain (provider keys, CA key)
```

## Crates

| Crate | Kind | Job |
| --- | --- | --- |
| `claumaleon-route` | library | `Config` (providers, default target, routes) and the pure rewrite of a request. No I/O. |
| `claumaleon-usage` | library | Token accounting: `describe` a request (chat, project, kind), `Scanner` for the usage in a response, list prices, `report`. No I/O. |
| `claumaleon-acp` | library | A minimal Agent Client Protocol client over any stream; refuses every tool permission. |
| `claumaleon-control` | library | The control protocol: request and response frames, versioned, bounded. |
| `claumaleon-secrets` | contract | `SecretStore` with zeroized `Secret` values and its conformance suite. |
| `claumaleon-secrets-keychain` | implementation | Generic passwords in the login Keychain. |
| `claumaleon-secrets-memory` | implementation | In-memory store for tests. |
| `claumaleon-proxy` | library (service) | hudsucker MITM handler, the CA, `Routing`. |
| `claumaleon-daemon` | library (service) | Applies control requests, owns the configuration file, serves the socket. |
| `claumaleon` (apps/claumaleon) | app | Composition root: `run` and the CLI client. Shipped as `claumaleond` inside the app. |
| apps/menubar | Swift app | The installed app: MenuBarExtra client of the control socket; registers the daemon with `SMAppService`. |

## Request flow

1. Claude Code sends `CONNECT api.anthropic.com:443`. `should_intercept_connect` says yes only for that host; hudsucker terminates TLS with a leaf certificate signed by the local CA.
2. `credential` looks for a subscription bearer token (`sk-ant-oat…`). Anything else stays with Anthropic; only the `claude-code-*` beta is removed.
3. Non-inference subscription requests pass unchanged. When everything targets the subscription the body is not even read.
4. Inference: the body is read up to `MAX_BODY_BYTES`, `request_model` picks the model, `resolve` the target (first matching route, else the default).
5. A provider target needs the provider's key from the secret store; `route` builds the new URL, headers and body. Any failure is a JSON error response in Anthropic's shape, shown by Claude Code.
6. Responses stream back unchanged, read on the way by the usage tap (`accept-encoding: identity` is asked for on inference so the usage can be read). When the body ends (or the client goes away) one `Record` goes to the daemon over a bounded channel; a full channel drops the record, never the response.

## Advisor emulation

For a provider with `advisor = "emulate"`, `route` replaces Anthropic's `advisor_20260301` tool with an ordinary `advisor` tool and turns earlier advisor blocks of the history into `tool_use`/`tool_result` pairs. The proxy then runs the turn itself (`emulate.rs`):

1. POST to the provider; relay its stream to Claude Code (block indices renumbered across iterations, one `message_start`).
2. When the provider calls `advisor` (and nothing else), its `tool_use` is shown to Claude Code as `server_tool_use`. The proxy builds an advisor request (a quoted transcript, bounded; `advisor_body`), resolves the advisor model like any other model (subscription with Claude Code's own headers, or a provider), keeps the stream alive with pings, and emits the advice as an `advisor_tool_result` block (or `advisor_tool_result_error` with Anthropic's error codes).
3. The provider's turn continues with the advice as a `tool_result` (`continue_turn`), at most `MAX_ADVISOR_CALLS` times; the final `message_delta` carries the summed usage and `usage.iterations`.

Every consultation is its own usage record (kind `advisor`).

## Antigravity

With `[antigravity]` switched on, the proxy offers compaction requests and advisor consultations to the daemon's `Offloads` (the `Offloader` trait) before sending them anywhere:

```
proxy: compaction / advisor ─▶ Offloads ─▶ pending (app: approve / refuse, 120 s) ─▶ agy acp ─▶ text
                                  │ refused, expired, failed ─▶ None ─▶ the usual route
                                  └▶ antigravity.json (history, previews)
proxy: text ─▶ Anthropic message (JSON or SSE) to Claude Code + usage record (target antigravity)
```

## State

- `config.toml`: the only persistent routing state, written only by the daemon (validate, write atomically, then swap into `Routing`).
- The Keychain: `provider.<id>` per provider key, `ca.key` for the CA's private key.
- `ca.pem`: the CA certificate, public, the value of `NODE_EXTRA_CA_CERTS`.
- `usage.jsonl`: one JSON line per inference request (time, target, model, session, project, kind, tokens, status, duration), mode 0600, 90 days and 50 000 records at most; never keys or content.
- `antigravity.json`: the latest 100 requests handed to Antigravity (prompt preview, answer up to 16 KiB, state, tokens), mode 0600.
- `control.sock`: mode 0600 in a 0700 directory; the daemon also checks the peer's uid.
