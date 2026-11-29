// The Usage tab: where Claude Code's tokens went and what they would cost, by provider, model,
// kind of task and chat. Costs are estimates at Anthropic's list prices, scaled by each
// provider's price percentage; on the subscription they show what the API would have charged.

import Charts
import SwiftUI

enum UsagePeriod: String, CaseIterable, Identifiable {
    case day = "24 hours"
    case week = "7 days"
    case month = "30 days"

    var id: String { rawValue }
    var hours: Int64 {
        switch self {
        case .day: 24
        case .week: 24 * 7
        case .month: 24 * 30
        }
    }
    /// The chart's bar width.
    var bucket: Calendar.Component { self == .day ? .hour : .day }
}

enum ChartMetric: String, CaseIterable, Identifiable {
    case cost = "Cost"
    case tokens = "Tokens"
    case requests = "Requests"
    var id: String { rawValue }
}

struct UsageTab: View {
    @Environment(AppState.self) private var state
    @State private var period = UsagePeriod.day
    @State private var metric = ChartMetric.cost
    @State private var report: UsageReport?
    @State private var loading = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Picker("Period", selection: $period) {
                    ForEach(UsagePeriod.allCases) { Text($0.rawValue).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: 280)
                Spacer()
                if loading { ProgressView().controlSize(.small) }
                Button {
                    Task { await load() }
                } label: { Image(systemName: "arrow.clockwise") }
                    .help("Refresh")
            }

            if let limits = report?.limits {
                LimitsSection(limits: limits)
            }
            if let report {
                if report.totals.requests == 0 {
                    ContentUnavailableView(
                        "No requests yet",
                        systemImage: "chart.bar",
                        description: Text("Usage appears here once Claude Code sends requests through the proxy.")
                    )
                } else {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 16) {
                            SummaryCards(totals: report.totals)
                            chart(report)
                            HStack(alignment: .top, spacing: 16) {
                                GroupTable(title: "Providers", groups: report.byTarget, total: report.totals, label: Fmt.target)
                                GroupTable(title: "Kinds of task", groups: report.byKind, total: report.totals,
                                           label: Fmt.kind, help: Fmt.kindHelp)
                            }
                            GroupTable(title: "Models", groups: report.byModel, total: report.totals, label: { $0 })
                            SessionsTable(sessions: report.bySession)
                            RecentTable(recent: report.recent)
                            Text("Costs are estimates at API list prices (Anthropic's; the Gemini API's for "
                                + "Antigravity), scaled by each provider's price percentage (Providers tab). For the "
                                + "subscription and Antigravity they show what the same tokens would cost through "
                                + "the API, not what you pay.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(.trailing, 8)
                    }
                }
            } else if !state.running {
                ContentUnavailableView("The proxy is not running", systemImage: "bolt.horizontal.circle")
            } else {
                Spacer()
            }
        }
        .task(id: period) {
            // Reload on open, on a period change, and every 15 s while visible.
            while !Task.isCancelled {
                await load()
                try? await Task.sleep(for: .seconds(15))
            }
        }
    }

    private func load() async {
        loading = true
        defer { loading = false }
        let since = Int64(Date().timeIntervalSince1970 * 1000) - period.hours * 3_600_000
        if let r = await state.usage(sinceMs: since) { report = r }
    }

    @ViewBuilder
    private func chart(_ report: UsageReport) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Over time").font(.headline)
                Spacer()
                Picker("Metric", selection: $metric) {
                    ForEach(ChartMetric.allCases) { Text($0.rawValue).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: 240)
            }
            Chart(report.hourly, id: \.self) { b in
                BarMark(
                    x: .value("Time", Fmt.date(b.hourMs), unit: period.bucket),
                    y: .value(metric.rawValue, value(b))
                )
                .foregroundStyle(by: .value("Provider", Fmt.target(b.target)))
            }
            .chartXScale(domain: Fmt.date(report.sinceMs)...Date())
            .chartYAxis {
                AxisMarks { v in
                    AxisGridLine()
                    AxisValueLabel {
                        if let d = v.as(Double.self) {
                            Text(metric == .cost ? Fmt.usd(d) : Fmt.tokens(Int(d)))
                        }
                    }
                }
            }
            .frame(height: 160)
        }
    }

    private func value(_ b: UsageBucket) -> Double {
        switch metric {
        case .cost: b.cost
        case .tokens: Double(b.tokens)
        case .requests: Double(b.requests)
        }
    }
}

private struct SummaryCards: View {
    let totals: UsageRow

    var body: some View {
        HStack(spacing: 10) {
            Card(title: "Estimated cost", value: Fmt.usd(totals.cost),
                 detail: totals.unpriced > 0 ? "\(totals.unpriced) request(s) without a price" : "at list prices")
            Card(title: "Requests", value: "\(totals.requests)",
                 detail: totals.errors > 0 ? "\(totals.errors) failed" : "no errors")
            Card(title: "Tokens", value: Fmt.tokens(totals.tokens),
                 detail: "\(Fmt.tokens(totals.prompt)) in · \(Fmt.tokens(totals.output)) out")
            Card(title: "Cache hits", value: Fmt.percent(totals.cacheHit),
                 detail: "\(Fmt.tokens(totals.cacheRead)) read · \(Fmt.tokens(totals.cacheWrite)) written")
        }
    }
}

private struct Card: View {
    let title: String
    let value: String
    let detail: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.caption).foregroundStyle(.secondary)
            Text(value).font(.title2.weight(.semibold)).monospacedDigit()
            Text(detail).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(10)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// Groups with a bar for each one's share of the cost (of the tokens when nothing has a price).
private struct GroupTable: View {
    let title: String
    let groups: [UsageGroup]
    let total: UsageRow
    let label: (String) -> String
    var help: (String) -> String = { _ in "" }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.headline)
            Grid(alignment: .leading, horizontalSpacing: 10, verticalSpacing: 6) {
                GridRow {
                    Text("")
                    Text("Requests").gridColumnAlignment(.trailing)
                    Text("Tokens").gridColumnAlignment(.trailing)
                    Text("Cache").gridColumnAlignment(.trailing)
                    Text("Cost").gridColumnAlignment(.trailing)
                }
                .font(.caption)
                .foregroundStyle(.secondary)
                ForEach(groups) { g in
                    GridRow {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(label(g.key)).lineLimit(1).truncationMode(.middle).help(help(g.key))
                            ProgressView(value: share(g.row)).tint(.accentColor).controlSize(.mini)
                        }
                        .frame(minWidth: 120, alignment: .leading)
                        Text("\(g.row.requests)")
                        Text(Fmt.tokens(g.row.tokens)).help("\(Fmt.tokens(g.row.prompt)) in, \(Fmt.tokens(g.row.output)) out")
                        Text(Fmt.percent(g.row.cacheHit)).foregroundStyle(.secondary)
                        Text(Fmt.usd(g.row.cost))
                    }
                    .monospacedDigit()
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func share(_ r: UsageRow) -> Double {
        if total.cost > 0 { return min(1, r.cost / total.cost) }
        return total.tokens == 0 ? 0 : min(1, Double(r.tokens) / Double(total.tokens))
    }
}

private struct SessionsTable: View {
    let sessions: [UsageSession]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Chats").font(.headline)
            Table(sessions) {
                TableColumn("Project") { s in
                    Text(Fmt.project(s.project) ?? "—").help(s.project ?? "")
                }
                TableColumn("Session") { s in
                    Text(s.session.prefix(8)).font(.system(.body, design: .monospaced))
                        .foregroundStyle(.secondary).help(s.session)
                }
                .width(80)
                TableColumn("Last active") { s in
                    Text(Fmt.date(s.lastMs), style: .relative)
                }
                .width(110)
                TableColumn("Requests") { s in Text("\(s.row.requests)").monospacedDigit() }.width(70)
                TableColumn("Tokens") { s in Text(Fmt.tokens(s.row.tokens)).monospacedDigit() }.width(70)
                TableColumn("Cost") { s in Text(Fmt.usd(s.row.cost)).monospacedDigit() }.width(70)
            }
            .frame(height: 180)
        }
    }
}

private struct RecentTable: View {
    let recent: [UsageRecent]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Latest requests").font(.headline)
            Table(recent) {
                TableColumn("Time") { r in
                    Text(Fmt.date(r.atMs), format: .dateTime.hour().minute().second())
                }
                .width(70)
                TableColumn("Provider") { r in Text(Fmt.target(r.target)) }.width(90)
                TableColumn("Model") { r in Text(r.model).lineLimit(1).truncationMode(.middle).help(r.model) }
                TableColumn("Kind") { r in Text(Fmt.kind(r.kind)).help(Fmt.kindHelp(r.kind)) }.width(80)
                TableColumn("In / out") { r in
                    Text("\(Fmt.tokens(r.input + r.cacheWrite + r.cacheRead)) / \(Fmt.tokens(r.output))")
                        .monospacedDigit()
                        .help("uncached \(r.input), cache write \(r.cacheWrite), cache read \(r.cacheRead)")
                }
                .width(90)
                TableColumn("Cost") { r in Text(r.cost.map(Fmt.usd) ?? "—").monospacedDigit() }.width(60)
                TableColumn("Time taken") { r in
                    HStack(spacing: 4) {
                        if r.status >= 400 {
                            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                                .help("HTTP \(r.status)")
                        }
                        Text(Fmt.duration(r.durationMs)).monospacedDigit()
                    }
                }
                .width(80)
            }
            .frame(height: 240)
        }
    }
}

/// How much of the subscriptions' 5-hour and weekly limits is left.
private struct LimitsSection: View {
    let limits: UsageLimits

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            QuotaBox(title: "Claude subscription", quota: limits.claude)
            QuotaBox(title: "Antigravity", quota: limits.antigravity)
        }
    }
}

private struct QuotaBox: View {
    let title: String
    let quota: UsageQuota

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title).font(.headline)
                Spacer()
                if let at = quota.checkedMs {
                    Text(Fmt.date(at), style: .relative).font(.caption2).foregroundStyle(.secondary)
                        .help("When the limits were read")
                }
            }
            ForEach(quota.limits) { l in
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text("\(l.group) · \(l.windowName)").font(.caption)
                        Spacer()
                        Text("\(Fmt.percent(l.left)) left").font(.caption.weight(.semibold)).monospacedDigit()
                    }
                    ProgressView(value: min(1, l.used))
                        .tint(l.used >= 0.9 ? .red : l.used >= 0.7 ? .orange : .accentColor)
                    if let r = l.resetsAtMs {
                        Text("Starts over in \(Fmt.until(r))").font(.caption2).foregroundStyle(.secondary)
                    }
                }
            }
            if let e = quota.error {
                Text(e).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            } else if quota.limits.isEmpty {
                Text("Reading…").font(.caption).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(10)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// One line per service for the menu: the least left of its 5-hour and weekly limits.
struct LimitsSummaryLine: View {
    @Environment(AppState.self) private var state

    private func line(_ name: String, _ q: UsageQuota) -> String? {
        guard !q.limits.isEmpty else { return nil }
        let parts = ["5h", "week"].compactMap { w -> String? in
            guard let least = q.limits.filter({ $0.window == w }).min(by: { $0.left < $1.left }) else { return nil }
            return "\(w == "5h" ? "5 h" : "week") \(Fmt.percent(least.left))"
        }
        return "\(name): \(parts.joined(separator: " · ")) left"
    }

    var body: some View {
        if let limits = state.limits {
            ForEach([line("Claude", limits.claude), line("Antigravity", limits.antigravity)].compactMap { $0 }, id: \.self) { text in
                HStack(spacing: 6) {
                    Image(systemName: "gauge.with.dots.needle.33percent").foregroundStyle(.secondary)
                    Text(text).font(.caption).foregroundStyle(.secondary).monospacedDigit()
                }
                .help("The least left in each window; see Settings → Usage")
            }
        }
    }
}

/// One line for the menu: today's requests and estimated cost.
struct UsageSummaryLine: View {
    @Environment(AppState.self) private var state

    var body: some View {
        if let today = state.today, today.requests > 0 {
            HStack(spacing: 6) {
                Image(systemName: "chart.bar").foregroundStyle(.secondary)
                Text("Today: \(today.requests) requests · \(Fmt.tokens(today.tokens)) tokens · ≈\(Fmt.usd(today.cost))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
            .help("Estimated at API list prices; see Settings → Usage")
        }
    }
}
