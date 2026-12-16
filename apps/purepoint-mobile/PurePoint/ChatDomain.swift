import Foundation

struct DraftState: Equatable {
    var text: String = ""
    mutating func takeSubmission() -> String { let value = text; text = ""; return value }
    mutating func restore(_ value: String) { guard !value.isEmpty else { return }; text = text.isEmpty ? value : text + "\n\n" + value }
}
struct ComposerAttachment: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let mimeType: String
    let data: Data
    var isImage: Bool { mimeType.hasPrefix("image/") }
}
struct ComposerPayload {
    let message: String
    let images: [[String: String]]
    static func make(text: String, attachments: [ComposerAttachment]) throws -> Self {
        guard attachments.count <= 4, attachments.reduce(0, { $0 + $1.data.count }) <= 512 * 1024 else { throw ComposerError("Attach up to four files, totaling 512 KiB after preparation.") }
        var message = text
        var images: [[String: String]] = []
        for file in attachments {
            if file.isImage { images.append(["type": "image", "mimeType": file.mimeType, "data": file.data.base64EncodedString()]) }
            else {
                guard let contents = String(data: file.data, encoding: .utf8) else { throw ComposerError("This file is not UTF-8 text.") }
                let name = String(file.name.replacingOccurrences(of: "\n", with: " ").replacingOccurrences(of: "\r", with: " ").prefix(120))
                message += "\n\n--- Attachment: \(name) ---\n\(contents)\n--- End attachment ---"
            }
        }
        if message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !images.isEmpty { message = "Please review the attached images." }
        guard !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, message.utf8.count <= 65536 else { throw ComposerError("Message and attached text must fit within 64 KiB.") }
        return Self(message: message, images: images)
    }
}
struct ComposerError: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}
enum LocalRecoveryStore {
    private static func url(_ name: String, directory: URL?) throws -> URL {
        let base = try directory ?? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true).appendingPathComponent("PiMobile", isDirectory: true)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return base.appendingPathComponent(name + ".json")
    }
    static func read<T: Decodable>(_ name: String, as type: T.Type, directory: URL? = nil) throws -> T? {
        let file = try url(name, directory: directory)
        guard FileManager.default.fileExists(atPath: file.path) else { return nil }
        let size = try file.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? Int.max
        guard size <= 40 * 1024 * 1024 else { throw ComposerError("Saved recovery exceeds the phone's storage limit. Keep it for recovery before continuing.") }
        let data = try Data(contentsOf: file)
        guard data.count <= 40 * 1024 * 1024 else { throw ComposerError("Saved recovery exceeds the phone's storage limit.") }
        return try JSONDecoder().decode(type, from: data)
    }
    static func load<T: Decodable>(_ name: String, as type: T.Type) -> T? { try? read(name, as: type) }
    static func save<T: Encodable>(_ value: T, name: String, directory: URL? = nil) throws {
        let data = try JSONEncoder().encode(value)
        guard data.count <= 40 * 1024 * 1024 else { throw ComposerError("Recovery storage is full. Restore or dismiss saved messages before sending more files.") }
        let file = try url(name, directory: directory)
        try data.write(to: file, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
    }
}
struct SnapshotCursor {
    private var epoch = ""
    private var revision = -1
    mutating func accept(epoch: String, revision: Int) -> Bool {
        guard self.epoch != epoch || revision > self.revision else { return false }
        self.epoch = epoch; self.revision = revision; return true
    }
    mutating func reset() { epoch = ""; revision = -1 }
}
enum MarkdownBlock: Equatable, Identifiable {
    case prose(String)
    case code(language: String, text: String)
    var id: String { switch self { case .prose(let text): return "p:" + text; case .code(let language, let text): return "c:" + language + text } }
}
enum RenderedMarkdownBlock: Sendable {
    case prose(AttributedString)
    case code(language: String, text: String)
}
enum MarkdownBlocks {
    static func render(_ text: String) -> [RenderedMarkdownBlock] {
        split(text).map { block in
            switch block {
            case .prose(let prose): return .prose((try? AttributedString(markdown: prose, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(prose))
            case .code(let language, let code): return .code(language: language, text: code)
            }
        }
    }
    static func split(_ text: String) -> [MarkdownBlock] {
        var result: [MarkdownBlock] = [], buffer: [String] = [], language: String? = nil
        func flush() { let text = buffer.joined(separator: "\n"); if !text.isEmpty { if let language { result.append(.code(language: language, text: text)) } else { result.append(.prose(text)) } }; buffer = [] }
        for line in text.components(separatedBy: "\n") {
            if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                flush()
                if language != nil { language = nil } else { language = String(line.trimmingCharacters(in: .whitespaces).dropFirst(3)) }
            } else { buffer.append(line) }
        }
        flush(); return result
    }
}
// BEGIN shared address rule (LANP-1). Keep identical to `PiConnectionAddress` in
// purepoint-macos/Models/PiChatDomain.swift; both are checked against
// purepoint-mobile/address-rule/vectors.json, as is the bridge's endpoints.js.
/// Loopback, private-network (10/8, 172.16/12, 192.168/16, fc00::/7), tailnet (100.64/10,
/// fd7a:115c:a1e0::/48, `*.ts.net`) and single-label `.local` hosts are accepted. Public,
/// link-local, wildcard, multicast, zone-scoped, IPv4-mapped and malformed hosts are not.
/// An address never establishes identity: every endpoint still needs the pinned certificate
/// and the expected hostId.
nonisolated enum ConnectionAddress {
    enum HostClass: String, Sendable { case loopback, privateNetwork = "private", tailnet, local }
    static let maxEndpoints = 8

    static func url(_ input: String) -> URL? {
        guard let url = URL(string: input.trimmingCharacters(in: .whitespacesAndNewlines)),
              ["ws", "wss"].contains(url.scheme?.lowercased() ?? ""), let raw = url.host,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil, url.path == "/v1" else { return nil }
        return hostClass(bareHost(raw)) == nil ? nil : url
    }

    /// The class of an endpoint URL's host, or nil when it has none or it is not allowed.
    static func hostClass(ofEndpoint endpoint: String) -> HostClass? {
        guard let raw = URL(string: endpoint)?.host else { return nil }
        return hostClass(bareHost(raw))
    }

    /// A URL host without the brackets of an IPv6 literal.
    private static func bareHost(_ raw: String) -> String {
        raw.hasPrefix("[") && raw.hasSuffix("]") ? String(raw.dropFirst().dropLast()) : raw
    }

    /// The class of a URL host given without brackets, or nil when it is not an allowed endpoint.
    static func hostClass(_ raw: String) -> HostClass? {
        let host = raw.lowercased()
        if host == "127.0.0.1" || host == "::1" || host == "localhost" { return .loopback }
        var v4 = in_addr()
        if inet_pton(AF_INET, host, &v4) == 1 {
            guard strictIPv4(host) else { return nil }
            let b = withUnsafeBytes(of: &v4) { Array($0) } // network byte order
            if b[0] == 100 && b[1] & 0xC0 == 64 { return .tailnet }
            if b[0] == 10 || (b[0] == 172 && b[1] & 0xF0 == 16) || (b[0] == 192 && b[1] == 168) { return .privateNetwork }
            return nil
        }
        var v6 = in6_addr()
        if inet_pton(AF_INET6, host, &v6) == 1 {
            // Zone IDs, IPv4-mapped and embedded dotted forms are never endpoints.
            guard !host.contains("%"), !host.contains(".") else { return nil }
            let b = withUnsafeBytes(of: &v6) { Array($0) }
            if b[0] == 0xFD && b[1] == 0x7A && b[2] == 0x11 && b[3] == 0x5C && b[4] == 0xA1 && b[5] == 0xE0 { return .tailnet }
            return b[0] & 0xFE == 0xFC ? .privateNetwork : nil
        }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.allSatisfy(validLabel) else { return nil }
        if labels.count == 2 && labels[1] == "local" { return .local }
        if labels.count >= 3 && host.hasSuffix(".ts.net") { return .tailnet }
        return nil
    }

    /// The endpoint list of one pairing: 1–8 WSS endpoints that each pass the rule, are unique
    /// by `identity` (as the bridge compares normalized URLs) and include the single
    /// compatibility `endpoint`. The original strings are kept; only the comparison is canonical.
    static func validEndpoints(_ endpoints: [String], including endpoint: String) -> Bool {
        guard (1...maxEndpoints).contains(endpoints.count), endpoints.allSatisfy({ url($0)?.scheme == "wss" }) else { return false }
        let identities = endpoints.compactMap(identity)
        guard identities.count == endpoints.count, Set(identities).count == identities.count,
              let compatibility = identity(endpoint) else { return false }
        return identities.contains(compatibility)
    }

    /// The canonical form two endpoint strings are compared by: scheme and host lowercased,
    /// IPv6 literals in their compressed form, the default port dropped.
    static func identity(_ endpoint: String) -> String? {
        guard let url = url(endpoint), let scheme = url.scheme?.lowercased(), let raw = url.host else { return nil }
        var host = bareHost(raw).lowercased()
        var v6 = in6_addr()
        if inet_pton(AF_INET6, host, &v6) == 1 {
            var buffer = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
            guard inet_ntop(AF_INET6, &v6, &buffer, socklen_t(buffer.count)) != nil else { return nil }
            host = "[" + String(decoding: buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self) + "]"
        }
        let defaultPort = scheme == "wss" ? 443 : 80
        let port = url.port.map { $0 == defaultPort ? "" : ":\($0)" } ?? ""
        return scheme + "://" + host + port + url.path
    }

    /// Four decimal octets 0–255 without leading zeros.
    private static func strictIPv4(_ host: String) -> Bool {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        return parts.count == 4 && parts.allSatisfy { part in
            (1...3).contains(part.utf8.count) && part.utf8.allSatisfy { (48...57).contains($0) }
                && (part == "0" || part.utf8.first != 48) && (Int(part) ?? 256) <= 255
        }
    }

    /// A DNS label: 1–63 lowercase letters, digits or inner hyphens.
    private static func validLabel(_ label: Substring) -> Bool {
        let bytes = Array(label.utf8)
        func alnum(_ c: UInt8) -> Bool { (48...57).contains(c) || (97...122).contains(c) }
        guard (1...63).contains(bytes.count), let first = bytes.first, let last = bytes.last, alnum(first), alnum(last) else { return false }
        return bytes.allSatisfy { alnum($0) || $0 == 45 }
    }
}
// END shared address rule
struct ChatMessage: Codable, Identifiable, Equatable, Sendable { let id: String; let role: String; let text: String; var activity: String?; var error: String? }
struct ToolActivity: Codable, Identifiable, Equatable, Sendable { let id: String; let name: String; let state: String; let text: String }
enum TranscriptRow: Identifiable, Equatable, Sendable {
    case message(ChatMessage)
    case activity([ToolActivity])
    var id: String {
        switch self {
        case .message(let message): return "message:" + message.id
        case .activity(let tools): return "activity:" + (tools.first?.id ?? "empty")
        }
    }
}
enum TranscriptRows {
    static func make(messages: [ChatMessage], tools: [ToolActivity]) -> [TranscriptRow] {
        var rows: [TranscriptRow] = []
        var represented = Set<String>()
        func appendTool(_ tool: ToolActivity) {
            if let last = rows.last, case .activity(var group) = last {
                group.append(tool); rows[rows.count - 1] = .activity(group)
            } else { rows.append(.activity([tool])) }
        }
        for message in messages {
            if message.role == "toolResult" {
                // The pinned bridge keys native rows as role-timestamp-toolCallId.
                // Match the complete tool ID suffix, preserving IDs that contain hyphens.
                let live = tools.first { message.id.hasSuffix("-" + $0.id) }
                let id = live?.id ?? message.id
                guard represented.insert(id).inserted else { continue }
                let text = message.text + (message.error.map { "\n\n" + $0 } ?? "")
                appendTool(ToolActivity(id: id, name: message.activity ?? live?.name ?? "Tool", state: message.error == nil ? (live?.state ?? "finished") : "failed", text: text))
            } else if message.role != "assistant" || !message.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || message.error != nil {
                rows.append(.message(message))
            }
        }
        for tool in tools where !represented.contains(tool.id) { appendTool(tool) }
        return rows
    }
}
struct QueuedText: Codable, Sendable { let id: String; let clientId: String?; let mode: String; let text: String }
struct ExtensionDialog: Codable, Identifiable, Sendable {
    let id: String; let method: String; var title: String?; var message: String?; var prefill: String?; var placeholder: String?; var options: [String]?; var optionIds: [String]? = nil
}
struct EditorText: Codable, Sendable { let id: String; let text: String }
struct CanceledText: Codable, Identifiable, Sendable { let clientId: String?; let id: String; let text: String; let sessionId: String }
struct Snapshot: Codable, Sendable {
    let version: Int; let epoch: String; let revision: Int; let busy: Bool; var runId: String?; let sessionId: String; let title: String
    let messages: [ChatMessage]; let tools: [ToolActivity]; let queue: [QueuedText]; let dialogs: [ExtensionDialog]; let notices: [String]; var error: String?; var editor: EditorText? = nil; var canceled: [CanceledText]? = nil; var capabilities: [String]? = nil
}
struct PointGuardConversation: Codable, Identifiable, Sendable { let id: String; let title: String; var date: String?; var preview: String? = nil }
struct History: Codable, Sendable { let sessionId: String; let title: String; let messages: [ChatMessage] }
struct Submission: Codable, Identifiable, Sendable {
    let id: String; let text: String; let sessionId: String; var status: String; var recoverable: Bool; var attachments: [ComposerAttachment]? = nil; var clientId: String? = nil
}
// Receipts are deliberately independent of transcript rows: acceptance does not imply completion.
/// Point Guard chat access the host derives from this phone's grants: View or Control reads,
/// Control with Workspace management sends. The bridge enforces it; the app mirrors it.
enum ChatGrant: String, Sendable {
    case off, read, send
    /// This only shapes the UI: the bridge enforces chat access on every request. A missing or
    /// unknown value fails closed.
    static func from(_ raw: String?) -> ChatGrant { raw.flatMap(ChatGrant.init(rawValue:)) ?? .off }
    var canRead: Bool { self != .off }
    var canSend: Bool { self == .send }
    var explanation: String? {
        switch self {
        case .send: return nil
        case .read: return "Point Guard chat is read-only on this phone. Sending needs Agents and terminals: Control and Workspace management. Change this device’s grants on a computer in your mesh."
        case .off: return "Point Guard chat needs Agents and terminals: View or Control. Change this device’s grants on a computer in your mesh."
        }
    }
}

// A serial utility queue keeps encoding/file IO away from keyboard and rendering.
// Coalescing replaces older pending values; serial execution prevents stale writes.
final class CoalescedWriter: @unchecked Sendable {
    private let queue: DispatchQueue
    private let delay: TimeInterval
    private var pending: [String: @Sendable () -> Void] = [:]
    init(queue: DispatchQueue = DispatchQueue(label: "pi.mobile.persistence", qos: .utility), delay: TimeInterval = 0.25) {
        self.queue = queue; self.delay = delay
    }
    func schedule(key: String, work: @escaping @Sendable () -> Void) {
        queue.async {
            let alreadyScheduled = self.pending[key] != nil
            self.pending[key] = work
            if !alreadyScheduled {
                self.queue.asyncAfter(deadline: .now() + self.delay) { self.pending.removeValue(forKey: key)?() }
            }
        }
    }
    func flush(completion: @escaping @Sendable () -> Void = {}) {
        queue.async {
            let work = self.pending; self.pending.removeAll()
            for action in work.values { action() }
            completion()
        }
    }
    func writeAndConfirm(_ work: @escaping @Sendable () throws -> Void) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            queue.async {
                // Drain older coalesced values before the confirmed write. Their
                // delayed callbacks then find no stale value to overwrite it.
                let older = self.pending; self.pending.removeAll()
                for action in older.values { action() }
                do { try work(); continuation.resume() }
                catch { continuation.resume(throwing: error) }
            }
        }
    }
}
nonisolated struct MobileError: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}
enum IncomingRecord: Sendable {
    case snapshot(Snapshot, [TranscriptRow])
    case envelope(WireEnvelope)
    static func decode(_ data: Data) throws -> Self {
        struct Header: Decodable { let type: String }
        let decoder = JSONDecoder()
        if try decoder.decode(Header.self, from: data).type == "snapshot" {
            let state = try decoder.decode(Snapshot.self, from: data)
            return .snapshot(state, TranscriptRows.make(messages: state.messages, tools: state.tools))
        }
        return .envelope(try decoder.decode(WireEnvelope.self, from: data))
    }
}

