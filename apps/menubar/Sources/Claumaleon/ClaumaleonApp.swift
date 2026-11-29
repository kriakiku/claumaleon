// The menu bar app: switch where Claude Code's inference goes, manage providers and routes.

import AppKit
import SwiftUI

@main
struct ClaumaleonApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var state = AppState.shared

    var body: some Scene {
        MenuBarExtra {
            MenuView()
                .environment(state)
        } label: {
            MenuBarIcon(
                onProvider: state.active != AppState.subscription,
                running: state.running,
                waiting: state.offloadsPending > 0
            )
        }
        .menuBarExtraStyle(.window)

        Window("Claumaleon", id: "settings") {
            SettingsView()
                .environment(state)
                .frame(minWidth: 800, minHeight: 520)
                .background(FullAppWindow())
        }
        .windowResizability(.contentMinSize)
    }
}

/// Makes the settings window behave like a regular app's while it is open: a Dock icon, the
/// app menu, Command-Tab and full screen. When it closes the app goes back to the menu bar
/// only (`LSUIElement`).
struct FullAppWindow: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        DispatchQueue.main.async {
            guard let window = view.window else { return }
            window.collectionBehavior.insert(.fullScreenPrimary)
            context.coordinator.watch(window)
            NSApp.setActivationPolicy(.regular)
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator() }

    @MainActor final class Coordinator {
        private var observer: NSObjectProtocol?

        func watch(_ window: NSWindow) {
            if let observer { NotificationCenter.default.removeObserver(observer) }
            observer = NotificationCenter.default.addObserver(
                forName: NSWindow.willCloseNotification, object: window, queue: .main
            ) { _ in
                MainActor.assumeIsolated {
                    _ = NSApp.setActivationPolicy(.accessory)
                }
            }
        }
    }
}

struct MenuView: View {
    @Environment(AppState.self) private var state
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Claumaleon").font(.headline)
                Spacer()
                ProxyBadge()
            }

            if let error = state.error {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if state.running {
                PendingOffloads()
                Text("Send inference to").font(.caption).foregroundStyle(.secondary)
                TargetRow(
                    title: "Subscription",
                    detail: "Anthropic, as signed in",
                    selected: state.active == AppState.subscription,
                    enabled: true
                ) {
                    Task { await state.switchTo(AppState.subscription) }
                }
                ForEach(state.providers) { provider in
                    TargetRow(
                        title: provider.id,
                        detail: provider.hasKey ? host(of: provider.url) : "no key yet",
                        selected: state.active == provider.id,
                        enabled: provider.hasKey
                    ) {
                        Task { await state.switchTo(provider.id) }
                    }
                }
                if !state.routes.isEmpty {
                    Text("\(state.routes.count) per-model route(s) apply first")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                UsageSummaryLine()
                LimitsSummaryLine()
                if let a = state.status?.antigravity, a.on {
                    Text("Antigravity: \([a.compact ? "compaction" : nil, a.advisor ? "advisor" : nil, a.explore ? "Explore" : nil, a.plan ? "Plan" : nil, a.general ? "general-purpose" : nil, a.utility ? "titles" : nil].compactMap { $0 }.joined(separator: ", "))"
                        + (a.autoApprove ? ", approved automatically" : ", asks first"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Divider()
                ClaudeToggle(compact: true)
            } else {
                ProxyControls()
            }

            Divider()
            HStack {
                Button("Settings…") {
                    openWindow(id: "settings")
                    NSApp.activate(ignoringOtherApps: true)
                }
                if Updater.shared.enabled {
                    Button("Updates…") { Updater.shared.check() }
                        .disabled(!Updater.shared.canCheck)
                }
                Spacer()
                Button("Quit") { NSApp.terminate(nil) }
                    .help("Closes the menu; the proxy keeps running")
            }
        }
        .padding(12)
        .frame(width: 300)
        .task {
            await state.refresh()
            if state.status?.antigravity?.on == true { await state.loadAntigravity() }
        }
    }

    private func host(of url: String) -> String {
        URL(string: url)?.host ?? url
    }
}

/// The chameleon in the menu bar (a template image, so macOS tints it for light and dark bars).
/// Dimmed while the proxy is not answering; a dot marks inference going to a provider, and an
/// orange mark a request waiting for approval.
struct MenuBarIcon: View {
    let onProvider: Bool
    let running: Bool
    var waiting = false

    /// Contents/Resources/ClaumaleonTemplate{,@2x,@3x}.png; nil in `swift run` builds without a
    /// bundle.
    private static let image: NSImage? = {
        guard let image = NSImage(named: "ClaumaleonTemplate") else { return nil }
        image.size = NSSize(width: 18, height: 18)
        image.isTemplate = true
        return image
    }()

    var body: some View {
        let base: NSImage = Self.image
            ?? NSImage(systemSymbolName: "lizard.fill", accessibilityDescription: nil)
            ?? NSImage()
        if waiting {
            Image(nsImage: Self.waitingImage(base))
                .accessibilityLabel("Claumaleon, a request waits for approval")
        } else {
            Image(nsImage: onProvider ? Self.badged(base) : base)
                .opacity(running ? 1 : 0.45)
                .accessibilityLabel(onProvider ? "Claumaleon, routed to a provider" : "Claumaleon")
        }
    }

    /// The icon with an orange dot (not a template, so the colour shows).
    private static func waitingImage(_ base: NSImage) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let out = NSImage(size: size, flipped: false) { rect in
            let tinted = base.copy() as? NSImage ?? base
            tinted.isTemplate = false
            NSGraphicsContext.current?.saveGraphicsState()
            tinted.draw(in: rect)
            NSColor.labelColor.set()
            rect.fill(using: .sourceAtop)
            NSGraphicsContext.current?.restoreGraphicsState()
            NSColor.systemOrange.setFill()
            NSBezierPath(ovalIn: NSRect(x: 11.5, y: 11.5, width: 6.5, height: 6.5)).fill()
            return true
        }
        out.isTemplate = false
        return out
    }

    /// The icon with a small dot in the top left corner, still a template.
    private static func badged(_ base: NSImage) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let out = NSImage(size: size, flipped: false) { rect in
            base.draw(in: rect)
            NSBezierPath(ovalIn: NSRect(x: 0.5, y: 13, width: 4.5, height: 4.5)).fill()
            return true
        }
        out.isTemplate = true
        return out
    }
}

/// A coloured dot for the proxy's state.
struct ProxyBadge: View {
    @Environment(AppState.self) private var state

    var body: some View {
        let (color, text): (Color, String) =
            state.running ? (.green, "Proxy running")
            : state.agentStatus == .requiresApproval ? (.orange, "Proxy needs approval")
            : (.red, "Proxy stopped")
        Circle().fill(color).frame(width: 8, height: 8).help(text)
    }
}

/// What to do when the proxy is not answering.
struct ProxyControls: View {
    @Environment(AppState.self) private var state

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            switch state.agentStatus {
            case .requiresApproval:
                Text("Allow Claumaleon in System Settings → General → Login Items to run the proxy.")
                    .font(.caption)
                    .fixedSize(horizontal: false, vertical: true)
                HStack {
                    Button("Open Login Items") { state.openLoginItems() }
                    Button("Check again") { Task { await state.startProxy() } }
                }
            case .enabled:
                Text("The proxy is starting or has stopped.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Restart proxy") { Task { await state.restartProxy() } }
            default:
                Text("The proxy is not running.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Start proxy") { Task { await state.startProxy() } }
            }
        }
        .disabled(state.busy)
    }
}

/// The switch that points Claude Code at the proxy.
struct ClaudeToggle: View {
    @Environment(AppState.self) private var state
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Route Claude Code through Claumaleon", isOn: Binding(
                get: { state.claudeConnected },
                set: { on in Task { await state.connectClaude(on) } }
            ))
            .toggleStyle(.switch)
            .controlSize(compact ? .small : .regular)
            .disabled(!state.running || state.busy)

            if let claude = state.status?.claude {
                if let problem = claude.problem {
                    Text(problem).font(.caption).foregroundStyle(.red)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !claude.conflicts.isEmpty {
                    Text("Claude Code settings also set \(claude.conflicts.joined(separator: ", ")), which bypasses the proxy.")
                        .font(.caption).foregroundStyle(.orange)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if state.claudeNeedsRestart {
                Text("Restart Claude Code to apply.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

struct TargetRow: View {
    let title: String
    let detail: String
    let selected: Bool
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack {
                Image(systemName: selected ? "largecircle.fill.circle" : "circle")
                    .foregroundStyle(selected ? Color.accentColor : Color.secondary)
                VStack(alignment: .leading, spacing: 1) {
                    Text(title)
                    Text(detail).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled || selected)
    }
}
