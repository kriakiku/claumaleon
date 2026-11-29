// The app's view of the daemon. Every routing change goes through the daemon, which validates
// and persists it; the app shows the state the daemon answers with and holds no secrets.
// The app also owns the daemon's lifecycle: it registers the LaunchAgent shipped inside the
// bundle with SMAppService, so the proxy runs at login with the app closed.

import AppKit
import Foundation
import Observation
import ServiceManagement

@MainActor
@Observable
final class AppState {
    static let shared = AppState()
    static let subscription = "subscription"
    /// The LaunchAgent in Contents/Library/LaunchAgents.
    static let agentPlist = "dev.kriakiku.claumaleon.daemon.plist"

    private(set) var status: DaemonStatus?
    private(set) var error: String?
    private(set) var busy = false
    private(set) var agentStatus: SMAppService.Status = .notRegistered
    private(set) var openAtLogin = false
    /// Set after Claude Code's settings changed, until the app restarts.
    private(set) var claudeNeedsRestart = false
    /// Today's usage totals, for the menu.
    private(set) var today: UsageRow?
    /// Whether the daemon was restarted once because it was older than the app.
    private var restartedForVersion = false

    /// The app's version; nil in `swift run` builds without a bundle.
    static let appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String

    private let client = ControlClient(socketPath: ControlClient.defaultPath())
    private let agent = SMAppService.agent(plistName: AppState.agentPlist)

    var active: String { status?.active ?? Self.subscription }
    var providers: [ProviderStatus] { status?.providers ?? [] }
    var routes: [RouteRule] { status?.routes ?? [] }
    var running: Bool { status != nil }
    var claudeConnected: Bool { status?.claude.connected ?? false }

    // MARK: Lifecycle

    /// First launch: registers the daemon. Later launches: reads the state.
    func bootstrap() async {
        readServiceStatus()
        if agentStatus == .notRegistered || agentStatus == .notFound {
            await startProxy()
        } else {
            await refresh()
        }
    }

    func readServiceStatus() {
        agentStatus = agent.status
        openAtLogin = SMAppService.mainApp.status == .enabled
    }

    func startProxy() async {
        do {
            try agent.register()
        } catch {
            readServiceStatus()
            if agentStatus != .requiresApproval {
                self.error = "Could not start the proxy: \(error.localizedDescription)"
                return
            }
        }
        readServiceStatus()
        await waitForDaemon()
    }

    func stopProxy() async {
        do {
            try await agent.unregister()
        } catch {
            self.error = "Could not stop the proxy: \(error.localizedDescription)"
        }
        readServiceStatus()
        await refresh()
    }

    func restartProxy() async {
        try? await agent.unregister()
        try? await Task.sleep(for: .milliseconds(500))
        await startProxy()
    }

    func openLoginItems() {
        SMAppService.openSystemSettingsLoginItems()
    }

    func setOpenAtLogin(_ enabled: Bool) {
        do {
            if enabled {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
        } catch {
            self.error = "Could not change the login item: \(error.localizedDescription)"
        }
        readServiceStatus()
    }

    /// Disconnects Claude Code and removes the proxy; the app can then go to the Trash.
    func uninstall() async {
        if claudeConnected {
            await perform(.connectClaude(false))
        }
        try? await agent.unregister()
        if openAtLogin {
            try? await SMAppService.mainApp.unregister()
        }
        readServiceStatus()
        status = nil
        error = nil
    }

    private func waitForDaemon() async {
        for _ in 0..<20 {
            if await perform(.status, quiet: true) { return }
            try? await Task.sleep(for: .milliseconds(250))
        }
        await refresh()
    }

    // MARK: Requests

    func refresh() async {
        readServiceStatus()
        if await perform(.status) {
            await restartIfOutdated()
            let midnight = Int64(Calendar.current.startOfDay(for: Date()).timeIntervalSince1970 * 1000)
            today = await usage(sinceMs: midnight)?.totals
        } else {
            today = nil
        }
    }

    /// After an update the bundle holds a new daemon, but launchd still runs the old one until it
    /// is restarted. Restarts once per launch when the versions differ.
    private func restartIfOutdated() async {
        guard !restartedForVersion, let app = Self.appVersion, app != "0.0.0",
              let daemon = status?.version, daemon != app
        else { return }
        restartedForVersion = true
        await restartProxy()
    }

    /// Usage since `sinceMs`; nil when the daemon cannot answer.
    func usage(sinceMs: Int64) async -> UsageReport? {
        let client = self.client
        return await Task.detached { try? client.usage(sinceMs: sinceMs) }.value
    }

    func switchTo(_ target: String) async {
        await perform(.switchTo(target))
    }

    func connectClaude(_ enabled: Bool) async {
        if await perform(.connectClaude(enabled)) {
            claudeNeedsRestart = true
        }
    }

    /// Saves a provider, then its key when one was typed. Returns whether everything succeeded.
    func save(id: String, provider: ProviderConfig, key: String) async -> Bool {
        guard await perform(.putProvider(id: id, provider: provider)) else { return false }
        if !key.isEmpty {
            return await perform(.setKey(id: id, key: key))
        }
        return true
    }

    @discardableResult
    func remove(_ id: String) async -> Bool {
        await perform(.removeProvider(id))
    }

    @discardableResult
    func deleteKey(_ id: String) async -> Bool {
        await perform(.deleteKey(id))
    }

    @discardableResult
    func setRoutes(_ routes: [RouteRule]) async -> Bool {
        await perform(.setRoutes(routes))
    }

    @discardableResult
    private func perform(_ request: ControlRequest, quiet: Bool = false) async -> Bool {
        busy = true
        defer { busy = false }
        let client = self.client
        let result = await Task.detached { () -> Result<DaemonStatus, Error> in
            Result { try client.call(request) }
        }.value
        switch result {
        case .success(let status):
            self.status = status
            self.error = nil
            return true
        case .failure(let failure):
            if case ControlError.refused = failure {
                self.error = failure.localizedDescription
            } else {
                self.status = nil
                if !quiet && agentStatus == .enabled {
                    self.error = failure.localizedDescription
                }
            }
            return false
        }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        // `Claumaleon --unregister` removes the daemon of this copy of the app and exits:
        // for development builds and scripted removal. Settings and keys are kept.
        if CommandLine.arguments.contains("--unregister") {
            Task { @MainActor in
                try? await SMAppService.agent(plistName: AppState.agentPlist).unregister()
                try? await SMAppService.mainApp.unregister()
                exit(0)
            }
            return
        }
        Task { @MainActor in
            _ = Updater.shared
            await AppState.shared.bootstrap()
        }
    }
}
