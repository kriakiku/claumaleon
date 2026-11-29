// The settings window: the proxy and Claude Code, providers (with their keys), per-model routes,
// requests handed to Antigravity, token usage and estimated cost, Claude Code's chats.

import AppKit
import SwiftUI

struct SettingsView: View {
    @Environment(AppState.self) private var state

    var body: some View {
        VStack(spacing: 0) {
            TabView {
                GeneralTab().tabItem { Text("General") }
                ProvidersTab().tabItem { Text("Providers") }
                RoutesTab().tabItem { Text("Routes") }
                AntigravityTab().tabItem { Text("Antigravity") }
                UsageTab().tabItem { Text("Usage") }
                ChatsTab().tabItem { Text("Chats") }
            }
            .padding()
            if let error = state.error {
                Text(error)
                    .font(.callout)
                    .foregroundStyle(.red)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding([.horizontal, .bottom])
            }
        }
        .task { await state.refresh() }
    }
}

// MARK: - General

struct GeneralTab: View {
    @Environment(AppState.self) private var state
    @State private var confirmUninstall = false

    var body: some View {
        Form {
            Section("Proxy") {
                LabeledContent("State") {
                    HStack(spacing: 6) {
                        ProxyBadge()
                        Text(stateText)
                    }
                }
                if let status = state.status {
                    LabeledContent("Address", value: status.proxyURL)
                    LabeledContent("Certificate") {
                        Text(status.caCert).textSelection(.enabled).truncationMode(.middle)
                    }
                }
                HStack {
                    if state.running {
                        Button("Restart") { Task { await state.restartProxy() } }
                        Button("Stop") { Task { await state.stopProxy() } }
                    } else {
                        ProxyControls()
                    }
                }
                .disabled(state.busy)
            }

            Section("Claude Code") {
                ClaudeToggle(compact: false)
                Text("Points Claude Code (the CLI and the desktop app's Code tab) at the proxy by "
                    + "setting HTTPS_PROXY and NODE_EXTRA_CA_CERTS in ~/.claude/settings.json. "
                    + "The subscription stays signed in; only inference is rerouted.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if Updater.shared.enabled {
                UpdatesSection()
            }

            Section("App") {
                Toggle("Open Claumaleon at login", isOn: Binding(
                    get: { state.openAtLogin },
                    set: { state.setOpenAtLogin($0) }
                ))
                Text("The proxy runs at login on its own; this only adds the menu bar icon.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Uninstall…", role: .destructive) { confirmUninstall = true }
            }
        }
        .formStyle(.grouped)
        .confirmationDialog(
            "Disconnect Claude Code and remove the proxy?",
            isPresented: $confirmUninstall
        ) {
            Button("Uninstall", role: .destructive) {
                Task {
                    await state.uninstall()
                    NSWorkspace.shared.activateFileViewerSelecting([Bundle.main.bundleURL])
                }
            }
        } message: {
            Text("Providers, keys and the certificate are kept. Move Claumaleon to the Trash afterwards.")
        }
    }

    private var stateText: String {
        if state.running { return "Running" }
        switch state.agentStatus {
        case .requiresApproval: return "Needs approval in Login Items"
        case .enabled: return "Not answering"
        default: return "Stopped"
        }
    }
}

// MARK: - Updates

struct UpdatesSection: View {
    @State private var updater = Updater.shared
    @State private var automatic = Updater.shared.automaticallyChecks
    @State private var download = Updater.shared.automaticallyDownloads

    var body: some View {
        Section("Updates") {
            LabeledContent("Version", value: AppState.appVersion ?? "development build")
            Toggle("Check for updates automatically", isOn: $automatic)
                .onChange(of: automatic) { _, on in updater.automaticallyChecks = on }
            Toggle("Download and install updates automatically", isOn: $download)
                .onChange(of: download) { _, on in updater.automaticallyDownloads = on }
                .disabled(!automatic)
            HStack {
                Button("Check now") { updater.check() }
                    .disabled(!updater.canCheck)
                if let last = updater.lastCheck {
                    Text("Last checked \(last, style: .relative) ago")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Text("Releases come from github.com/kriakiku/claumaleon; each one is signed, and the app "
                + "refuses an update whose signature does not match.")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - Providers

private let newProvider = "\u{0}new"

struct ProvidersTab: View {
    @Environment(AppState.self) private var state
    @State private var selection: String? = newProvider

    var body: some View {
        HSplitView {
            List(selection: $selection) {
                Label("New provider", systemImage: "plus").tag(newProvider)
                Section("Providers") {
                    ForEach(state.providers) { p in
                        HStack {
                            Text(p.id)
                            Spacer()
                            if !p.hasKey {
                                Image(systemName: "key.slash").foregroundStyle(.orange).help("No key")
                            }
                            if state.active == p.id {
                                Image(systemName: "checkmark").help("Active")
                            }
                        }
                        .tag(p.id)
                    }
                }
            }
            .frame(minWidth: 170, maxWidth: 220)

            ProviderEditor(
                provider: state.providers.first { $0.id == selection },
                onSaved: { selection = $0 },
                onRemoved: { selection = newProvider }
            )
            .id(selection)
            .frame(minWidth: 380)
        }
    }
}

struct ProviderEditor: View {
    @Environment(AppState.self) private var state
    let provider: ProviderStatus?
    let onSaved: (String) -> Void
    let onRemoved: () -> Void

    @State private var id = ""
    @State private var url = ""
    @State private var auth = "bearer"
    @State private var models = ""
    @State private var dropTools = ""
    @State private var dropBetas = ""
    @State private var advisor = "pass"
    @State private var pricePercent = 100
    @State private var key = ""

    var body: some View {
        Form {
            TextField("Id", text: $id, prompt: Text("relay"))
                .disabled(provider != nil)
            TextField("URL", text: $url, prompt: Text("https://api.example.com"))
            Picker("Key goes in", selection: $auth) {
                Text("Authorization: Bearer").tag("bearer")
                Text("x-api-key").tag("x-api-key")
            }
            SecureField(
                "API key",
                text: $key,
                prompt: Text(provider?.hasKey == true ? "stored; type to replace" : "required")
            )
            Section("Compatibility") {
                Picker("Advisor tool", selection: $advisor) {
                    Text("Pass through").tag("pass")
                    Text("Emulate in the proxy").tag("emulate")
                    Text("Remove").tag("drop")
                }
                Text(advisorHelp).font(.caption).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                TextField("Drop tools", text: $dropTools, prompt: Text("web_search_"))
                    .help("Comma-separated tool type prefixes the provider cannot serve")
                TextField("Drop betas", text: $dropBetas, prompt: Text("context-management-"))
                    .help("Comma-separated anthropic-beta prefixes to remove")
                VStack(alignment: .leading) {
                    Text("Model renames, one `from=to` per line")
                        .font(.caption).foregroundStyle(.secondary)
                    TextEditor(text: $models)
                        .font(.system(.body, design: .monospaced))
                        .frame(minHeight: 60)
                }
            }
            Section("Cost estimate") {
                Stepper(value: $pricePercent, in: 0...1000, step: 5) {
                    LabeledContent("Price", value: "\(pricePercent)% of Anthropic's list price")
                }
                Text("Only for the estimates in the Usage tab: a relay at half price is 50%.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            HStack {
                if let provider {
                    Button("Remove", role: .destructive) {
                        Task { if await state.remove(provider.id) { onRemoved() } }
                    }
                    .disabled(state.active == provider.id)
                    if provider.hasKey {
                        Button("Delete key") { Task { await state.deleteKey(provider.id) } }
                            .disabled(state.active == provider.id)
                    }
                }
                Spacer()
                Button(provider == nil ? "Add" : "Save") { Task { await save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(id.isEmpty || url.isEmpty || state.busy)
            }
        }
        .formStyle(.grouped)
        .onAppear(perform: load)
    }

    private func load() {
        guard let p = provider else { return }
        id = p.id
        url = p.url
        auth = p.auth
        dropTools = p.dropTools.joined(separator: ", ")
        dropBetas = p.dropBetas.joined(separator: ", ")
        advisor = p.advisor
        pricePercent = p.pricePercent
        models = p.models.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: "\n")
    }

    private func save() async {
        let config = ProviderConfig(
            url: url.trimmingCharacters(in: .whitespaces),
            auth: auth,
            models: parseRenames(models),
            dropTools: list(dropTools),
            dropBetas: list(dropBetas),
            advisor: advisor,
            pricePercent: pricePercent
        )
        let savedId = id.trimmingCharacters(in: .whitespaces)
        if await state.save(id: savedId, provider: config, key: key.trimmingCharacters(in: .whitespacesAndNewlines)) {
            key = ""
            onSaved(savedId)
        }
    }

    private var advisorHelp: String {
        switch advisor {
        case "emulate":
            "Claude Code's advisor keeps working: the provider gets an ordinary advisor tool, and "
                + "the proxy asks the advisor model (routed like any other model) and answers the call."
        case "drop":
            "The advisor tool and its history are removed before the request reaches the provider."
        default:
            "Sent as is. Only for providers that serve Anthropic's advisor tool themselves."
        }
    }

    private func list(_ text: String) -> [String] {
        text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }

    private func parseRenames(_ text: String) -> [String: String] {
        var out: [String: String] = [:]
        for line in text.split(separator: "\n") {
            let parts = line.split(separator: "=", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            if parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty { out[parts[0]] = parts[1] }
        }
        return out
    }
}

// MARK: - Routes

private struct RouteRow: Identifiable, Equatable {
    let id = UUID()
    var model: String
    var target: String

    init(_ rule: RouteRule) {
        model = rule.model
        target = rule.target
    }

    var rule: RouteRule { RouteRule(model: model.trimmingCharacters(in: .whitespaces), target: target) }
}

struct RoutesTab: View {
    @Environment(AppState.self) private var state
    @State private var rows: [RouteRow] = []

    private var edited: [RouteRule] { rows.map(\.rule).filter { !$0.model.isEmpty } }

    var body: some View {
        VStack(alignment: .leading) {
            Text("Requests whose model matches a pattern go to its target; the first match wins. "
                + "Everything else goes to the target chosen in the menu. "
                + "A pattern is a model name, or a prefix ending in `*`.")
                .font(.callout).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            List {
                ForEach($rows) { $row in
                    HStack {
                        TextField("Model pattern", text: $row.model, prompt: Text("claude-haiku-*"))
                        Picker("", selection: $row.target) {
                            Text("Subscription").tag(AppState.subscription)
                            ForEach(state.providers) { Text($0.id).tag($0.id) }
                        }
                        .frame(width: 160)
                        Button {
                            rows.removeAll { $0.id == row.id }
                        } label: { Image(systemName: "minus.circle") }
                        .buttonStyle(.borderless)
                    }
                }
                .onMove { rows.move(fromOffsets: $0, toOffset: $1) }
            }
            HStack {
                Button("Add route") {
                    rows.append(RouteRow(RouteRule(model: "", target: AppState.subscription)))
                }
                Spacer()
                Button("Revert") { rows = state.routes.map(RouteRow.init) }
                Button("Save") { Task { await state.setRoutes(edited) } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(edited == state.routes || state.busy)
            }
        }
        .onAppear { rows = state.routes.map(RouteRow.init) }
        .onChange(of: state.routes) { _, new in rows = new.map(RouteRow.init) }
    }
}
