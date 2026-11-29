// Handing Claude Code's compaction, advisor and read-only subagent requests to Antigravity
// (`agy acp`): the
// settings, the history of what went there, and approving or refusing what waits.

import SwiftUI

/// What is handed to Antigravity (crates/route `Antigravity`).
struct AntigravitySettings: Codable, Hashable, Sendable {
    var compact = false
    var advisor = false
    /// Read-only subagents (Explore, Plan); they always read the project's files.
    var explore = false
    var autoApprove = false
    /// Sign in with the stored Gemini API key instead of the Google account.
    var apiKey = false
    /// Let the agent read (only read) the project's files.
    var projectFiles = false
    /// Per task; nil: the default (`defaultCompact` / `defaultAdvisor`). A model may be a
    /// `…-latest` alias such as `claude-opus-latest`.
    var compactModel: String?
    var compactThoughtLevel: String?
    var advisorModel: String?
    var advisorThoughtLevel: String?
    var exploreModel: String?
    var exploreThoughtLevel: String?

    /// crates/route `DEFAULT_COMPACT` / `DEFAULT_ADVISOR` / `DEFAULT_EXPLORE`.
    static let defaultCompact = (model: "gemini-neon-latest", level: "low")
    static let defaultAdvisor = (model: "gemini-neon-latest", level: "high")
    static let defaultExplore = (model: "gemini-neon-latest", level: "high")

    enum CodingKeys: String, CodingKey {
        case compact, advisor, explore
        case autoApprove = "auto_approve"
        case apiKey = "api_key"
        case projectFiles = "project_files"
        case compactModel = "compact_model"
        case compactThoughtLevel = "compact_thought_level"
        case advisorModel = "advisor_model"
        case advisorThoughtLevel = "advisor_thought_level"
        case exploreModel = "explore_model"
        case exploreThoughtLevel = "explore_thought_level"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        compact = try c.decodeIfPresent(Bool.self, forKey: .compact) ?? false
        advisor = try c.decodeIfPresent(Bool.self, forKey: .advisor) ?? false
        explore = try c.decodeIfPresent(Bool.self, forKey: .explore) ?? false
        autoApprove = try c.decodeIfPresent(Bool.self, forKey: .autoApprove) ?? false
        apiKey = try c.decodeIfPresent(Bool.self, forKey: .apiKey) ?? false
        projectFiles = try c.decodeIfPresent(Bool.self, forKey: .projectFiles) ?? false
        compactModel = try c.decodeIfPresent(String.self, forKey: .compactModel)
        compactThoughtLevel = try c.decodeIfPresent(String.self, forKey: .compactThoughtLevel)
        advisorModel = try c.decodeIfPresent(String.self, forKey: .advisorModel)
        advisorThoughtLevel = try c.decodeIfPresent(String.self, forKey: .advisorThoughtLevel)
        exploreModel = try c.decodeIfPresent(String.self, forKey: .exploreModel)
        exploreThoughtLevel = try c.decodeIfPresent(String.self, forKey: .exploreThoughtLevel)
    }

    var json: [String: Any] {
        var out: [String: Any] = [
            "compact": compact, "advisor": advisor, "explore": explore, "auto_approve": autoApprove,
            "api_key": apiKey,
            "project_files": projectFiles,
        ]
        if let compactModel { out["compact_model"] = compactModel }
        if let compactThoughtLevel { out["compact_thought_level"] = compactThoughtLevel }
        if let advisorModel { out["advisor_model"] = advisorModel }
        if let advisorThoughtLevel { out["advisor_thought_level"] = advisorThoughtLevel }
        if let exploreModel { out["explore_model"] = exploreModel }
        if let exploreThoughtLevel { out["explore_thought_level"] = exploreThoughtLevel }
        return out
    }

    /// Whether anything is handed over.
    var on: Bool { compact || advisor || explore }
}

struct OffloadTokens: Decodable, Hashable, Sendable {
    let input: Int
    let output: Int
    let cacheRead: Int

    enum CodingKeys: String, CodingKey {
        case input, output
        case cacheRead = "cache_read"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        input = try c.decodeIfPresent(Int.self, forKey: .input) ?? 0
        output = try c.decodeIfPresent(Int.self, forKey: .output) ?? 0
        cacheRead = try c.decodeIfPresent(Int.self, forKey: .cacheRead) ?? 0
    }
}

/// One request handed (or about to be handed) to Antigravity.
struct OffloadEntry: Decodable, Hashable, Identifiable, Sendable {
    let id: Int64
    let atMs: Int64
    /// `compact`, `advisor` or `subagent`.
    let kind: String
    let session: String?
    let project: String?
    let model: String?
    let promptBytes: Int64
    let promptPreview: String
    /// `pending`, `running`, `done`, `rejected`, `expired` or `failed`.
    let state: String
    /// `user` or `auto`.
    let approval: String?
    let agentModel: String?
    /// The project directory the agent could read.
    let files: String?
    let toolCalls: Int
    let answerBytes: Int64
    let answer: String?
    let tokens: OffloadTokens?
    let waitedMs: Int64
    let durationMs: Int64
    let error: String?
    /// How the agent went about it (latest entries only; live while it runs).
    let steps: [AgentStep]

    enum CodingKeys: String, CodingKey {
        case id, kind, session, project, model, state, approval, answer, tokens, error, files, steps
        case toolCalls = "tool_calls"
        case atMs = "at_ms"
        case promptBytes = "prompt_bytes"
        case promptPreview = "prompt_preview"
        case agentModel = "agent_model"
        case answerBytes = "answer_bytes"
        case waitedMs = "waited_ms"
        case durationMs = "duration_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(Int64.self, forKey: .id)
        atMs = try c.decode(Int64.self, forKey: .atMs)
        kind = try c.decode(String.self, forKey: .kind)
        session = try c.decodeIfPresent(String.self, forKey: .session)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        promptBytes = try c.decodeIfPresent(Int64.self, forKey: .promptBytes) ?? 0
        promptPreview = try c.decodeIfPresent(String.self, forKey: .promptPreview) ?? ""
        state = try c.decode(String.self, forKey: .state)
        approval = try c.decodeIfPresent(String.self, forKey: .approval)
        agentModel = try c.decodeIfPresent(String.self, forKey: .agentModel)
        files = try c.decodeIfPresent(String.self, forKey: .files)
        toolCalls = try c.decodeIfPresent(Int.self, forKey: .toolCalls) ?? 0
        answerBytes = try c.decodeIfPresent(Int64.self, forKey: .answerBytes) ?? 0
        answer = try c.decodeIfPresent(String.self, forKey: .answer)
        tokens = try c.decodeIfPresent(OffloadTokens.self, forKey: .tokens)
        waitedMs = try c.decodeIfPresent(Int64.self, forKey: .waitedMs) ?? 0
        durationMs = try c.decodeIfPresent(Int64.self, forKey: .durationMs) ?? 0
        error = try c.decodeIfPresent(String.self, forKey: .error)
        steps = try c.decodeIfPresent([AgentStep].self, forKey: .steps) ?? []
    }

    var pending: Bool { state == "pending" }
    var date: Date { Date(timeIntervalSince1970: Double(atMs) / 1000) }
}

/// One step of the agent's turn: a thought, text it wrote, a tool call, or the mark where the
/// kept trace ends.
struct AgentStep: Decodable, Hashable, Sendable {
    /// `thought`, `message`, `tool` or `cut`.
    let type: String
    let text: String?
    let title: String?
    let kind: String?
    let status: String?
    let paths: [String]
    let denied: Bool

    enum CodingKeys: String, CodingKey { case type, text, title, kind, status, paths, denied }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        type = try c.decode(String.self, forKey: .type)
        text = try c.decodeIfPresent(String.self, forKey: .text)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        kind = try c.decodeIfPresent(String.self, forKey: .kind)
        status = try c.decodeIfPresent(String.self, forKey: .status)
        paths = try c.decodeIfPresent([String].self, forKey: .paths) ?? []
        denied = try c.decodeIfPresent(Bool.self, forKey: .denied) ?? false
    }
}

struct AgentChoice: Decodable, Hashable, Sendable {
    let value: String
    let name: String
}

/// What the last start of the agent showed.
struct AgentState: Decodable, Hashable, Sendable {
    let checkedMs: Int64
    let path: String?
    let version: String?
    let plan: String?
    let models: [AgentChoice]
    /// `…-latest` aliases; each name is the model the alias stands for.
    let aliases: [AgentChoice]
    let thoughtLevels: [AgentChoice]
    /// nil until checked.
    let signedIn: Bool?
    /// A browser sign-in is under way.
    let signingIn: Bool
    let error: String?

    enum CodingKeys: String, CodingKey {
        case path, version, plan, models, aliases, error
        case checkedMs = "checked_ms"
        case thoughtLevels = "thought_levels"
        case signedIn = "signed_in"
        case signingIn = "signing_in"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        checkedMs = try c.decodeIfPresent(Int64.self, forKey: .checkedMs) ?? 0
        path = try c.decodeIfPresent(String.self, forKey: .path)
        version = try c.decodeIfPresent(String.self, forKey: .version)
        plan = try c.decodeIfPresent(String.self, forKey: .plan)
        models = try c.decodeIfPresent([AgentChoice].self, forKey: .models) ?? []
        aliases = try c.decodeIfPresent([AgentChoice].self, forKey: .aliases) ?? []
        thoughtLevels = try c.decodeIfPresent([AgentChoice].self, forKey: .thoughtLevels) ?? []
        signedIn = try c.decodeIfPresent(Bool.self, forKey: .signedIn)
        signingIn = try c.decodeIfPresent(Bool.self, forKey: .signingIn) ?? false
        error = try c.decodeIfPresent(String.self, forKey: .error)
    }
}

struct AntigravityReport: Decodable, Sendable {
    let entries: [OffloadEntry]
    let agent: AgentState?

    enum CodingKeys: String, CodingKey { case entries, agent }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        entries = try c.decodeIfPresent([OffloadEntry].self, forKey: .entries) ?? []
        agent = try c.decodeIfPresent(AgentState.self, forKey: .agent)
    }
}

extension Fmt {
    static func offloadState(_ s: String) -> (String, Color) {
        switch s {
        case "pending": ("Waiting", .orange)
        case "running": ("Running", .blue)
        case "done": ("Done", .green)
        case "rejected": ("Sent the usual way", .secondary)
        case "expired": ("Expired, sent the usual way", .secondary)
        case "failed": ("Failed, sent the usual way", .red)
        default: (s, .secondary)
        }
    }

    static func bytes(_ n: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: n, countStyle: .file)
    }
}

// MARK: - Settings tab

struct AntigravityTab: View {
    @Environment(AppState.self) private var state
    @State private var selection: OffloadEntry.ID?
    @State private var probing = false

    private var settings: AntigravitySettings { state.status?.antigravity ?? AntigravitySettings() }
    private var report: AntigravityReport? { state.antigravity }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AntigravityAccount()
            Divider()
            settingsForm
            Divider()
            history
        }
        .task {
            await state.loadAntigravity()
            if report?.agent == nil { await probe() }
        }
    }

    private func change(_ edit: (inout AntigravitySettings) -> Void) {
        var s = settings
        edit(&s)
        Task { await state.setAntigravity(s) }
    }

    private func binding(_ key: WritableKeyPath<AntigravitySettings, Bool>) -> Binding<Bool> {
        Binding(get: { settings[keyPath: key] }, set: { v in change { $0[keyPath: key] = v } })
    }

    private func probe() async {
        probing = true
        await state.probeAntigravity()
        probing = false
    }

    @ViewBuilder private var settingsForm: some View {
        HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 6) {
                Toggle("Hand compaction to Antigravity", isOn: binding(\.compact))
                    .help("Claude Code's /compact and auto-compaction are summarized by Antigravity instead of Claude")
                Toggle("Hand advisor consultations to Antigravity", isOn: binding(\.advisor))
                    .help("The advisor tool is answered by Antigravity; on the subscription the proxy emulates the tool for this")
                Toggle("Hand Explore and Plan subagents to Antigravity", isOn: binding(\.explore))
                    .help("Claude Code's read-only subagents are done by Antigravity: it searches and reads the project's files itself (always, whatever the setting below; never changing them) and its report is the subagent's answer")
                Toggle("Approve automatically", isOn: binding(\.autoApprove))
                    .help("Without it, every request waits up to 2 minutes for your approval in the menu")
                Toggle("Let Antigravity read the project's files", isOn: binding(\.projectFiles))
                    .help("The agent works in the chat's project directory and may read its files (decision records, docs, code) to check facts. Writing and commands are refused and sandboxed. More of the project reaches Google, and requests take longer.")
                Text(settings.projectFiles
                    ? "Refused, expired and failed requests go the usual way. Antigravity sees the "
                        + "conversation and may read the project's files, never change them or run commands."
                    : "Refused, expired and failed requests go the usual way. Antigravity runs without "
                        + "file or terminal access and sees only the conversation text.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .disabled(!state.running || state.busy)
            Spacer()
            VStack(alignment: .leading, spacing: 6) {
                taskPickers(
                    "Compaction", model: \.compactModel, level: \.compactThoughtLevel,
                    defaults: AntigravitySettings.defaultCompact
                )
                taskPickers(
                    "Advisor", model: \.advisorModel, level: \.advisorThoughtLevel,
                    defaults: AntigravitySettings.defaultAdvisor
                )
                taskPickers(
                    "Explore", model: \.exploreModel, level: \.exploreThoughtLevel,
                    defaults: AntigravitySettings.defaultExplore
                )
                HStack(spacing: 6) {
                    Spacer()
                    if probing { ProgressView().controlSize(.small) }
                    Button("Check") { Task { await probe() } }
                        .disabled(probing || !state.running)
                        .help("Start agy once to check it and list its models")
                }
            }
            .frame(width: 340)
        }
    }

    private func optional(_ key: WritableKeyPath<AntigravitySettings, String?>) -> Binding<String> {
        Binding(
            get: { settings[keyPath: key] ?? "" },
            set: { v in change { $0[keyPath: key] = v.isEmpty ? nil : v } }
        )
    }

    /// "Newest Claude Opus 5.5" for `claude-opus-latest`, from the agent's lists.
    private func modelName(_ value: String) -> String {
        let agent = report?.agent
        let target = agent?.aliases.first(where: { $0.value == value })?.name
        let name = { (v: String) in agent?.models.first(where: { $0.value == v })?.name ?? v }
        if let target { return "Newest \(name(target))" }
        return value.hasSuffix("-latest") ? "Newest \(value)" : name(value)
    }

    /// The model and thinking pickers of one task.
    @ViewBuilder private func taskPickers(
        _ title: String,
        model: WritableKeyPath<AntigravitySettings, String?>,
        level: WritableKeyPath<AntigravitySettings, String?>,
        defaults: (model: String, level: String)
    ) -> some View {
        let agent = report?.agent
        let current = settings[keyPath: model]
        let aliases = choices(agent?.aliases, current: current.flatMap { $0.hasSuffix("-latest") ? $0 : nil })
        let models = choices(agent?.models, current: current.flatMap { $0.hasSuffix("-latest") ? nil : $0 })
        Text(title).font(.subheadline.weight(.semibold)).padding(.top, 4)
        Picker("Model", selection: optional(model)) {
            Text("Default: \(modelName(defaults.model))").tag("")
            if !aliases.isEmpty {
                Section("Always the newest") {
                    ForEach(aliases, id: \.value) { Text(modelName($0.value)).tag($0.value) }
                }
            }
            if !models.isEmpty {
                Section("This version") {
                    ForEach(models, id: \.value) { Text($0.name).tag($0.value) }
                }
            }
        }
        .help("A \"Newest\" model follows new versions, e.g. claude-opus-latest picks the latest Claude Opus")
        Picker("Thinking", selection: optional(level)) {
            Text("Default: \(defaults.level)").tag("")
            ForEach(choices(agent?.thoughtLevels, current: settings[keyPath: level]), id: \.value) {
                Text($0.name).tag($0.value)
            }
        }
    }

    /// The agent's choices, keeping the current value when the agent no longer lists it.
    private func choices(_ list: [AgentChoice]?, current: String?) -> [AgentChoice] {
        var out = list ?? []
        if let current, !out.contains(where: { $0.value == current }) {
            out.append(AgentChoice(value: current, name: current))
        }
        return out
    }

    @ViewBuilder private var history: some View {
        let entries = report?.entries ?? []
        HStack {
            Text("Requests sent to Antigravity").font(.headline)
            Spacer()
            Button {
                Task { await state.loadAntigravity() }
            } label: { Image(systemName: "arrow.clockwise") }
                .help("Refresh")
            Button("Clear") { Task { await state.clearOffloads() } }
                .disabled(entries.allSatisfy { $0.pending || $0.state == "running" })
        }
        if entries.isEmpty {
            ContentUnavailableView(
                "Nothing sent yet",
                systemImage: "tray",
                description: Text(settings.on
                    ? "Compaction, advisor and subagent requests will appear here."
                    : "Turn on compaction, the advisor or subagents above.")
            )
            .frame(maxHeight: .infinity)
        } else {
            HSplitView {
                List(entries, selection: $selection) { entry in
                    OffloadRow(entry: entry).tag(entry.id)
                }
                .frame(minWidth: 300)
                Group {
                    if let entry = entries.first(where: { $0.id == selection }) {
                        OffloadDetail(entry: entry)
                    } else {
                        Text("Select a request").foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
                .frame(minWidth: 320)
            }
        }
    }
}

struct OffloadRow: View {
    @Environment(AppState.self) private var state
    let entry: OffloadEntry

    var body: some View {
        let (label, color) = Fmt.offloadState(entry.state)
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Circle().fill(color).frame(width: 7, height: 7)
                Text(Fmt.kind(entry.kind)).fontWeight(.medium)
                if let project = Fmt.project(entry.project) {
                    Text(project).foregroundStyle(.secondary)
                }
                Spacer()
                Text(entry.date, style: .time).font(.caption).foregroundStyle(.secondary)
            }
            HStack {
                Text(label).font(.caption).foregroundStyle(color)
                if entry.approval == "auto" {
                    Text("auto").font(.caption2).foregroundStyle(.secondary)
                }
                Spacer()
                if let t = entry.tokens, entry.state == "done" {
                    Text("\(Fmt.tokens(t.input)) in · \(Fmt.tokens(t.output)) out · \(Fmt.duration(entry.durationMs))")
                        .font(.caption).foregroundStyle(.secondary)
                } else {
                    Text(Fmt.bytes(entry.promptBytes)).font(.caption).foregroundStyle(.secondary)
                }
            }
            if entry.pending {
                DecisionButtons(id: entry.id)
            }
        }
        .padding(.vertical, 2)
    }
}

/// Approve or refuse a waiting request.
struct DecisionButtons: View {
    @Environment(AppState.self) private var state
    let id: Int64

    var body: some View {
        HStack {
            Button("Send to Antigravity") { Task { await state.decide(id, approve: true) } }
                .buttonStyle(.borderedProminent)
            Button("Usual way") { Task { await state.decide(id, approve: false) } }
        }
        .controlSize(.small)
    }
}

struct OffloadDetail: View {
    let entry: OffloadEntry

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 8) {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 3) {
                    row("Kind", Fmt.kind(entry.kind))
                    row("State", Fmt.offloadState(entry.state).0)
                    if let a = entry.approval { row("Approved", a == "auto" ? "automatically" : "by you") }
                    if let m = entry.model { row("Claude asked for", m) }
                    if let m = entry.agentModel { row("Answered by", m) }
                    if let p = entry.project { row("Project", p) }
                    if entry.files != nil {
                        row("Project files", entry.toolCalls == 0 ? "allowed, none read" : "\(entry.toolCalls) tool call(s)")
                    }
                    if let s = entry.session { row("Session", s) }
                    if entry.waitedMs > 0 { row("Waited", Fmt.duration(entry.waitedMs)) }
                    if entry.durationMs > 0 { row("Worked", Fmt.duration(entry.durationMs)) }
                    if let t = entry.tokens, t.input + t.output > 0 {
                        row("Tokens", "\(Fmt.tokens(t.input)) in, \(Fmt.tokens(t.output)) out, \(Fmt.tokens(t.cacheRead)) cached")
                    }
                    if let e = entry.error { row("Error", e) }
                }
                if entry.pending { DecisionButtons(id: entry.id) }
                if !entry.steps.isEmpty {
                    HStack {
                        Text("Steps").font(.headline)
                        if entry.state == "running" { ProgressView().controlSize(.mini) }
                    }
                    StepList(steps: entry.steps, project: entry.files)
                }
                if let answer = entry.answer {
                    Text("Answer (\(Fmt.bytes(entry.answerBytes)))").font(.headline)
                    Text(answer).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                }
                Text("Prompt (\(Fmt.bytes(entry.promptBytes)), beginning and end)").font(.headline)
                Text(entry.promptPreview)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(8)
        }
    }

    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(.secondary)
            Text(value).textSelection(.enabled)
        }
        .font(.caption)
    }
}

/// The agent's turn step by step: thoughts folded, tool calls one line each, text in full.
struct StepList: View {
    let steps: [AgentStep]
    /// The project directory, cut from the front of paths.
    let project: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(steps.enumerated()), id: \.offset) { _, step in
                switch step.type {
                case "thought":
                    DisclosureGroup {
                        Text(step.text ?? "").font(.caption).foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } label: {
                        Label(firstLine(step.text), systemImage: "brain")
                            .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                case "tool":
                    tool(step)
                case "message":
                    Label {
                        Text(step.text ?? "").font(.caption).textSelection(.enabled)
                    } icon: {
                        Image(systemName: "text.bubble")
                    }
                default:
                    Text("Later steps were not kept").font(.caption).foregroundStyle(.secondary)
                }
            }
        }
    }

    private func firstLine(_ text: String?) -> String {
        let t = (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return String(t.prefix(while: { $0 != "\n" }))
    }

    private func relative(_ path: String) -> String {
        guard let project, path.hasPrefix(project + "/") else { return path }
        return String(path.dropFirst(project.count + 1))
    }

    private func tool(_ step: AgentStep) -> some View {
        let icon = switch step.kind {
        case "read": "doc.text"
        case "search": "magnifyingglass"
        case "execute": "terminal"
        case "edit", "delete", "move": "pencil"
        case "fetch": "globe"
        default: "wrench"
        }
        let failed = step.denied || step.status == "failed"
        let detail = step.denied ? "refused" : (step.status ?? "")
        return VStack(alignment: .leading, spacing: 1) {
            HStack(spacing: 6) {
                Image(systemName: icon).foregroundStyle(failed ? Color.orange : Color.accentColor)
                Text(step.title ?? step.kind ?? "tool").font(.system(.caption, design: .monospaced))
                    .lineLimit(2).textSelection(.enabled)
                Spacer()
                Text(detail).font(.caption2).foregroundStyle(failed ? .orange : .secondary)
            }
            ForEach(step.paths, id: \.self) { p in
                Text(relative(p)).font(.caption2).foregroundStyle(.secondary).padding(.leading, 22)
            }
        }
    }
}

// MARK: - Account

/// How Antigravity signs in: the Google account (browser sign-in, shared with Gemini.app and
/// `agy`) or a Gemini API key kept in the Keychain by the daemon.
struct AntigravityAccount: View {
    @Environment(AppState.self) private var state
    @State private var useKey: Bool?
    @State private var key = ""
    @State private var confirmSignOut = false

    private var settings: AntigravitySettings { state.status?.antigravity ?? AntigravitySettings() }
    private var agent: AgentState? { state.antigravity?.agent }
    private var hasKey: Bool { state.status?.geminiKey ?? false }
    private var keyMode: Bool { useKey ?? settings.apiKey }

    var body: some View {
        HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 8) {
                Picker("Sign in with", selection: Binding(
                    get: { keyMode },
                    set: { choose(key: $0) }
                )) {
                    Text("Google account").tag(false)
                    Text("Gemini API key").tag(true)
                }
                .pickerStyle(.segmented)
                .frame(maxWidth: 360)
                if keyMode { keyForm } else { googleForm }
            }
            Spacer()
            agentSummary.frame(width: 320, alignment: .leading)
        }
        .disabled(!state.running)
        .task(id: agent?.signingIn) {
            // Follows a browser sign-in until it ends.
            while agent?.signingIn == true {
                try? await Task.sleep(for: .seconds(1.5))
                await state.loadAntigravity()
            }
        }
        .confirmationDialog("Sign Antigravity out?", isPresented: $confirmSignOut) {
            Button("Sign out", role: .destructive) { Task { await state.signOutAntigravity() } }
        } message: {
            Text("Gemini.app and the agy command share this sign-in and are signed out too.")
        }
    }

    private func choose(key: Bool) {
        useKey = key
        if key && !hasKey { return } // switched once a key is saved
        var s = settings
        s.apiKey = key
        Task {
            await state.setAntigravity(s)
            await state.probeAntigravity()
        }
    }

    @ViewBuilder private var googleForm: some View {
        if agent?.signingIn == true {
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text("Finish signing in in your browser…").font(.callout)
            }
        } else if agent?.signedIn == true && !settings.apiKey {
            HStack {
                Text("Signed in\(agent?.plan.map { " · \($0)" } ?? "")").font(.callout)
                Button("Sign out…") { confirmSignOut = true }
            }
        } else {
            HStack {
                Button("Sign in with Google…") { Task { await state.signInAntigravity() } }
                    .buttonStyle(.borderedProminent)
                    .disabled(agentMissing)
                Text("Opens your browser; Gemini.app shares this sign-in.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder private var keyForm: some View {
        HStack {
            SecureField(hasKey ? "Replace the stored key" : "Gemini API key", text: $key)
                .frame(maxWidth: 260)
            Button("Save") {
                let typed = key.trimmingCharacters(in: .whitespacesAndNewlines)
                Task {
                    if await state.saveGeminiKey(typed) {
                        key = ""
                        var s = settings
                        s.apiKey = true
                        await state.setAntigravity(s)
                        await state.probeAntigravity()
                    }
                }
            }
            .disabled(key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            if hasKey && !settings.apiKey {
                Button("Delete") { Task { await state.deleteGeminiKey() } }
            }
        }
        HStack(spacing: 4) {
            Text(hasKey ? "A key is stored in the Keychain." : "No key stored.")
            Link("Get a key in Google AI Studio", destination: URL(string: "https://aistudio.google.com/apikey")!)
        }
        .font(.caption)
        .foregroundStyle(.secondary)
    }

    private var agentMissing: Bool { agent?.error?.hasPrefix("agy not found") == true }

    @ViewBuilder private var agentSummary: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let agent {
                if agentMissing {
                    Text("Antigravity is not installed.").font(.callout)
                    Link("Get Gemini.app (it includes Antigravity)", destination: URL(string: "https://antigravity.google")!)
                        .font(.caption)
                } else if let error = agent.error {
                    Text(error).font(.caption).foregroundStyle(.red).lineLimit(4)
                        .fixedSize(horizontal: false, vertical: true)
                } else if agent.signedIn == false {
                    Text("Not signed in").font(.callout).foregroundStyle(.orange)
                } else {
                    Text("agy \(agent.version ?? "?") · \(agent.plan ?? "signed in")")
                        .font(.caption).foregroundStyle(.secondary)
                        .help(agent.path ?? "")
                }
            } else {
                Text("Not checked yet").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

// MARK: - Menu

/// Requests waiting for approval, in the menu.
struct PendingOffloads: View {
    @Environment(AppState.self) private var state

    var body: some View {
        let pending = state.antigravity?.entries.filter(\.pending) ?? []
        if !pending.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Text("Waiting for you: send to Antigravity?")
                    .font(.caption).foregroundStyle(.orange)
                ForEach(pending) { entry in
                    VStack(alignment: .leading, spacing: 3) {
                        HStack {
                            Text(Fmt.kind(entry.kind)).fontWeight(.medium)
                            if let project = Fmt.project(entry.project) {
                                Text(project).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(Fmt.bytes(entry.promptBytes)).font(.caption).foregroundStyle(.secondary)
                        }
                        DecisionButtons(id: entry.id)
                    }
                }
            }
            Divider()
        }
    }
}
