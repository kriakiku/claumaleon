// Usage reports of crates/usage, as the daemon sends them for `usage` requests.

import Foundation

/// Totals of a set of requests. Cost is an estimate in USD.
struct UsageRow: Decodable, Hashable, Sendable {
    var requests = 0
    var errors = 0
    var input = 0
    var output = 0
    var cacheWrite = 0
    var cacheRead = 0
    var cost = 0.0
    var unpriced = 0

    enum CodingKeys: String, CodingKey {
        case requests, errors, input, output, cost, unpriced
        case cacheWrite = "cache_write"
        case cacheRead = "cache_read"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requests = try c.decodeIfPresent(Int.self, forKey: .requests) ?? 0
        errors = try c.decodeIfPresent(Int.self, forKey: .errors) ?? 0
        input = try c.decodeIfPresent(Int.self, forKey: .input) ?? 0
        output = try c.decodeIfPresent(Int.self, forKey: .output) ?? 0
        cacheWrite = try c.decodeIfPresent(Int.self, forKey: .cacheWrite) ?? 0
        cacheRead = try c.decodeIfPresent(Int.self, forKey: .cacheRead) ?? 0
        cost = try c.decodeIfPresent(Double.self, forKey: .cost) ?? 0
        unpriced = try c.decodeIfPresent(Int.self, forKey: .unpriced) ?? 0
    }

    /// Every input token: uncached, written and read.
    var prompt: Int { input + cacheWrite + cacheRead }
    var tokens: Int { prompt + output }
    /// The share of input read from the cache.
    var cacheHit: Double { prompt == 0 ? 0 : Double(cacheRead) / Double(prompt) }
}

/// Totals for one provider, model or kind of task.
struct UsageGroup: Decodable, Hashable, Identifiable, Sendable {
    let key: String
    let row: UsageRow
    var id: String { key }

    enum CodingKeys: String, CodingKey { case key }

    init(from decoder: Decoder) throws {
        key = try decoder.container(keyedBy: CodingKeys.self).decode(String.self, forKey: .key)
        row = try UsageRow(from: decoder)
    }
}

/// Totals for one chat.
struct UsageSession: Decodable, Hashable, Identifiable, Sendable {
    let session: String
    let project: String?
    let firstMs: Int64
    let lastMs: Int64
    let row: UsageRow
    var id: String { session }

    enum CodingKeys: String, CodingKey {
        case session, project
        case firstMs = "first_ms"
        case lastMs = "last_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        session = try c.decode(String.self, forKey: .session)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        firstMs = try c.decode(Int64.self, forKey: .firstMs)
        lastMs = try c.decode(Int64.self, forKey: .lastMs)
        row = try UsageRow(from: decoder)
    }
}

/// One hour of one provider.
struct UsageBucket: Decodable, Hashable, Sendable {
    let hourMs: Int64
    let target: String
    let requests: Int
    let tokens: Int
    let cost: Double

    enum CodingKeys: String, CodingKey {
        case target, requests, tokens, cost
        case hourMs = "hour_ms"
    }
}

/// One recent request.
struct UsageRecent: Decodable, Hashable, Identifiable, Sendable {
    let atMs: Int64
    let target: String
    let model: String
    let kind: String
    let project: String?
    let input: Int
    let output: Int
    let cacheWrite: Int
    let cacheRead: Int
    let cost: Double?
    let status: Int
    let durationMs: Int64
    var id: String { "\(atMs)-\(target)-\(model)-\(input)-\(output)" }

    enum CodingKeys: String, CodingKey {
        case target, model, kind, project, input, output, cost, status
        case atMs = "at_ms"
        case cacheWrite5m = "cache_write_5m"
        case cacheWrite1h = "cache_write_1h"
        case cacheRead = "cache_read"
        case durationMs = "duration_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        atMs = try c.decode(Int64.self, forKey: .atMs)
        target = try c.decode(String.self, forKey: .target)
        model = try c.decode(String.self, forKey: .model)
        kind = try c.decode(String.self, forKey: .kind)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        input = try c.decodeIfPresent(Int.self, forKey: .input) ?? 0
        output = try c.decodeIfPresent(Int.self, forKey: .output) ?? 0
        cacheWrite = (try c.decodeIfPresent(Int.self, forKey: .cacheWrite5m) ?? 0)
            + (try c.decodeIfPresent(Int.self, forKey: .cacheWrite1h) ?? 0)
        cacheRead = try c.decodeIfPresent(Int.self, forKey: .cacheRead) ?? 0
        cost = try c.decodeIfPresent(Double.self, forKey: .cost)
        status = try c.decode(Int.self, forKey: .status)
        durationMs = try c.decode(Int64.self, forKey: .durationMs)
    }

    var tokens: Int { input + output + cacheWrite + cacheRead }
}

/// One limit of a subscription: a 5-hour or weekly window over a group of models.
struct UsageLimit: Decodable, Hashable, Identifiable, Sendable {
    let group: String
    /// `5h` or `week`.
    let window: String
    /// The fraction used; 1 is exhausted.
    let used: Double
    let resetsAtMs: Int64?
    var id: String { "\(group)-\(window)" }
    var left: Double { max(0, 1 - used) }
    var windowName: String { window == "5h" ? "5 hours" : "Week" }

    enum CodingKeys: String, CodingKey {
        case group, window, used
        case resetsAtMs = "resets_at_ms"
    }
}

/// What is known about one service's limits.
struct UsageQuota: Decodable, Sendable {
    var limits: [UsageLimit] = []
    var checkedMs: Int64?
    var error: String?

    enum CodingKeys: String, CodingKey {
        case limits, error
        case checkedMs = "checked_ms"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        limits = try c.decodeIfPresent([UsageLimit].self, forKey: .limits) ?? []
        checkedMs = try c.decodeIfPresent(Int64.self, forKey: .checkedMs)
        error = try c.decodeIfPresent(String.self, forKey: .error)
    }
}

/// The limits of the Claude subscription and of Antigravity, now.
struct UsageLimits: Decodable, Sendable {
    var claude = UsageQuota()
    var antigravity = UsageQuota()

    enum CodingKeys: String, CodingKey { case claude, antigravity }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        claude = try c.decodeIfPresent(UsageQuota.self, forKey: .claude) ?? UsageQuota()
        antigravity = try c.decodeIfPresent(UsageQuota.self, forKey: .antigravity) ?? UsageQuota()
    }
}

struct UsageReport: Decodable, Sendable {
    let sinceMs: Int64
    let totals: UsageRow
    let byTarget: [UsageGroup]
    let byModel: [UsageGroup]
    let byKind: [UsageGroup]
    let bySession: [UsageSession]
    let hourly: [UsageBucket]
    let recent: [UsageRecent]
    let limits: UsageLimits?

    enum CodingKeys: String, CodingKey {
        case totals, hourly, recent, limits
        case sinceMs = "since_ms"
        case byTarget = "by_target"
        case byModel = "by_model"
        case byKind = "by_kind"
        case bySession = "by_session"
    }
}

// MARK: - Formatting

enum Fmt {
    static func tokens(_ n: Int) -> String {
        switch n {
        case ..<1_000: "\(n)"
        case ..<1_000_000: String(format: "%.1fk", Double(n) / 1e3)
        case ..<1_000_000_000: String(format: "%.2fM", Double(n) / 1e6)
        default: String(format: "%.2fB", Double(n) / 1e9)
        }
    }

    static func usd(_ v: Double) -> String {
        switch v {
        case 0: "$0"
        case ..<0.01: "<$0.01"
        case ..<100: String(format: "$%.2f", v)
        default: String(format: "$%.0f", v)
        }
    }

    static func percent(_ v: Double) -> String { String(format: "%.0f%%", v * 100) }

    static func date(_ ms: Int64) -> Date { Date(timeIntervalSince1970: Double(ms) / 1000) }

    /// How long until `ms`: `45m`, `3h 10m`, `6d 21h`.
    static func until(_ ms: Int64) -> String {
        let mins = max(0, (ms - Int64(Date().timeIntervalSince1970 * 1000)) / 60_000)
        switch mins {
        case ..<60: return "\(mins)m"
        case ..<1440: return "\(mins / 60)h \(mins % 60)m"
        default: return "\(mins / 1440)d \(mins % 1440 / 60)h"
        }
    }

    static func duration(_ ms: Int64) -> String {
        ms < 1000 ? "\(ms) ms" : String(format: "%.1f s", Double(ms) / 1000)
    }

    /// What a kind of task means, for people.
    static func kind(_ k: String) -> String {
        switch k {
        case "main": "Main chat"
        case "subagent": "Subagents"
        case "utility": "Background"
        case "compact": "Compaction"
        case "advisor": "Advisor"
        default: k
        }
    }

    static func kindHelp(_ k: String) -> String {
        switch k {
        case "main": "The chat's own agent loop"
        case "subagent": "Task, Explore, Plan and other subagents"
        case "utility": "Requests without tools: titles, summaries, suggestions"
        case "compact": "Claude Code compacting a long conversation"
        case "advisor": "Advisor consultations the proxy ran (for a provider or by Antigravity)"
        default: ""
        }
    }

    static func target(_ t: String) -> String {
        switch t {
        case "subscription": "Subscription"
        case "antigravity": "Antigravity"
        default: t
        }
    }

    /// The last path component of a working directory.
    static func project(_ p: String?) -> String? {
        guard let p, !p.isEmpty else { return nil }
        return (p as NSString).lastPathComponent
    }
}
