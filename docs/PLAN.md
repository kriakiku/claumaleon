# Plan

## Stage 1: switch providers (done)

- Routing configuration: providers, default target, per-model routes (the groundwork for model routing).
- The rewrite ported from the mitmproxy addon of the maintainer's dotfiles: credentials, betas, identifiers, dropped tools with their history, model renames, fail closed.
- MITM proxy for `api.anthropic.com` only, CA with a name constraint, key in the Keychain.
- Daemon with control socket; CLI; Claude Code settings.
- One app: the daemon inside the bundle, `SMAppService`, management in the app, DMG.
- SwiftUI menu bar app: switch, providers, keys, routes.
- Advisor emulation for providers that cannot run Anthropic's advisor tool.
- Token and cost accounting per provider, model, kind of task and chat; Usage tab and menu summary.
- CI, tag-driven releases on GitHub, updates through Sparkle.
- The dotfiles mitmproxy setup (`claude-mode`, `claude-proxy` LaunchAgent) removed; claumaleon replaces it.
- Compaction and advisor consultations handed to Antigravity (`agy acp`), with approval, auto-approve and a history in the app.
- Explore and Plan subagents handed to Antigravity; the Claude subscription's and Antigravity's limits in the app, menu and CLI.
- Antigravity tasks on Claude Opus first, Gemini Neon when Opus's limits run low, the usual target when both do.
- Plan subagents switched apart from Explore; Claude Code's titles, session names, tool labels and recaps handed to Antigravity with checked answers; the settings window as a regular app window (Dock, full screen).
- Chats tab: Claude Code's chats, their subagents and workflow runs, and everything each said and did.

## Stage 2: models

- Per-model routes in daily use; a model list per provider (what it serves) to offer in the UI.
- Thinking blocks when a conversation moves between providers mid-session (signatures of one provider are rejected by another; docs/QUESTIONS.md).
- Provider test request from the UI ("does this key work").

## Stage 3: comfort and visibility

- Last error kind per provider in the status.
- Debug dump with credentials redacted, switched on from the UI.
- Developer ID signing and notarization for releases (the workflow is ready; it needs the certificate secrets), so Gatekeeper opens the app without *Open Anyway*.

## Open ideas

- Removing local paths from the system prompt and the classifier context (docs/QUESTIONS.md).
