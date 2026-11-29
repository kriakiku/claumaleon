// The control protocol of crates/control, client side: one JSON line out, one back, over the
// daemon's Unix socket. Keys only travel towards the daemon; responses never carry one.

import Darwin
import Foundation

/// The protocol version every frame carries.
let protocolVersion = 1
/// The largest response accepted, in bytes (MAX_RESPONSE_FRAME of crates/control).
let maxResponse = 4 * 1024 * 1024

struct Failure: Decodable, Sendable {
    let code: String
    let message: String
}

struct RouteRule: Codable, Hashable, Sendable {
    var model: String
    var target: String
}

struct ProviderStatus: Decodable, Identifiable, Hashable, Sendable {
    let id: String
    let url: String
    let auth: String
    let models: [String: String]
    let dropTools: [String]
    let dropBetas: [String]
    /// `pass`, `emulate` or `drop`.
    let advisor: String
    /// Price as a percentage of Anthropic's list price.
    let pricePercent: Int
    let hasKey: Bool

    enum CodingKeys: String, CodingKey {
        case id, url, auth, models, advisor
        case dropTools = "drop_tools"
        case dropBetas = "drop_betas"
        case pricePercent = "price_percent"
        case hasKey = "has_key"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        url = try c.decode(String.self, forKey: .url)
        auth = try c.decode(String.self, forKey: .auth)
        models = try c.decodeIfPresent([String: String].self, forKey: .models) ?? [:]
        dropTools = try c.decodeIfPresent([String].self, forKey: .dropTools) ?? []
        dropBetas = try c.decodeIfPresent([String].self, forKey: .dropBetas) ?? []
        advisor = try c.decodeIfPresent(String.self, forKey: .advisor) ?? "pass"
        pricePercent = try c.decodeIfPresent(Int.self, forKey: .pricePercent) ?? 100
        hasKey = try c.decode(Bool.self, forKey: .hasKey)
    }
}

struct ClaudeLink: Decodable, Sendable {
    let connected: Bool
    let conflicts: [String]
    let problem: String?
}

struct DaemonStatus: Decodable, Sendable {
    let active: String
    let routes: [RouteRule]
    let providers: [ProviderStatus]
    let proxyURL: String
    let caCert: String
    let claude: ClaudeLink
    /// The daemon's version (older daemons do not send it).
    let version: String?
    /// What is handed to Antigravity (absent from older daemons).
    let antigravity: AntigravitySettings?
    /// Handed-over requests waiting for approval.
    let offloadsPending: Int?
    /// Whether a Gemini API key for Antigravity is stored.
    let geminiKey: Bool?

    enum CodingKeys: String, CodingKey {
        case active, routes, providers, claude, version, antigravity
        case proxyURL = "proxy_url"
        case caCert = "ca_cert"
        case offloadsPending = "offloads_pending"
        case geminiKey = "gemini_key"
    }
}

private struct ResponseFrame: Decodable {
    let v: Int
    let ok: Bool
    let status: DaemonStatus?
    let usage: UsageReport?
    let antigravity: AntigravityReport?
    let chats: [ChatSummary]?
    let chat: ChatDetail?
    let error: Failure?
}

/// A provider as sent in `put_provider`.
struct ProviderConfig: Sendable {
    var url: String
    var auth: String
    var models: [String: String]
    var dropTools: [String]
    var dropBetas: [String]
    var advisor: String
    var pricePercent: Int

    var json: [String: Any] {
        [
            "url": url, "auth": auth, "models": models, "drop_tools": dropTools,
            "drop_betas": dropBetas, "advisor": advisor, "price_percent": pricePercent,
        ]
    }
}

/// The requests of the control protocol.
enum ControlRequest: Sendable {
    case status
    case switchTo(String)
    case putProvider(id: String, provider: ProviderConfig)
    case removeProvider(String)
    case setRoutes([RouteRule])
    case setKey(id: String, key: String)
    case deleteKey(String)
    case connectClaude(Bool)
    case usage(sinceMs: Int64)
    case setAntigravity(AntigravitySettings)
    case antigravity
    case decideOffload(id: Int64, approve: Bool)
    case probeAntigravity
    case clearOffloads
    case signInAntigravity
    case signOutAntigravity
    case setGeminiKey(String)
    case deleteGeminiKey
    case chats(limit: Int)
    case chat(session: String, agent: String?)

    var json: [String: Any] {
        var frame: [String: Any] = ["v": protocolVersion]
        switch self {
        case .status:
            frame["op"] = "status"
        case .switchTo(let target):
            frame["op"] = "switch"
            frame["target"] = target
        case .putProvider(let id, let provider):
            frame["op"] = "put_provider"
            frame["id"] = id
            frame["provider"] = provider.json
        case .removeProvider(let id):
            frame["op"] = "remove_provider"
            frame["id"] = id
        case .setRoutes(let routes):
            frame["op"] = "set_routes"
            frame["routes"] = routes.map { ["model": $0.model, "target": $0.target] }
        case .setKey(let id, let key):
            frame["op"] = "set_key"
            frame["id"] = id
            frame["key"] = key
        case .deleteKey(let id):
            frame["op"] = "delete_key"
            frame["id"] = id
        case .connectClaude(let enabled):
            frame["op"] = "connect_claude"
            frame["enabled"] = enabled
        case .usage(let sinceMs):
            frame["op"] = "usage"
            frame["since_ms"] = sinceMs
        case .setAntigravity(let settings):
            frame["op"] = "set_antigravity"
            frame["settings"] = settings.json
        case .antigravity:
            frame["op"] = "antigravity"
        case .decideOffload(let id, let approve):
            frame["op"] = "decide_offload"
            frame["id"] = id
            frame["approve"] = approve
        case .probeAntigravity:
            frame["op"] = "probe_antigravity"
        case .clearOffloads:
            frame["op"] = "clear_offloads"
        case .signInAntigravity:
            frame["op"] = "sign_in_antigravity"
        case .signOutAntigravity:
            frame["op"] = "sign_out_antigravity"
        case .setGeminiKey(let key):
            frame["op"] = "set_gemini_key"
            frame["key"] = key
        case .deleteGeminiKey:
            frame["op"] = "delete_gemini_key"
        case .chats(let limit):
            frame["op"] = "chats"
            frame["limit"] = limit
        case .chat(let session, let agent):
            frame["op"] = "chat"
            frame["session"] = session
            if let agent { frame["agent"] = agent }
        }
        return frame
    }
}

enum ControlError: LocalizedError {
    case unreachable
    case io
    case malformed
    case refused(Failure)

    var errorDescription: String? {
        switch self {
        case .unreachable: "The proxy is not running."
        case .io: "The connection to the daemon failed."
        case .malformed: "The daemon sent an answer this app does not understand."
        case .refused(let f): f.message
        }
    }
}

struct ControlClient: Sendable {
    let socketPath: String

    static func defaultPath() -> String {
        if let home = ProcessInfo.processInfo.environment["CLAUMALEON_HOME"] {
            return home + "/control.sock"
        }
        return FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/claumaleon/control.sock").path
    }

    /// Sends one request and returns the daemon's state afterwards. Blocks; call off the main actor.
    func call(_ request: ControlRequest) throws -> DaemonStatus {
        let frame = try send(request)
        if frame.ok, let status = frame.status { return status }
        throw ControlError.malformed
    }

    /// Usage since `sinceMs` (milliseconds since 1970). Blocks; call off the main actor.
    func usage(sinceMs: Int64) throws -> UsageReport {
        let frame = try send(.usage(sinceMs: sinceMs))
        if frame.ok, let usage = frame.usage { return usage }
        throw ControlError.malformed
    }

    /// The Antigravity history after `request` (`antigravity`, `decide_offload`,
    /// `probe_antigravity` or `clear_offloads`). Blocks; call off the main actor.
    func antigravity(_ request: ControlRequest, timeout: Int = 5) throws -> AntigravityReport {
        let frame = try send(request, timeout: timeout)
        if frame.ok, let report = frame.antigravity { return report }
        throw ControlError.malformed
    }

    /// Claude Code's chats, most recent first. Blocks; call off the main actor.
    func chats(limit: Int) throws -> [ChatSummary] {
        let frame = try send(.chats(limit: limit), timeout: 15)
        if frame.ok, let chats = frame.chats { return chats }
        throw ControlError.malformed
    }

    /// A chat with its subagents and the transcript of the chat or of `agent`. Blocks; call
    /// off the main actor.
    func chat(session: String, agent: String?) throws -> ChatDetail {
        let frame = try send(.chat(session: session, agent: agent), timeout: 15)
        if frame.ok, let chat = frame.chat { return chat }
        throw ControlError.malformed
    }

    private func send(_ request: ControlRequest, timeout: Int = 5) throws -> ResponseFrame {
        var payload = try JSONSerialization.data(withJSONObject: request.json)
        payload.append(0x0A)
        let line = try exchange(payload, timeout: timeout)
        guard let frame = try? JSONDecoder().decode(ResponseFrame.self, from: line),
              frame.v == protocolVersion
        else { throw ControlError.malformed }
        if !frame.ok, let failure = frame.error { throw ControlError.refused(failure) }
        return frame
    }

    private func exchange(_ payload: Data, timeout seconds: Int) throws -> Data {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw ControlError.io }
        defer { close(fd) }

        var timeout = timeval(tv_sec: seconds, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let path = Array(socketPath.utf8)
        guard path.count < MemoryLayout.size(ofValue: addr.sun_path) else { throw ControlError.unreachable }
        withUnsafeMutableBytes(of: &addr.sun_path) { buf in
            buf.copyBytes(from: path)
            buf[path.count] = 0
        }
        let connected = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else { throw ControlError.unreachable }

        try payload.withUnsafeBytes { raw in
            var offset = 0
            while offset < raw.count {
                let n = write(fd, raw.baseAddress! + offset, raw.count - offset)
                guard n > 0 else { throw ControlError.io }
                offset += n
            }
        }

        var out = Data()
        var chunk = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            let n = read(fd, &chunk, chunk.count)
            guard n > 0 else { throw ControlError.io }
            let start = out.endIndex
            out.append(contentsOf: chunk[0..<n])
            if let newline = out[start...].firstIndex(of: 0x0A) { return out.prefix(upTo: newline) }
            guard out.count <= maxResponse else { throw ControlError.malformed }
        }
    }
}
