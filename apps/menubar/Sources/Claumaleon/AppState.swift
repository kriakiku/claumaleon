// The app's view of the daemon. Every routing change goes through the daemon, which validates
// and persists it; the app shows the state the daemon answers with and holds no secrets.
// The app also owns the daemon's lifecycle: it registers the LaunchAgent shipped inside the
// bundle with SMAppService, so the proxy runs at login with the app closed.

import AppKit
import Foundation
import Observation
import ServiceManagement
import UserNotifications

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
    /// The subscriptions' limits, for the menu.
    private(set) var limits: UsageLimits?
    /// Whether the daemon was restarted once because it was older than the app.
    private var restartedForVersion = false
    /// The Antigravity history and agent, once loaded.
    private(set) var antigravity: AntigravityReport?
    /// Waiting requests already announced in a notification.
    private var announced = Set<Int64>()
    private var watching = false

    /// The app's version; nil in `swift run` builds without a bundle.
    static let appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String

    private let client = ControlClient(socketPath: ControlClient.defaultPath())
    private let agent = SMAppService.agent(plistName: AppState.agentPlist)

    var active: String { status?.active ?? Self.subscription }
    var providers: [ProviderStatus] { status?.providers ?? [] }
    var routes: [RouteRule] { status?.routes ?? [] }
    var running: Bool { status != nil }
    var claudeConnected: Bool { status?.claude.connected ?? false }
    /// Handed-over requests waiting for the user.
    var offloadsPending: Int { status?.offloadsPending ?? 0 }

    // MARK: Lifecycle

    /// First launch: registers the daemon. Later launches: reads the state.
    func bootstrap() async {
        Notifier.shared.setUp()
        watchAntigravity()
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
            let report = await usage(sinceMs: midnight)
            today = report?.totals
            limits = report?.limits
        } else {
            today = nil
            limits = nil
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
    /// Claude Code's chats, most recent first; nil when the daemon cannot be reached.
    func chats(limit: Int = 80) async -> [ChatSummary]? {
        let client = self.client
        return await Task.detached { try? client.chats(limit: limit) }.value
    }

    /// A chat and the transcript of the chat or of its subagent `agent`.
    func chat(session: String, agent: String?) async -> Result<ChatDetail, Error> {
        let client = self.client
        return await Task.detached {
            Result { try client.chat(session: session, agent: agent) }
        }.value
    }

    func usage(sinceMs: Int64) async -> UsageReport? {
        let client = self.client
        return await Task.detached { try? client.usage(sinceMs: sinceMs) }.value
    }

    // MARK: Antigravity

    /// While anything is handed to Antigravity, follows the queue every 2 seconds so waiting
    /// requests show in the menu (and a notification) before they expire.
    private func watchAntigravity() {
        guard !watching else { return }
        watching = true
        Task { @MainActor in
            while true {
                try? await Task.sleep(for: .seconds(2))
                guard status?.antigravity?.on == true else { continue }
                let client = self.client
                guard let fresh = await Task.detached(operation: { try? client.call(.status) }).value
                else { continue }
                let before = status?.offloadsPending ?? 0
                status = fresh
                let running = antigravity?.entries.contains { $0.pending || $0.state == "running" } ?? false
                if (fresh.offloadsPending ?? 0) > 0 || before > 0 || running {
                    await loadAntigravity()
                }
            }
        }
    }

    func loadAntigravity() async {
        await antigravityCall(.antigravity)
    }

    func setAntigravity(_ settings: AntigravitySettings) async {
        await perform(.setAntigravity(settings))
    }

    func probeAntigravity() async {
        await antigravityCall(.probeAntigravity, timeout: 60)
    }

    func signInAntigravity() async {
        await antigravityCall(.signInAntigravity)
    }

    func signOutAntigravity() async {
        await antigravityCall(.signOutAntigravity, timeout: 60)
    }

    /// Stores the Gemini API key in the daemon's Keychain; the app keeps no copy.
    func saveGeminiKey(_ key: String) async -> Bool {
        await perform(.setGeminiKey(key))
    }

    func deleteGeminiKey() async {
        await perform(.deleteGeminiKey)
    }

    func clearOffloads() async {
        await antigravityCall(.clearOffloads)
    }

    func decide(_ id: Int64, approve: Bool) async {
        await antigravityCall(.decideOffload(id: id, approve: approve))
        Notifier.shared.withdraw(id)
        await perform(.status, quiet: true)
    }

    private func antigravityCall(_ request: ControlRequest, timeout: Int = 5) async {
        let client = self.client
        let result = await Task.detached { () -> Result<AntigravityReport, Error> in
            Result { try client.antigravity(request, timeout: timeout) }
        }.value
        switch result {
        case .success(let report):
            antigravity = report
            announce(report)
        case .failure(let failure):
            if case ControlError.refused = failure { error = failure.localizedDescription }
        }
    }

    /// Posts a notification for each newly waiting request.
    private func announce(_ report: AntigravityReport) {
        let pending = report.entries.filter(\.pending)
        for entry in pending where !announced.contains(entry.id) {
            Notifier.shared.ask(entry)
        }
        let ids = Set(pending.map(\.id))
        for gone in announced.subtracting(ids) { Notifier.shared.withdraw(gone) }
        announced = ids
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

/// Notifications asking to approve a handed-over request, with the answers as actions.
/// Only in a bundled app: the notification center needs a bundle identifier.
final class Notifier: NSObject, UNUserNotificationCenterDelegate, @unchecked Sendable {
    static let shared = Notifier()
    private static let category = "offload"
    private static let approve = "approve"
    private static let reject = "reject"

    private var center: UNUserNotificationCenter? {
        Bundle.main.bundleIdentifier == nil ? nil : UNUserNotificationCenter.current()
    }

    func setUp() {
        guard let center else { return }
        center.delegate = self
        center.setNotificationCategories([
            UNNotificationCategory(
                identifier: Self.category,
                actions: [
                    UNNotificationAction(identifier: Self.approve, title: "Send to Antigravity"),
                    UNNotificationAction(identifier: Self.reject, title: "Usual way"),
                ],
                intentIdentifiers: []
            ),
        ])
        center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    func ask(_ entry: OffloadEntry) {
        guard let center else { return }
        let content = UNMutableNotificationContent()
        content.title = "\(Fmt.kind(entry.kind)): send to Antigravity?"
        content.body = [Fmt.project(entry.project), Fmt.bytes(entry.promptBytes)]
            .compactMap { $0 }.joined(separator: " · ")
            + ". Without an answer it goes the usual way in 2 minutes."
        content.categoryIdentifier = Self.category
        content.userInfo = ["id": entry.id]
        content.sound = .default
        center.add(UNNotificationRequest(identifier: "offload-\(entry.id)", content: content, trigger: nil))
    }

    func withdraw(_ id: Int64) {
        center?.removeDeliveredNotifications(withIdentifiers: ["offload-\(id)"])
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .sound]
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        guard let id = response.notification.request.content.userInfo["id"] as? Int64 else { return }
        let action = response.actionIdentifier
        switch action {
        case Self.approve: await AppState.shared.decide(id, approve: true)
        case Self.reject: await AppState.shared.decide(id, approve: false)
        default: await MainActor.run { NSApp.activate(ignoringOtherApps: true) }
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
