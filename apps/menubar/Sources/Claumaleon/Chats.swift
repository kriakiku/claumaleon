// Claude Code's chats, read by the daemon from Claude Code's own transcripts: every chat by
// how recently it changed, its subagents (and workflow runs), and what each one said and did,
// followed live while it works.

import SwiftUI

/// One chat in the list (crates/transcript `ChatSummary`).
struct ChatSummary: Decodable, Hashable, Identifiable, Sendable {
    let session: String
    let dir: String
    let project: String?
    let title: String?
    let lastPrompt: String?
    let updatedMs: Int64
    let bytes: Int64
    let agents: Int
    let active: Bool

    var id: String { session }

    enum CodingKeys: String, CodingKey {
        case session, dir, project, title, bytes, agents, active
        case lastPrompt = "last_prompt"
        case updatedMs = "updated_ms"
    }

    var name: String { title ?? lastPrompt ?? "Untitled chat" }
    var projectName: String { Fmt.project(project) ?? dir }
}

/// One subagent of a chat (crates/transcript `AgentSummary`).
struct ChatAgent: Decodable, Hashable, Identifiable, Sendable {
    let id: String
    let agentType: String?
    let description: String?
    let model: String?
    let workflow: String?
    let toolUseId: String?
    let finished: Bool?
    let updatedMs: Int64
    let bytes: Int64
    let active: Bool

    enum CodingKeys: String, CodingKey {
        case id, description, model, workflow, finished, bytes, active
        case agentType = "agent_type"
        case toolUseId = "tool_use_id"
        case updatedMs = "updated_ms"
    }
}

/// One workflow run of a chat.
struct ChatWorkflow: Decodable, Hashable, Identifiable, Sendable {
    let id: String
    let name: String?
    let summary: String?
    let status: String?
    let agentCount: Int?
    let durationMs: Int64?

    enum CodingKeys: String, CodingKey {
        case id, name, summary, status
        case agentCount = "agent_count"
        case durationMs = "duration_ms"
    }
}

/// One thing in a transcript (crates/transcript `Item`): `user`, `assistant`, `thinking`,
/// `tool` or `note`.
struct ChatItem: Decodable, Hashable, Sendable {
    let type: String
    let text: String?
    let atMs: Int64?
    let id: String?
    let name: String?
    let summary: String?
    let input: String?
    let result: String?
    let error: Bool
    let agent: String?

    enum CodingKeys: String, CodingKey {
        case type, text, id, name, summary, input, result, error, agent
        case atMs = "at_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        type = try c.decode(String.self, forKey: .type)
        text = try c.decodeIfPresent(String.self, forKey: .text)
        atMs = try c.decodeIfPresent(Int64.self, forKey: .atMs)
        id = try c.decodeIfPresent(String.self, forKey: .id)
        name = try c.decodeIfPresent(String.self, forKey: .name)
        summary = try c.decodeIfPresent(String.self, forKey: .summary)
        input = try c.decodeIfPresent(String.self, forKey: .input)
        result = try c.decodeIfPresent(String.self, forKey: .result)
        error = try c.decodeIfPresent(Bool.self, forKey: .error) ?? false
        agent = try c.decodeIfPresent(String.self, forKey: .agent)
    }
}

struct ChatTranscript: Decodable, Hashable, Sendable {
    let items: [ChatItem]
    let earlier: Int64
}

/// A chat with its subagents and one transcript (crates/transcript `ChatDetail`).
struct ChatDetail: Decodable, Hashable, Sendable {
    let chat: ChatSummary
    let agents: [ChatAgent]
    let workflows: [ChatWorkflow]
    let agent: String?
    let transcript: ChatTranscript
}

extension Fmt {
    /// "now", "5m ago", "3h ago", "2d ago".
    static func ago(_ ms: Int64) -> String {
        let mins = max(0, (Int64(Date().timeIntervalSince1970 * 1000) - ms) / 60_000)
        switch mins {
        case 0: return "now"
        case ..<60: return "\(mins)m ago"
        case ..<1440: return "\(mins / 60)h ago"
        default: return "\(mins / 1440)d ago"
        }
    }

    static func time(_ ms: Int64) -> String {
        Date(timeIntervalSince1970: Double(ms) / 1000).formatted(date: .omitted, time: .standard)
    }
}

/// Which transcript is shown: the chat's own or one subagent's.
private enum Pane: Hashable {
    case chat
    case agent(String)

    var agentId: String? {
        if case .agent(let id) = self { return id }
        return nil
    }
}

struct ChatsTab: View {
    @Environment(AppState.self) private var state
    @State private var chats: [ChatSummary] = []
    @State private var selection: String?
    @State private var pane: Pane = .chat
    @State private var detail: ChatDetail?
    @State private var failure: String?
    @State private var search = ""
    @State private var loaded = false

    var body: some View {
        HSplitView {
            chatList.frame(minWidth: 220, idealWidth: 260, maxWidth: 360)
            agentList.frame(minWidth: 200, idealWidth: 240, maxWidth: 340)
            Group {
                if let detail, detail.chat.session == selection {
                    TranscriptView(detail: detail) { agent in pane = .agent(agent) }
                } else if let failure {
                    ContentUnavailableView("Cannot read the chat", systemImage: "exclamationmark.triangle",
                                           description: Text(failure))
                } else if selection == nil {
                    ContentUnavailableView("Select a chat", systemImage: "bubble.left.and.bubble.right")
                } else {
                    ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .frame(minWidth: 320, maxWidth: .infinity, maxHeight: .infinity)
        }
        .task { await follow() }
        .onChange(of: selection) {
            pane = .chat
            detail = nil
            Task { await loadDetail() }
        }
        .onChange(of: pane) { Task { await loadDetail() } }
    }

    /// Refreshes the list and the open transcript every 3 seconds while the tab is shown.
    private func follow() async {
        while !Task.isCancelled {
            if let fresh = await state.chats() {
                chats = fresh
                if selection == nil { selection = fresh.first?.session }
            }
            loaded = true
            await loadDetail()
            try? await Task.sleep(for: .seconds(3))
        }
    }

    private func loadDetail() async {
        guard let session = selection else { return }
        let wanted = pane
        switch await state.chat(session: session, agent: wanted.agentId) {
        case .success(let d):
            // A newer selection may have come meanwhile.
            guard session == selection, wanted == pane else { return }
            if d != detail { detail = d }
            failure = nil
        case .failure(let e):
            guard session == selection else { return }
            failure = e.localizedDescription
        }
    }

    private var filtered: [ChatSummary] {
        let q = search.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return chats }
        return chats.filter {
            $0.name.localizedCaseInsensitiveContains(q) || $0.projectName.localizedCaseInsensitiveContains(q)
                || ($0.lastPrompt ?? "").localizedCaseInsensitiveContains(q)
        }
    }

    @ViewBuilder private var chatList: some View {
        VStack(spacing: 6) {
            TextField("Search chats", text: $search).textFieldStyle(.roundedBorder)
            if chats.isEmpty {
                ContentUnavailableView(
                    loaded ? "No chats" : "Reading chats…",
                    systemImage: "tray",
                    description: Text(loaded && !state.running ? "The proxy is not running." : "")
                )
                .frame(maxHeight: .infinity)
            } else {
                List(filtered, selection: $selection) { chat in
                    ChatRow(chat: chat).tag(chat.session)
                }
            }
        }
    }

    @ViewBuilder private var agentList: some View {
        let agents = detail?.chat.session == selection ? detail?.agents ?? [] : []
        let workflows = detail?.workflows ?? []
        List(selection: Binding(get: { pane }, set: { if let p = $0 { pane = p } })) {
            if let chat = chats.first(where: { $0.session == selection }) ?? detail?.chat {
                Label {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Chat").fontWeight(.medium)
                        Text(chat.projectName).font(.caption).foregroundStyle(.secondary)
                    }
                } icon: {
                    Image(systemName: "bubble.left.and.bubble.right")
                }
                .tag(Pane.chat)
            }
            let loose = agents.filter { $0.workflow == nil }
            if !loose.isEmpty {
                Section("Subagents") {
                    ForEach(loose) { AgentRow(agent: $0).tag(Pane.agent($0.id)) }
                }
            }
            ForEach(workflowIds(agents, workflows), id: \.self) { run in
                let w = workflows.first(where: { $0.id == run })
                Section {
                    ForEach(agents.filter { $0.workflow == run }) { AgentRow(agent: $0).tag(Pane.agent($0.id)) }
                } header: {
                    HStack {
                        Text(w?.name ?? run)
                        Spacer()
                        if let status = w?.status { Text(status).foregroundStyle(.secondary) }
                    }
                    .help(w?.summary ?? run)
                }
            }
        }
    }

    /// Workflow runs that have agents, newest first.
    private func workflowIds(_ agents: [ChatAgent], _ workflows: [ChatWorkflow]) -> [String] {
        var out: [String] = workflows.map(\.id).filter { id in agents.contains { $0.workflow == id } }
        for a in agents { if let w = a.workflow, !out.contains(w) { out.append(w) } }
        return out
    }
}

private struct ChatRow: View {
    let chat: ChatSummary

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                if chat.active { Circle().fill(.green).frame(width: 7, height: 7).help("Changed in the last 2 minutes") }
                Text(chat.name).fontWeight(.medium).lineLimit(1)
            }
            if chat.title != nil, let prompt = chat.lastPrompt {
                Text(prompt).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            HStack(spacing: 6) {
                Text(chat.projectName)
                Text("·")
                Text(Fmt.ago(chat.updatedMs))
                if chat.agents > 0 {
                    Spacer()
                    Label("\(chat.agents)", systemImage: "person.2").labelStyle(.titleAndIcon)
                }
            }
            .font(.caption2).foregroundStyle(.secondary)
        }
        .padding(.vertical, 2)
    }
}

private struct AgentRow: View {
    let agent: ChatAgent

    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            Group {
                if agent.active {
                    ProgressView().controlSize(.mini)
                } else {
                    Image(systemName: agent.finished == false ? "pause.circle" : "checkmark.circle")
                        .foregroundStyle(.secondary)
                }
            }
            .frame(width: 14)
            VStack(alignment: .leading, spacing: 2) {
                Text(agent.description ?? agent.id).lineLimit(2)
                Text([agent.agentType, agent.model, Fmt.ago(agent.updatedMs)].compactMap { $0 }.joined(separator: " · "))
                    .font(.caption2).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(.vertical, 1)
    }
}

/// A transcript: messages, thinking, tool calls with their input and result, notes; it keeps to
/// the bottom while new items come unless scrolled away.
struct TranscriptView: View {
    let detail: ChatDetail
    let openAgent: (String) -> Void
    @State private var follow = true

    private var agent: ChatAgent? { detail.agents.first { $0.id == detail.agent } }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header.padding(.bottom, 6)
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        if detail.transcript.earlier > 0 {
                            Text("\(detail.transcript.earlier) earlier items are not shown")
                                .font(.caption).foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity)
                        }
                        ForEach(Array(detail.transcript.items.enumerated()), id: \.offset) { i, item in
                            ItemView(item: item, openAgent: openAgent)
                                .id(Int64(i) + detail.transcript.earlier)
                        }
                        Color.clear.frame(height: 1).id("end")
                    }
                    .padding(.vertical, 8)
                    .padding(.trailing, 8)
                }
                .onAppear { proxy.scrollTo("end", anchor: .bottom) }
                .onChange(of: detail.transcript.items.count) {
                    if follow { proxy.scrollTo("end", anchor: .bottom) }
                }
                .onChange(of: detail.agent) { proxy.scrollTo("end", anchor: .bottom) }
            }
        }
    }

    @ViewBuilder private var header: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 2) {
                if let agent {
                    Text(agent.description ?? agent.id).font(.headline)
                    Text([agent.agentType, agent.model, agent.workflow].compactMap { $0 }.joined(separator: " · "))
                        .font(.caption).foregroundStyle(.secondary)
                } else {
                    Text(detail.chat.name).font(.headline).lineLimit(2)
                    Text(detail.chat.project ?? detail.chat.dir).font(.caption).foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
            }
            Spacer()
            Toggle("Follow", isOn: $follow).toggleStyle(.checkbox)
                .help("Keep to the newest item while the transcript grows")
        }
    }
}

private struct ItemView: View {
    let item: ChatItem
    let openAgent: (String) -> Void

    var body: some View {
        switch item.type {
        case "user":
            HStack {
                Spacer(minLength: 40)
                Text(item.text ?? "")
                    .textSelection(.enabled)
                    .padding(8)
                    .background(Color.accentColor.opacity(0.15), in: RoundedRectangle(cornerRadius: 8))
            }
        case "assistant":
            Text(markdown(item.text ?? ""))
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        case "thinking":
            if let text = item.text, !text.isEmpty {
                DisclosureGroup {
                    Text(text).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } label: {
                    Label("Thinking", systemImage: "brain").font(.caption).foregroundStyle(.secondary)
                }
            } else {
                Label("Thought (not kept)", systemImage: "brain").font(.caption).foregroundStyle(.tertiary)
            }
        case "tool":
            ToolView(item: item, openAgent: openAgent)
        default:
            DisclosureGroup {
                Text(item.text ?? "").font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            } label: {
                Label(firstLine(item.text), systemImage: "info.circle")
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
        }
    }

    private func markdown(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
    }

    private func firstLine(_ text: String?) -> String {
        let t = (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        return String(t.prefix(while: { $0 != "\n" }).prefix(140))
    }
}

private struct ToolView: View {
    let item: ChatItem
    let openAgent: (String) -> Void
    @State private var open = false

    private var icon: String {
        switch item.name ?? "" {
        case "Bash", "BashOutput", "KillShell": "terminal"
        case "Read", "NotebookRead": "doc.text"
        case "Edit", "MultiEdit", "Write", "NotebookEdit": "pencil"
        case "Grep", "Glob", "ToolSearch": "magnifyingglass"
        case "WebFetch", "WebSearch": "globe"
        case "Agent", "Task", "SendMessage": "person.2"
        case "TodoWrite": "checklist"
        default: (item.name ?? "").hasPrefix("mcp__") ? "puzzlepiece.extension" : "wrench"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            DisclosureGroup(isExpanded: $open) {
                VStack(alignment: .leading, spacing: 6) {
                    if let input = item.input, input != "{}", input != "null" {
                        block("Input", input)
                    }
                    if let result = item.result {
                        block(item.error ? "Error" : "Result", result.isEmpty ? "(empty)" : result)
                    }
                }
                .padding(.leading, 4)
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: icon).foregroundStyle(item.error ? Color.red : Color.accentColor)
                    Text(item.name ?? "tool").fontWeight(.medium)
                    Text(item.summary ?? "").font(.system(.callout, design: .monospaced))
                        .foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    if item.result == nil {
                        ProgressView().controlSize(.mini).help("No result yet")
                    } else if item.error {
                        Text("error").font(.caption).foregroundStyle(.red)
                    }
                }
                .contentShape(Rectangle())
                .onTapGesture { open.toggle() }
            }
            if let agent = item.agent {
                Button {
                    openAgent(agent)
                } label: {
                    Label("Open the subagent", systemImage: "arrow.right.circle")
                }
                .buttonStyle(.link)
                .font(.caption)
                .padding(.leading, 20)
            }
        }
        .padding(6)
        .background(Color.secondary.opacity(0.07), in: RoundedRectangle(cornerRadius: 6))
    }

    private func block(_ title: String, _ text: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.caption).foregroundStyle(.secondary)
            ScrollView(.vertical) {
                Text(text).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 220)
        }
    }
}
