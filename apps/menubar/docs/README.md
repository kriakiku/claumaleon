# Claumaleon menu bar app

The app users install: SwiftUI `MenuBarExtra` (macOS 14+) with the Rust daemon inside the bundle. It holds no secrets and no configuration of its own; every action is one request on the daemon's control socket.

## Bundle

```
Claumaleon.app/Contents/
  MacOS/Claumaleon                     the menu bar app (LSUIElement)
  MacOS/claumaleond                    apps/claumaleon, release build
  Frameworks/Sparkle.framework         updates
  Resources/Assets.car                 app icon for macOS 26+ (light, dark, tinted), from Resources/AppIcon.icon
  Resources/AppIcon.icns               app icon for older systems
  Resources/ClaumaleonTemplate*.png    menu bar icon (template, 18 pt, @2x, @3x)
  Library/LaunchAgents/dev.kriakiku.claumaleon.daemon.plist
```

Icons: `Resources/AppIcon.icon` is an Icon Composer document (layers `Assets/1-branch` … `5-eye`, background #F6F1E7 / dark #16181D, branch #D3CBBC / dark #3A3F48); open it in Icon Composer to adjust, `bundle.sh` compiles it with `actool`. The menu bar icon is a template image, tinted by macOS; it is dimmed while the proxy does not answer and carries a dot while inference goes to a provider.

The LaunchAgent (`BundleProgram` `Contents/MacOS/claumaleond`, arguments `run`, RunAtLoad, KeepAlive) is registered with `SMAppService.agent`: no file in `~/Library/LaunchAgents`, no `launchctl`. macOS lists it in System Settings → General → Login Items; when the user turns it off there the app shows *needs approval* with a button to that pane.

## Behaviour

- The settings window behaves like a regular app's while it is open: a Dock icon, the app menu, Command-Tab and full screen (`FullAppWindow`); closing it leaves the menu bar icon only (`LSUIElement`).
- First launch registers the agent and waits for the socket. Later launches only read the state.
- Menu: the proxy's state (running, needs approval, stopped, with Start or Restart), the targets (subscription and every provider; a provider without a key cannot be chosen), how many per-model routes apply, today's requests, tokens and estimated cost, the least left of the Claude subscription's and Antigravity's 5-hour and weekly limits, what goes to Antigravity, requests waiting for approval (*Send to Antigravity* / *Usual way*), the Claude Code switch, *Settings…*, *Quit* (the proxy keeps running).
- *General*: proxy state, address and certificate, Restart and Stop; **Route Claude Code through Claumaleon** (`connect_claude`: the daemon writes `env.HTTPS_PROXY` and `env.NODE_EXTRA_CA_CERTS` in `~/.claude/settings.json` and reports conflicting `ANTHROPIC_*` entries); *Open Claumaleon at login* (`SMAppService.mainApp`); *Uninstall…* (disconnects Claude Code, unregisters agent and login item, reveals the app for the Trash; providers, keys and the CA stay).
- *Providers*: add or edit a provider (id, URL, how the key is sent, advisor mode: pass, emulate or remove, dropped tools and betas, model renames, price percentage for estimates) and type its key; remove a provider or delete its key (not while it is the active target).
- *Routes*: ordered `pattern → target` rows, saved as a whole.
- *Antigravity*: the account: *Sign in with* the Google account (*Sign in with Google…* opens the browser through the agent and the tab follows until it is done; *Sign out…* warns that Gemini.app and `agy` are signed out too) or a Gemini API key (typed into a secure field, sent to the daemon's Keychain, never kept by the app; a link to Google AI Studio); a link to Gemini.app when `agy` is missing. Below it two panes, *Requests* (the history; the count of waiting ones in its name) and *Settings* (scrolling): a *General* block and one block per task (compaction, advisor, Explore, Plan, titles), each with its switch in the title, what it does, its model and its fallback, and a *General-purpose subagents* block (its switch, what it does: Antigravity changes files and runs commands only through Claude Code's tools, with the Explore models; and *Give Explore and Plan Claude Code's tools too*). The settings: switches for compaction, advisor, *Hand Explore subagents to Antigravity* and *Hand Plan subagents to Antigravity* (they always read the project), *Hand titles, labels and recaps to Antigravity* (never asked about; an answer in another format goes the usual way), *Approve automatically*, *Let Antigravity read the project's files*, *Let it run commands that only read* (on by default; sandboxed), *Also let it read /tmp and Claude Code's folders* (on by default) and *More folders it may read* (*Add Folders…* picks folders, never the home folder or one holding it; each can be removed), *Switch models below* (the share of a model's Antigravity limits that must be left, default 15 %, or never), a model and a thinking picker for compaction, the advisor, Explore, Plan and *Titles and recaps* and a fallback pair under each (*None: go the usual way* among the choices), filled by *Check* (`probe_antigravity`): *Default* (Newest Claude Opus, falling back to Newest Gemini Neon, with low or high thinking), *Always the newest* (the `…-latest` aliases) and *This version* (the agent's models), the agent's version and plan or its error; the history (`antigravity` request; each entry named by its kind, subagent or background request: *Plan*, *Session title*, *Recap*, …) with state, tokens and timing, and per request its details (with *Also readable* folders, *Fell back* and why when the preferred model's limits were low), its steps (thoughts folded, each tool call with its files and status, refused ones in orange, the text it wrote; followed live while it runs), answer and prompt preview, with *Send to Antigravity* / *Usual way* while it waits, and *Clear*. While anything is handed over the app follows the queue every 2 s: a waiting request puts an orange dot on the menu bar icon and posts a notification with both answers as actions (`Notifier`, bundled app only).
- *Usage*: 24 hours, 7 or 30 days (`usage` request, refreshed every 15 s while open): what is left of each limit of the Claude subscription and of Antigravity (group and window, a bar, when it starts over, or why it cannot be read); cards for estimated cost, requests, tokens and cache hits; a Swift Charts bar chart per hour or day by provider (cost, tokens or requests); tables by provider, kind of task (main chat, subagents, background, compaction, advisor) and model with cost shares; chats (project, session, last activity); the latest requests with status and duration.
- *Chats*: Claude Code's chats, newest first, with a search field and a dot on the active ones; the chosen chat's subagents and workflow runs (a spinner while one works); the transcript of the chat or a subagent: prompts, answers (Markdown), thinking, notes and tool calls folded with their input and result (errors in red, a spinner while running, *Open the subagent* on the call that started one). Refreshed every 3 s while open; *Follow* keeps the newest at the bottom in view.

`Control.swift` mirrors `crates/control`: change both together.

## Releases and updates

Pushing a tag `v<version>` (the workspace version of `Cargo.toml`) runs `.github/workflows/release.yml` on a macOS runner: tests, `bundle.sh`, signing (the self-signed certificate, or a Developer ID with notarization), `SHA256SUMS`, a build provenance attestation, a keyless cosign bundle, then a GitHub release with generated notes and these assets: `Claumaleon.dmg`, `Claumaleon.dmg.sigstore.json`, `SHA256SUMS`, `appcast.xml`. A tag with `-` (`v0.2.0-beta.1`) is a prerelease and is never offered as an update.

```sh
# bump [workspace.package] version in Cargo.toml, commit, then:
git tag v0.2.0 && git push origin v0.2.0
```

Updates use [Sparkle](https://sparkle-project.org) 2.10.1 (`Updater.swift`). `SUFeedURL` is `https://github.com/kriakiku/claumaleon/releases/latest/download/appcast.xml`, so the app always reads the appcast of the latest release; it checks daily (*Settings → General → Updates*: automatic checks, automatic install, *Check now*; the menu has *Updates…*). An update is installed only when the DMG's EdDSA signature matches `SUPublicEDKey`. After an update the app sees a daemon older than itself (`status.version`) and restarts it once.

`CFBundleShortVersionString` is the Cargo version, `CFBundleVersion` the commit count (`CLAUMALEON_BUILD` overrides); Sparkle compares the latter.

Repository secrets (environment `release`):

| Secret | Needed | What |
| --- | --- | --- |
| `SPARKLE_ED_PRIVATE_KEY` | yes | `mise run sparkle-key -- export-key \| gh secret set SPARKLE_ED_PRIVATE_KEY --env release`. The pair lives in the maintainer's login Keychain (account `dev.kriakiku.claumaleon`); losing it means existing installs can no longer verify updates. |
| `SIGNING_P12`, `SIGNING_PASSWORD`, `SIGNING_IDENTITY` | yes | The self-signed `Claumaleon Code Signing` certificate (.p12 in base64, its password, its name), in the `release` environment. Its identity is also in the maintainer's login Keychain. Losing it means one more round of Keychain prompts after the next update, nothing worse. |
| `DEVELOPER_ID_P12`, `DEVELOPER_ID_PASSWORD`, `DEVELOPER_ID_IDENTITY` | no | Used instead of the self-signed certificate when present: base64 of the Developer ID Application certificate (.p12), its password, its name (`Developer ID Application: …`). |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | no | Notarization with `notarytool` (an app-specific password). |

Releases are signed with the self-signed certificate: every release has the same designated requirement (identifier and certificate), so the Keychain keeps trusting the daemon after an update (an ad-hoc signature changed with every build and made macOS ask for each item again). Gatekeeper does not trust the certificate, so the first launch still needs *System Settings → Privacy & Security → Open Anyway* (or `xattr -dr com.apple.quarantine /Applications/Claumaleon.app`). No hardened runtime: it would refuse to load Sparkle, which has no Team ID. Updates installed by Sparkle are not quarantined.

`sparkle.sh` fetches Sparkle's tools (checked against a pinned SHA-256) into `build/sparkle`: `public-key`, `export-key`, `sign <file>`, `verify <file> <signature>` (against `SUPublicEDKey`; the release workflow runs it on the appcast, so a wrong secret fails the release instead of breaking updates). `appcast.sh` writes the one-item appcast of a release.

## Build

- `mise run menubar`: the Rust release binary, the SwiftPM release build and the bundle, signed ad hoc, in `apps/menubar/build/Claumaleon.app`.
- `mise run dmg`: the same plus `apps/menubar/build/Claumaleon.dmg` (the app and an `Applications` link).
- `CLAUMALEON_SIGN="Claumaleon Code Signing"` signs like a release; `CLAUMALEON_SIGN="Developer ID Application: …"` adds the hardened runtime and a timestamp (notarization runs only in the workflow).
- `Claumaleon.app/Contents/MacOS/Claumaleon --unregister` removes the agent and login item of that copy and exits: use it before deleting a development build, since registrations are tied to the app's path.

Quirks: the ad-hoc signature of a local build changes with every build, so the Keychain asks again for the CA key after a rebuild. `CLAUMALEON_HOME` in the app's environment points the app at another daemon directory (the agent itself always uses the default).
