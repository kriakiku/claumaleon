// Updates: Sparkle reads the appcast of the latest GitHub release (SUFeedURL in Info.plist) and
// installs a newer Claumaleon.dmg once its EdDSA signature matches SUPublicEDKey. After an
// update the app restarts the daemon, whose binary was replaced with the bundle.

import Observation
import Sparkle

@MainActor
@Observable
final class Updater: NSObject, SPUStandardUserDriverDelegate {
    static let shared = Updater()

    private(set) var canCheck = false
    private var controller: SPUStandardUpdaterController!
    private var observation: NSKeyValueObservation?

    /// False in builds without a feed (`swift run`): there is nothing to update.
    let enabled = Bundle.main.object(forInfoDictionaryKey: "SUFeedURL") != nil

    private override init() {
        super.init()
        controller = SPUStandardUpdaterController(
            startingUpdater: enabled, updaterDelegate: nil, userDriverDelegate: self)
        observation = controller.updater.observe(\.canCheckForUpdates, options: [.initial, .new]) {
            [weak self] updater, _ in
            // Sparkle changes the property on the main thread.
            MainActor.assumeIsolated { self?.canCheck = updater.canCheckForUpdates }
        }
    }

    var automaticallyChecks: Bool {
        get { controller.updater.automaticallyChecksForUpdates }
        set { controller.updater.automaticallyChecksForUpdates = newValue }
    }

    var automaticallyDownloads: Bool {
        get { controller.updater.automaticallyDownloadsUpdates }
        set { controller.updater.automaticallyDownloadsUpdates = newValue }
    }

    var lastCheck: Date? { controller.updater.lastUpdateCheckDate }

    func check() {
        controller.checkForUpdates(nil)
    }

    // A menu bar app has no Dock icon to badge: Sparkle shows scheduled updates gently,
    // without stealing focus.
    nonisolated var supportsGentleScheduledUpdateReminders: Bool { true }
}
