// Handing Claude Code's compaction, advisor, Explore and Plan subagent and background
// (titles, labels, recaps) requests to Antigravity (`agy acp`): the settings, the history of what went there, and approving or refusing what waits.

import AppKit
import SwiftUI

/// What is handed to Antigravity (crates/route `Antigravity`).
struct AntigravitySettings: Codable, Hashable, Sendable {
    var compact = false
    var advisor = false
    /// Explore subagents; they always read the project's files.
    var explore = false
    /// Plan subagents, as Explore.
    var plan = false
    /// Claude Code's titles, labels and recaps; never asked about, an answer in the wrong
    /// format goes the usual way.
    var utility = false
    /// General-purpose subagents, with the Explore models: they change files and run
    /// commands only through Claude Code's own tools, which Claude Code runs itself.
    var general = false
    /// Give Explore and Plan subagents Claude Code's own tools too.
    var claudeTools = false
    var autoApprove = false
    /// Sign in with the stored Gemini API key instead of the Google account.
    var apiKey = false
    /// Let the agent read (only read) the project's files.
    var projectFiles = false
    /// More directories the agent may read whenever it reads files (absolute, canonical).
    var readDirs: [String] = []
    /// Also `/tmp` and Claude Code's folders; nil: on (crates/route `claude_dirs`).
    var claudeDirs: Bool?
    /// Run shell commands that only read, sandboxed; nil: on (crates/route `read_commands`).
    var readCommands: Bool?
    /// Per task; nil: the default (`defaultCompact` / `defaultAdvisor`). A model may be a
    /// `…-latest` alias such as `claude-opus-latest`.
    var compactModel: String?
    var compactThoughtLevel: String?
    var advisorModel: String?
    var advisorThoughtLevel: String?
    var exploreModel: String?
    var exploreThoughtLevel: String?
    var planModel: String?
    var planThoughtLevel: String?
    var utilityModel: String?
    var utilityThoughtLevel: String?
    /// The model each task falls back to when the preferred one's limits run low; nil: the
    /// default, `noFallback`: none.
    var compactFallbackModel: String?
    var compactFallbackThoughtLevel: String?
    var advisorFallbackModel: String?
    var advisorFallbackThoughtLevel: String?
    var exploreFallbackModel: String?
    var exploreFallbackThoughtLevel: String?
    var planFallbackModel: String?
    var planFallbackThoughtLevel: String?
    var utilityFallbackModel: String?
    var utilityFallbackThoughtLevel: String?
    /// A model is passed over below this percentage of its Antigravity limits left (5-hour or
    /// weekly); nil: `defaultMinLeft`.
    var minLeft: Int?

    /// crates/route `DEFAULT_COMPACT` / `DEFAULT_ADVISOR` / `DEFAULT_EXPLORE` and their
    /// `…_FALLBACK`s, `NO_FALLBACK`, `DEFAULT_MIN_LEFT`.
    static let defaultCompact = (model: "claude-opus-latest", level: "low")
    static let defaultAdvisor = (model: "claude-opus-latest", level: "high")
    static let defaultExplore = (model: "claude-opus-latest", level: "high")
    static let defaultPlan = (model: "claude-opus-latest", level: "high")
    static let defaultUtility = (model: "claude-opus-latest", level: "low")
    static let defaultCompactFallback = (model: "gemini-neon-latest", level: "low")
    static let defaultAdvisorFallback = (model: "gemini-neon-latest", level: "high")
    static let defaultExploreFallback = (model: "gemini-neon-latest", level: "high")
    static let defaultPlanFallback = (model: "gemini-neon-latest", level: "high")
    static let defaultUtilityFallback = (model: "gemini-neon-latest", level: "low")
    static let noFallback = "none"
    static let defaultMinLeft = 15

    enum CodingKeys: String, CodingKey {
        case compact, advisor, explore, plan, utility, general
        case claudeTools = "claude_tools"
        case autoApprove = "auto_approve"
        case apiKey = "api_key"
        case projectFiles = "project_files"
        case readDirs = "read_dirs"
        case claudeDirs = "claude_dirs"
        case readCommands = "read_commands"
        case compactModel = "compact_model"
        case compactThoughtLevel = "compact_thought_level"
        case advisorModel = "advisor_model"
        case advisorThoughtLevel = "advisor_thought_level"
        case exploreModel = "explore_model"
        case exploreThoughtLevel = "explore_thought_level"
        case compactFallbackModel = "compact_fallback_model"
        case compactFallbackThoughtLevel = "compact_fallback_thought_level"
        case advisorFallbackModel = "advisor_fallback_model"
        case advisorFallbackThoughtLevel = "advisor_fallback_thought_level"
        case exploreFallbackModel = "explore_fallback_model"
        case exploreFallbackThoughtLevel = "explore_fallback_thought_level"
        case planModel = "plan_model"
        case planThoughtLevel = "plan_thought_level"
        case utilityModel = "utility_model"
        case utilityThoughtLevel = "utility_thought_level"
        case planFallbackModel = "plan_fallback_model"
        case planFallbackThoughtLevel = "plan_fallback_thought_level"
        case utilityFallbackModel = "utility_fallback_model"
        case utilityFallbackThoughtLevel = "utility_fallback_thought_level"
        case minLeft = "min_left"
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
        readDirs = try c.decodeIfPresent([String].self, forKey: .readDirs) ?? []
        claudeDirs = try c.decodeIfPresent(Bool.self, forKey: .claudeDirs)
        readCommands = try c.decodeIfPresent(Bool.self, forKey: .readCommands)
        compactModel = try c.decodeIfPresent(String.self, forKey: .compactModel)
        compactThoughtLevel = try c.decodeIfPresent(String.self, forKey: .compactThoughtLevel)
        advisorModel = try c.decodeIfPresent(String.self, forKey: .advisorModel)
        advisorThoughtLevel = try c.decodeIfPresent(String.self, forKey: .advisorThoughtLevel)
        exploreModel = try c.decodeIfPresent(String.self, forKey: .exploreModel)
        exploreThoughtLevel = try c.decodeIfPresent(String.self, forKey: .exploreThoughtLevel)
        compactFallbackModel = try c.decodeIfPresent(String.self, forKey: .compactFallbackModel)
        compactFallbackThoughtLevel = try c.decodeIfPresent(String.self, forKey: .compactFallbackThoughtLevel)
        advisorFallbackModel = try c.decodeIfPresent(String.self, forKey: .advisorFallbackModel)
        advisorFallbackThoughtLevel = try c.decodeIfPresent(String.self, forKey: .advisorFallbackThoughtLevel)
        exploreFallbackModel = try c.decodeIfPresent(String.self, forKey: .exploreFallbackModel)
        exploreFallbackThoughtLevel = try c.decodeIfPresent(String.self, forKey: .exploreFallbackThoughtLevel)
        plan = try c.decodeIfPresent(Bool.self, forKey: .plan) ?? false
        utility = try c.decodeIfPresent(Bool.self, forKey: .utility) ?? false
        general = try c.decodeIfPresent(Bool.self, forKey: .general) ?? false
        claudeTools = try c.decodeIfPresent(Bool.self, forKey: .claudeTools) ?? false
        planModel = try c.decodeIfPresent(String.self, forKey: .planModel)
        planThoughtLevel = try c.decodeIfPresent(String.self, forKey: .planThoughtLevel)
        utilityModel = try c.decodeIfPresent(String.self, forKey: .utilityModel)
        utilityThoughtLevel = try c.decodeIfPresent(String.self, forKey: .utilityThoughtLevel)
        planFallbackModel = try c.decodeIfPresent(String.self, forKey: .planFallbackModel)
        planFallbackThoughtLevel = try c.decodeIfPresent(String.self, forKey: .planFallbackThoughtLevel)
        utilityFallbackModel = try c.decodeIfPresent(String.self, forKey: .utilityFallbackModel)
        utilityFallbackThoughtLevel = try c.decodeIfPresent(String.self, forKey: .utilityFallbackThoughtLevel)
        minLeft = try c.decodeIfPresent(Int.self, forKey: .minLeft)
    }

    var json: [String: Any] {
        var out: [String: Any] = [
            "compact": compact, "advisor": advisor, "explore": explore, "plan": plan,
            "utility": utility, "general": general, "claude_tools": claudeTools,
            "auto_approve": autoApprove,
            "api_key": apiKey,
            "project_files": projectFiles,
            "read_dirs": readDirs,
        ]
        if let claudeDirs { out["claude_dirs"] = claudeDirs }
        if let readCommands { out["read_commands"] = readCommands }
        if let compactModel { out["compact_model"] = compactModel }
        if let compactThoughtLevel { out["compact_thought_level"] = compactThoughtLevel }
        if let advisorModel { out["advisor_model"] = advisorModel }
        if let advisorThoughtLevel { out["advisor_thought_level"] = advisorThoughtLevel }
        if let exploreModel { out["explore_model"] = exploreModel }
        if let exploreThoughtLevel { out["explore_thought_level"] = exploreThoughtLevel }
        if let compactFallbackModel { out["compact_fallback_model"] = compactFallbackModel }
        if let compactFallbackThoughtLevel { out["compact_fallback_thought_level"] = compactFallbackThoughtLevel }
        if let advisorFallbackModel { out["advisor_fallback_model"] = advisorFallbackModel }
        if let advisorFallbackThoughtLevel { out["advisor_fallback_thought_level"] = advisorFallbackThoughtLevel }
        if let exploreFallbackModel { out["explore_fallback_model"] = exploreFallbackModel }
        if let exploreFallbackThoughtLevel { out["explore_fallback_thought_level"] = exploreFallbackThoughtLevel }
        if let planModel { out["plan_model"] = planModel }
        if let planThoughtLevel { out["plan_thought_level"] = planThoughtLevel }
        if let utilityModel { out["utility_model"] = utilityModel }
        if let utilityThoughtLevel { out["utility_thought_level"] = utilityThoughtLevel }
        if let planFallbackModel { out["plan_fallback_model"] = planFallbackModel }
        if let planFallbackThoughtLevel { out["plan_fallback_thought_level"] = planFallbackThoughtLevel }
        if let utilityFallbackModel { out["utility_fallback_model"] = utilityFallbackModel }
        if let utilityFallbackThoughtLevel { out["utility_fallback_thought_level"] = utilityFallbackThoughtLevel }
        if let minLeft { out["min_left"] = minLeft }
        return out
    }

    /// Whether anything is handed over.
    var on: Bool { compact || advisor || explore || plan || utility || general }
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
    /// `compact`, `advisor`, `subagent` or `utility`.
    let kind: String
    /// `Explore` or `Plan` for subagents; `title`, `name`, `branch`, `label` or `recap` for
    /// background requests.
    let agent: String?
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
    /// The other directories it could read.
    let readDirs: [String]
    let toolCalls: Int
    let answerBytes: Int64
    let answer: String?
    let tokens: OffloadTokens?
    let waitedMs: Int64
    let durationMs: Int64
    let error: String?
    /// Why the preferred model was passed over for the fallback.
    let fallback: String?
    /// How the agent went about it (latest entries only; live while it runs).
    let steps: [AgentStep]

    enum CodingKeys: String, CodingKey {
        case id, kind, session, project, model, state, approval, answer, tokens, error, files, steps
        case fallback, agent
        case toolCalls = "tool_calls"
        case readDirs = "read_dirs"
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
        agent = try c.decodeIfPresent(String.self, forKey: .agent)
        session = try c.decodeIfPresent(String.self, forKey: .session)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        promptBytes = try c.decodeIfPresent(Int64.self, forKey: .promptBytes) ?? 0
        promptPreview = try c.decodeIfPresent(String.self, forKey: .promptPreview) ?? ""
        state = try c.decode(String.self, forKey: .state)
        approval = try c.decodeIfPresent(String.self, forKey: .approval)
        agentModel = try c.decodeIfPresent(String.self, forKey: .agentModel)
        files = try c.decodeIfPresent(String.self, forKey: .files)
        readDirs = try c.decodeIfPresent([String].self, forKey: .readDirs) ?? []
        toolCalls = try c.decodeIfPresent(Int.self, forKey: .toolCalls) ?? 0
        answerBytes = try c.decodeIfPresent(Int64.self, forKey: .answerBytes) ?? 0
        answer = try c.decodeIfPresent(String.self, forKey: .answer)
        tokens = try c.decodeIfPresent(OffloadTokens.self, forKey: .tokens)
        waitedMs = try c.decodeIfPresent(Int64.self, forKey: .waitedMs) ?? 0
        durationMs = try c.decodeIfPresent(Int64.self, forKey: .durationMs) ?? 0
        error = try c.decodeIfPresent(String.self, forKey: .error)
        fallback = try c.decodeIfPresent(String.self, forKey: .fallback)
        steps = try c.decodeIfPresent([AgentStep].self, forKey: .steps) ?? []
    }

    var pending: Bool { state == "pending" }

    /// What it was: the kind, or the subagent or background request it stood for.
    var label: String {
        switch (kind, agent) {
        case ("subagent", let a?): a
        case ("utility", "title"?): "Session title"
        case ("utility", "name"?): "Session name"
        case ("utility", "branch"?): "Title and branch"
        case ("utility", "label"?): "Tool label"
        case ("utility", "recap"?): "Recap"
        default: Fmt.kind(kind)
        }
    }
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
    @State private var section = Pane.requests

    enum Pane: String, CaseIterable, Identifiable {
        case requests = "Requests"
        case settings = "Settings"
        var id: Self { self }
    }

    private var settings: AntigravitySettings { state.status?.antigravity ?? AntigravitySettings() }
    private var report: AntigravityReport? { state.antigravity }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            AntigravityAccount()
            Divider()
            Picker("", selection: $section) {
                ForEach(Pane.allCases) { s in
                    if s == .requests, let n = pendingCount, n > 0 {
                        Text("Requests (\(n) waiting)").tag(s)
                    } else {
                        Text(s.rawValue).tag(s)
                    }
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: 320)
            .frame(maxWidth: .infinity)
            switch section {
            case .requests: history
            case .settings:
                ScrollView {
                    settingsForm
                        .padding(.trailing, 12)
                        .padding(.bottom, 8)
                }
            }
        }
        .task {
            await state.loadAntigravity()
            if report?.agent == nil { await probe() }
        }
    }

    private var pendingCount: Int? {
        report?.entries.filter(\.pending).count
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
        VStack(alignment: .leading, spacing: 14) {
            GroupBox {
                VStack(alignment: .leading, spacing: 6) {
                    Toggle("Approve automatically", isOn: binding(\.autoApprove))
                        .help("Without it, every request waits up to 2 minutes for your approval in the menu")
                    Toggle("Let Antigravity read the project's files", isOn: binding(\.projectFiles))
                        .help("The agent works in the chat's project directory and may read its files (decision records, docs, code) to check facts. Writing is refused; commands run only when they just read, sandboxed. More of the project reaches Google, and requests take longer.")
                    Toggle("Let it run commands that only read", isOn: Binding(
                        get: { settings.readCommands ?? true },
                        set: { v in change { $0.readCommands = v ? nil : false } }
                    ))
                    .help("Whenever Antigravity reads files it may run shell commands that only read: git log, diff, show, blame, status and grep, ls, find, grep, cat, head, tail, wc. They run sandboxed in the working directory. Commands that write, build, install, use the network or ask to leave the sandbox are always refused.")
                    ReadDirsEditor(settings: settings, change: change)
                    HStack {
                        Picker("Switch models below", selection: minLeftBinding) {
                            ForEach([0, 5, 10, 15, 20, 25, 30, 50], id: \.self) { p in
                                Text(p == 0 ? "never (until refused)" : "\(p)% left"
                                    + (p == AntigravitySettings.defaultMinLeft ? " (default)" : ""))
                                    .tag(p)
                            }
                        }
                        .frame(maxWidth: 300)
                        .help("Each task uses its model until less than this share of that model's Antigravity limits is left in the 5-hour or the weekly window, then its fallback; when both run low, the request goes the usual way")
                        Spacer()
                        if probing { ProgressView().controlSize(.small) }
                        Button("Check Models") { Task { await probe() } }
                            .disabled(probing || !state.running)
                            .help("Start agy once to check it and list its models")
                    }
                    Text(settings.projectFiles
                        ? "Refused, expired and failed requests go the usual way. Antigravity sees the "
                            + "conversation and may read the project's files, never change them."
                        : "Refused, expired and failed requests go the usual way. Antigravity runs without "
                            + "file or terminal access and sees only the conversation text.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(4)
            } label: {
                Text("General").font(.headline)
            }
            LazyVGrid(
                columns: [
                    GridItem(.flexible(), spacing: 14, alignment: .top),
                    GridItem(.flexible(), spacing: 14, alignment: .top),
                ],
                alignment: .leading,
                spacing: 14
            ) {
                taskBlock(
                    "Compaction", on: \.compact,
                    about: "Claude Code's /compact and auto-compaction are summarized by Antigravity instead of Claude.",
                    model: \.compactModel, level: \.compactThoughtLevel,
                    defaults: AntigravitySettings.defaultCompact,
                    fallbackModel: \.compactFallbackModel, fallbackLevel: \.compactFallbackThoughtLevel,
                    fallbackDefaults: AntigravitySettings.defaultCompactFallback
                )
                taskBlock(
                    "Advisor", on: \.advisor,
                    about: "The advisor tool is answered by Antigravity; on the subscription the proxy emulates the tool for this.",
                    model: \.advisorModel, level: \.advisorThoughtLevel,
                    defaults: AntigravitySettings.defaultAdvisor,
                    fallbackModel: \.advisorFallbackModel, fallbackLevel: \.advisorFallbackThoughtLevel,
                    fallbackDefaults: AntigravitySettings.defaultAdvisorFallback
                )
                taskBlock(
                    "Explore subagents", on: \.explore,
                    about: "Read-only searches: Antigravity searches and reads the project's files itself (always, never changing them); its report is the subagent's answer.",
                    model: \.exploreModel, level: \.exploreThoughtLevel,
                    defaults: AntigravitySettings.defaultExplore,
                    fallbackModel: \.exploreFallbackModel, fallbackLevel: \.exploreFallbackThoughtLevel,
                    fallbackDefaults: AntigravitySettings.defaultExploreFallback
                )
                taskBlock(
                    "Plan subagents", on: \.plan,
                    about: "Read-only, they design an implementation plan; done by Antigravity as Explore.",
                    model: \.planModel, level: \.planThoughtLevel,
                    defaults: AntigravitySettings.defaultPlan,
                    fallbackModel: \.planFallbackModel, fallbackLevel: \.planFallbackThoughtLevel,
                    fallbackDefaults: AntigravitySettings.defaultPlanFallback
                )
                taskBlock(
                    "Titles, labels and recaps", on: \.utility,
                    about: "Session titles and names, tool-call labels and the recap shown when you come back. Never asked about; an answer in another format goes the usual way.",
                    model: \.utilityModel, level: \.utilityThoughtLevel,
                    defaults: AntigravitySettings.defaultUtility,
                    fallbackModel: \.utilityFallbackModel, fallbackLevel: \.utilityFallbackThoughtLevel,
                    fallbackDefaults: AntigravitySettings.defaultUtilityFallback
                )
                GroupBox {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Subagents that change files and run commands. Antigravity reads and searches with its own tools; it edits, writes and runs commands only through Claude Code's own tools, which Claude Code runs with your permission rules, hooks and checkpoints. With the Explore models.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                        Toggle("Give Explore and Plan Claude Code's tools too", isOn: binding(\.claudeTools))
                            .help("Handed-over Explore and Plan subagents may also call the tools Claude Code offers them (Bash, LSP, MCP servers, …), run by Claude Code as usual")
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(4)
                } label: {
                    Toggle(isOn: binding(\.general)) { Text("General-purpose subagents").font(.headline) }
                        .help("Hand general-purpose subagents to Antigravity")
                }
            }
        }
        .disabled(!state.running || state.busy)
    }

    /// One task: its switch, what it does, its model and the fallback.
    @ViewBuilder private func taskBlock(
        _ title: String,
        on: WritableKeyPath<AntigravitySettings, Bool>,
        about: String,
        model: WritableKeyPath<AntigravitySettings, String?>,
        level: WritableKeyPath<AntigravitySettings, String?>,
        defaults: (model: String, level: String),
        fallbackModel: WritableKeyPath<AntigravitySettings, String?>,
        fallbackLevel: WritableKeyPath<AntigravitySettings, String?>,
        fallbackDefaults: (model: String, level: String)
    ) -> some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 6) {
                Text(about)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                taskPickers("", model: model, level: level, defaults: defaults)
                taskPickers("", model: fallbackModel, level: fallbackLevel, defaults: fallbackDefaults, fallback: true)
            }
            .opacity(settings[keyPath: on] ? 1 : 0.55)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(4)
        } label: {
            Toggle(isOn: binding(on)) { Text(title).font(.headline) }
                .help("Hand \(title.lowercased()) to Antigravity")
        }
    }

    private var minLeftBinding: Binding<Int> {
        Binding(
            get: { settings.minLeft ?? AntigravitySettings.defaultMinLeft },
            set: { v in change { $0.minLeft = v == AntigravitySettings.defaultMinLeft ? nil : v } }
        )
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
        defaults: (model: String, level: String),
        fallback: Bool = false
    ) -> some View {
        let agent = report?.agent
        let current = settings[keyPath: model].flatMap { $0 == AntigravitySettings.noFallback ? nil : $0 }
        let aliases = choices(agent?.aliases, current: current.flatMap { $0.hasSuffix("-latest") ? $0 : nil })
        let models = choices(agent?.models, current: current.flatMap { $0.hasSuffix("-latest") ? nil : $0 })
        if fallback {
            Text("When its limits run low").font(.caption).foregroundStyle(.secondary)
        } else if !title.isEmpty {
            Text(title).font(.subheadline.weight(.semibold)).padding(.top, 4)
        }
        Picker(fallback ? "Fallback" : "Model", selection: optional(model)) {
            Text("Default: \(modelName(defaults.model))").tag("")
            if fallback {
                Text("None: go the usual way").tag(AntigravitySettings.noFallback)
            }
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
        .help(fallback
            ? "Used while less than the set share of the model above's limits is left; Gemini and Claude/GPT models have separate limits"
            : "A \"Newest\" model follows new versions, e.g. claude-opus-latest picks the latest Claude Opus")
        if !(fallback && settings[keyPath: model] == AntigravitySettings.noFallback) {
            Picker("Thinking", selection: optional(level)) {
                Text("Default: \(defaults.level)").tag("")
                ForEach(choices(agent?.thoughtLevels, current: settings[keyPath: level]), id: \.value) {
                    Text($0.name).tag($0.value)
                }
            }
            .help("Claude models think up to high; xhigh is for Gemini models only")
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
                    : "Turn on compaction, the advisor or subagents under Settings.")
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
                Text(entry.label).fontWeight(.medium)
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
                    row("Kind", entry.label)
                    row("State", Fmt.offloadState(entry.state).0)
                    if let a = entry.approval { row("Approved", a == "auto" ? "automatically" : "by you") }
                    if let m = entry.model { row("Claude asked for", m) }
                    if let m = entry.agentModel { row("Answered by", m) }
                    if let f = entry.fallback { row("Fell back", f) }
                    if let p = entry.project { row("Project", p) }
                    if entry.files != nil {
                        row("Project files", entry.toolCalls == 0 ? "allowed, none read" : "\(entry.toolCalls) tool call(s)")
                    }
                    if !entry.readDirs.isEmpty { row("Also readable", entry.readDirs.joined(separator: "\n")) }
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
                            Text(entry.label).fontWeight(.medium)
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

/// The folders Antigravity may read besides the task's own: `/tmp` and Claude Code's folders
/// (a switch), and the user's own picks.
struct ReadDirsEditor: View {
    let settings: AntigravitySettings
    let change: ((inout AntigravitySettings) -> Void) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Also let it read /tmp and Claude Code's folders", isOn: Binding(
                get: { settings.claudeDirs ?? true },
                set: { v in change { $0.claudeDirs = v ? nil : false } }
            ))
            .help("Whenever Antigravity reads files (Explore, Plan, and with project files compaction and the advisor), it may also read /tmp (Claude Code's scratchpad and big tool outputs) and ~/.claude's projects (transcripts, tool results, memory), plans, skills, plugins, agents, commands, to-dos and uploads. Never Claude Code's settings, shell snapshots or session environments.")
            Text("More folders it may read:")
                .font(.caption)
                .foregroundStyle(.secondary)
            ForEach(settings.readDirs, id: \.self) { dir in
                HStack(spacing: 4) {
                    Image(systemName: "folder").foregroundStyle(.secondary)
                    Text(dir)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(dir)
                    Spacer(minLength: 4)
                    Button {
                        change { $0.readDirs.removeAll { $0 == dir } }
                    } label: {
                        Image(systemName: "minus.circle")
                    }
                    .buttonStyle(.borderless)
                    .help("Stop letting Antigravity read this folder")
                }
                .font(.caption)
            }
            Button("Add Folders…") { pick() }
                .controlSize(.small)
                .help("Antigravity may read (never change) these folders too, whenever it reads files. Never the home folder itself or a folder holding it.")
        }
        .frame(maxWidth: 360, alignment: .leading)
    }

    private func pick() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Allow Reading"
        panel.message = "Folders Antigravity may read (never change)"
        guard panel.runModal() == .OK else { return }
        let home = URL(fileURLWithPath: NSHomeDirectory()).resolvingSymlinksInPath().path
        let picked = panel.urls
            .map { $0.resolvingSymlinksInPath().path }
            .filter { $0 != "/" && !(home == $0 || home.hasPrefix($0.hasSuffix("/") ? $0 : $0 + "/")) }
        guard !picked.isEmpty else { NSSound.beep(); return }
        change { s in
            for dir in picked where !s.readDirs.contains(dir) { s.readDirs.append(dir) }
        }
    }
}
