# claumaleon-transcript

Claude Code's chat transcripts read for people: which chats there are, their subagents and workflow runs, and what each said and did. Pure: no I/O, no clock; the daemon reads the files (`crates/daemon/src/chats.rs`).

Claude Code's layout (its own, undocumented format, so everything is lenient: unknown lines and blocks are skipped, never an error):

- chats: `~/.claude/projects/<dir>/<session>.jsonl`, a title in `<session>/custom-title.json`;
- subagents: `<session>/subagents/agent-<id>.jsonl` with `agent-<id>.meta.json` (type, description, model, the starting `toolUseId`, `finished`); workflow runs' agents in `<session>/subagents/workflows/<run>/`, the runs in `<session>/workflows/<run>.json` (name, summary, status, agent count, duration).

API:

- `ChatSummary`, `AgentSummary`, `WorkflowSummary`, `ChatDetail {chat, agents, workflows, agent?, transcript}`: what the control protocol carries (`chats` and `chat` requests).
- `Item` (`type`): `user {text, at_ms?}`, `assistant {text, at_ms?}`, `thinking {text}` (empty when Claude Code kept only the signature), `tool {id, name, summary, input, result?, error, agent?, at_ms?}` (the call with its result matched by id; `agent` is the subagent it started, from `toolUseResult.agentId` or the meta's `toolUseId`, `Transcript::link_agents`), `note {text}` (compaction, system reminders, local commands, task notifications, hand-backs).
- `TranscriptBuilder::new(sidechain)`: `push(bytes)` takes appended bytes and returns how many were used (up to the last newline, the caller keeps the rest); `line(bytes)` one line; `info()` the title, name, summary, first and last prompt and working directory seen; `view(max_items, max_bytes) -> Transcript` the newest items within the budget (always at least one), `earlier` counts the rest. Main transcripts skip `isSidechain` lines (older Claude Code wrote subagents there) and `api-request-blob` lines (whole API requests, duplicates).
- `custom_title`, `agent_meta`, `workflow`, `tool_summary` (a one-line summary of a tool's input: command, path, pattern, URL, description, …), `is_id`, `cut`.

Limits: a message or thought at most `MAX_TEXT` (32 KiB), a tool input `MAX_INPUT` (4 KiB, pretty JSON), a result `MAX_RESULT` (8 KiB), summaries `MAX_SUMMARY`, names `MAX_NAME`; the builder keeps the newest `MAX_KEPT_ITEMS` (3000); lines over `MAX_LINE` (16 MiB) are skipped; ids are 1 to `MAX_ID` (80) letters, digits, `-` and `_`.

Tests: unit tests on hand-written transcripts in Claude Code's shape; fuzz target `transcript_lines`.
