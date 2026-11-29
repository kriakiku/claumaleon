# claumaleon-acp

A minimal client of the [Agent Client Protocol](https://agentclientprotocol.com) (JSON-RPC 2.0, one message per line), enough to hand one prompt to an agent such as Antigravity's `agy acp` and read the answer. No I/O of its own: `Client<R, W>` works over any `AsyncRead`/`AsyncWrite` (the child's stdout and stdin in claumaleon, a duplex pipe in tests).

- `Client::initialize() -> AgentInfo`: protocol version 1; offers no file system and no terminal.
- `authenticate(method)`: `auth::GOOGLE` (`oauth-personal`: the agent opens the browser and waits for the loopback redirect, so it answers only when the user is done) or `auth::GEMINI_API_KEY` (the key in the agent's `GEMINI_API_KEY`, for this process only). `logout()`. Agents answer `AUTH_REQUIRED` (-32000) when a sign-in is needed.
- `new_session(cwd) -> Session`: no MCP servers. The session's `configOptions` (model, thinking level, mode) become `SessionOption`s with their choices; Antigravity's plan name (`_meta.antigravity.tier.name`) becomes `Session::plan`.
- `set_option(session, option, value)`: `session/set_config_option`.
- `prompt(session, text) -> Answer`: one text prompt; collects `agent_message_chunk` text (at most `MAX_ANSWER`, 1 MiB) until the turn ends, then reads `stopReason` and `usage` (input, output, thought, cached read).
- `prompt_observed(session, text, observer)`: the same, and the trace (`Answer::steps`) goes to the observer after every change. A `Step` is a `thought` or `message` (consecutive chunks joined), a `tool` call (id, title, kind, last status, the files it names, whether its permission was refused; never its output) or `cut`, where the kept trace ends (`MAX_STEPS` 300, `MAX_TRACE_TEXT` 32 KiB of text, titles and paths cut at `MAX_STEP_LABEL`, at most `MAX_STEP_PATHS` paths per call).
- `close(session)`.

Safety: every `session/request_permission` from the agent is answered with its reject option (or `cancelled` when it offers none) and counted in `Answer::denied`; any other request from the agent gets JSON-RPC error -32601. What the agent does without asking is its own: Antigravity reads files in the session's working directory freely (and asks for anything else). So the answer also counts `tool_calls` and `changed` (tool calls of `CHANGING_KINDS`, `edit`/`delete`/`move`/`execute`, that completed, which should never happen), and `Answer::final_text()` drops what the agent wrote before its last tool call ("let me read …"). Lines over `MAX_LINE` (8 MiB) are `AcpError::TooLarge`; a closed pipe is `Closed`; JSON-RPC errors are `Remote { code, message }`.

`decode(line) -> Incoming` (response, request or notification) is public for the fuzz target `acp_line`. Tests run a fake agent over `tokio::io::duplex`.
