import Foundation

// Metadata contains no device principal, bearer credential or certificate pin.
struct SavedMachine: Codable, Identifiable, Equatable, Sendable {
    var id: String // verified hostId; legacy endpoint is provisional until verified
    var endpoint: String
    var name: String
    let stateKey: String // retained through re-pair/address changes, including legacy drafts
    // Display-only host description from the pinned `/pair/verify` response. Stored raw and
    // re-validated on read, so an unknown kind from a newer app never invalidates the list.
    var hostKind: String? = nil
    var hostLabel: String? = nil
    var host: HostIdentity { HostIdentity(kind: HostIdentity.kind(hostKind), label: HostIdentity.label(hostLabel)) }
    static func normalizedName(_ name: String) -> String {
        String(name.filter { !$0.isNewline && !$0.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }) }
            .trimmingCharacters(in: .whitespacesAndNewlines).prefix(60))
    }
}
struct MachineRegistry: Codable, Sendable {
    var version = 1
    var machines: [SavedMachine] = []
    var selectedId: String?
    var valid: Bool {
        version == 1 && Set(machines.map(\.id)).count == machines.count && Set(machines.map(\.stateKey)).count == machines.count &&
        machines.allSatisfy { !$0.name.isEmpty && $0.name.count <= 60 && !$0.stateKey.isEmpty && ConnectionAddress.url($0.endpoint) != nil && (UUID(uuidString: $0.id) != nil || $0.id == "legacy:" + $0.endpoint) } &&
        (selectedId == nil ? machines.isEmpty : machines.contains { $0.id == selectedId })
    }
    var selected: SavedMachine? { machines.first { $0.id == selectedId } }
    static func migrate(endpoint: String) -> Self {
        guard !endpoint.isEmpty else { return Self() }
        let machine = SavedMachine(id: "legacy:" + endpoint, endpoint: endpoint, name: defaultName(endpoint), stateKey: endpoint)
        return Self(machines: [machine], selectedId: machine.id)
    }
    static func defaultName(_ endpoint: String) -> String { String((URL(string: endpoint)?.host ?? "Computer").prefix(60)) }
    mutating func remember(hostId: String, endpoint: String) -> SavedMachine {
        // A verified identity supersedes a provisional legacy entry at this address.
        let existing = machines.first { $0.id == hostId } ?? machines.first { $0.id == "legacy:" + endpoint }
        var machine = SavedMachine(id: hostId, endpoint: endpoint, name: existing?.name ?? Self.defaultName(endpoint), stateKey: existing?.stateKey ?? hostId)
        machine.hostKind = existing?.hostKind; machine.hostLabel = existing?.hostLabel
        machines.removeAll { $0.id == hostId || $0.id == "legacy:" + endpoint }
        machines.append(machine)
        selectedId = machine.id
        return machine
    }
    /// Records the verified host's display description, keyed only by hostId. Absent fields
    /// (older bridges) change nothing. The label becomes the name until the user renames it.
    mutating func describe(hostId: String, as identity: HostIdentity) -> Bool {
        guard let index = machines.firstIndex(where: { $0.id == hostId }) else { return false }
        var machine = machines[index]
        if let kind = identity.kind { machine.hostKind = kind.rawValue }
        if let label = identity.label {
            if machine.name == Self.defaultName(machine.endpoint) || machine.name == machine.hostLabel { machine.name = String(label.prefix(60)) }
            machine.hostLabel = label
        }
        guard machine != machines[index] else { return false }
        machines[index] = machine
        return true
    }
}

/// What a computer says about itself after its pin and this phone's credential verify.
/// Display only: identity is the hostId, pin and credential, never these fields.
enum HostKind: String, Sendable { case mac, linux }
struct HostIdentity: Equatable, Sendable {
    var kind: HostKind? = nil
    var label: String? = nil
    static func kind(_ raw: String?) -> HostKind? { raw.flatMap { HostKind(rawValue: $0) } }
    /// A short hostname: 1-63 ASCII letters, digits or hyphens.
    static func label(_ raw: String?) -> String? {
        guard let raw, (1...63).contains(raw.utf8.count),
              raw.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 }) else { return nil }
        return raw
    }
    /// Unknown kinds, invalid labels and non-string values are treated as absent.
    static func fromVerify(_ data: Data) -> HostIdentity {
        guard data.count <= 64 * 1024, let body = try? JSONDecoder().decode(JSONValue.self, from: data) else { return HostIdentity() }
        return HostIdentity(kind: kind(body["hostKind"].text), label: label(body["hostLabel"].text))
    }
}
enum HostCopy {
    static func symbol(_ kind: HostKind?) -> String { kind == .linux ? "server.rack" : "desktopcomputer" }
    /// How to create a new pairing code on this computer. Bridges without `hostKind` are Mac
    /// bridges, but a first connection may fail before any description arrives, so stay neutral.
    static func repairHint(kind: HostKind?, label: String?) -> String {
        switch kind {
        case .some(.linux): return "Run `pu phone pair` on \(label ?? "that computer"), then scan or paste the new code."
        case .some(.mac): return "In PurePoint on your Mac, open Devices and choose Add device, then scan the new QR code."
        case .none: return "Create a new pairing code on that computer (Devices › Add device on a Mac, or `pu phone pair` on Linux), then pair again."
        }
    }
}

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
/// Where enrollment text came from. Both sources end in `PairingCode.parse`.
enum PairingSource: Sendable { case scanned, pasted }
enum PairingInputFailure: Error, Equatable, Sendable {
    case oversized, missingPrefix, invalid
    var message: String {
        switch self {
        case .oversized, .missingPrefix: return "Paste the whole code that starts with purepoint-pair:, as printed by `pu phone pair --text`."
        case .invalid: return "This code is expired, already used or unsupported. Create a new pairing code and try again."
        }
    }
}
struct PairingCode: Decodable, Sendable {
    static let pastePrefix = "purepoint-pair:"
    static let maxPasteBytes = 4096
    /// The single enrollment entry point. A paste is the QR JSON behind an exact prefix;
    /// only surrounding whitespace is trimmed. Both then get the same pin, expiry and
    /// endpoint address-rule checks.
    static func read(_ input: String, from source: PairingSource, now: Date = Date()) -> Result<PairingCode, PairingInputFailure> {
        let json: String
        switch source {
        case .scanned: json = input
        case .pasted:
            guard input.utf8.count <= maxPasteBytes else { return .failure(.oversized) }
            let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
            guard trimmed.utf8.starts(with: pastePrefix.utf8) else { return .failure(.missingPrefix) }
            json = String(decoding: trimmed.utf8.dropFirst(pastePrefix.utf8.count), as: UTF8.self)
            guard json.utf8.first == UInt8(ascii: "{") else { return .failure(.invalid) }
        }
        guard let code = parse(json, now: now) else { return .failure(.invalid) }
        return .success(code)
    }
    let type: String
    let version: Int
    let endpoint: String
    let hostId: String
    let certificateSHA256: String
    let enrollmentToken: String
    let expiresAt: Int64
    /// Every address of this host, ordered `.local` name, LAN IPs, then tailnet (LANP-3). Older
    /// codes carry only `endpoint`; `endpoint` is always one of these when both are present.
    var endpoints: [String]? = nil
    var allEndpoints: [String] { endpoints ?? [endpoint] }
    static func parse(_ text: String, now: Date = Date()) -> PairingCode? {
        let milliseconds = Int64(now.timeIntervalSince1970 * 1000)
        guard text.utf8.count <= 8192,
              let code = try? JSONDecoder().decode(Self.self, from: Data(text.utf8)),
              code.type == "pi-mobile-pairing", code.version == 1,
              ConnectionAddress.url(code.endpoint)?.scheme == "wss", UUID(uuidString: code.hostId) != nil,
              ConnectionAddress.validEndpoints(code.allEndpoints, including: code.endpoint),
              code.expiresAt > milliseconds, code.expiresAt <= milliseconds + 300000,
              code.certificateSHA256.count == 64, code.certificateSHA256.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
              code.enrollmentToken.utf8.count == 43, code.enrollmentToken.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95 }) else { return nil }
        return code
    }
}
struct ReconnectBudget {
    private(set) var attempts = 0
    mutating func reset() { attempts = 0 }
    mutating func nextDelay() -> UInt64? {
        guard attempts < 5 else { return nil }
        defer { attempts += 1 }
        return UInt64(1 << attempts)
    }
}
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
enum JSONValue: Codable, Sendable {
    case object([String: JSONValue]), array([JSONValue]), string(String), number(Double), bool(Bool), null
    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let value = try? c.decode(Bool.self) { self = .bool(value) }
        else if let value = try? c.decode(String.self) { self = .string(value) }
        else if let value = try? c.decode(Double.self) { self = .number(value) }
        else if let value = try? c.decode([String: JSONValue].self) { self = .object(value) }
        else { self = .array(try c.decode([JSONValue].self)) }
    }
    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self { case .null: try c.encodeNil(); case .object(let x): try c.encode(x); case .array(let x): try c.encode(x); case .string(let x): try c.encode(x); case .number(let x): try c.encode(x); case .bool(let x): try c.encode(x) }
    }
    subscript(_ key: String) -> JSONValue { if case .object(let x) = self { return x[key] ?? .null }; return .null }
    var text: String? { if case .string(let x) = self { return x }; return nil }
    var strings: [String] { if case .array(let x) = self { return x.compactMap(\.text) }; return [] }
    func decode<T: Decodable>(_ type: T.Type) throws -> T { try JSONDecoder().decode(type, from: JSONEncoder().encode(self)) }
}
struct WireEnvelope: Decodable, Sendable { let type: String; var id: String?; var ok: Bool?; var data: JSONValue?; var error: String?; var text: String?; var streamId: String?; var cols: Int?; var rows: Int?; var reason: String?; var terminals: String?; var workspaceManagement: Bool?; var machineHomes: [String: String]?; var workspace: JSONValue?; var chat: String?; var seq: Int?; var width: Double?; var height: Double?; var tab: JSONValue?; var code: String?; var message: String? }
/// Point Guard chat access the host derives from this phone's grants: View or Control reads,
/// Control with Workspace management sends. The bridge enforces it; the app mirrors it.
enum ChatGrant: String, Sendable {
    case off, read, send
    /// A missing value means an older bridge that predates chat gating, which allowed full chat, so the
    /// UI stays as it was. This only shapes the UI: the bridge enforces chat access on every request.
    /// Unknown values fail closed.
    static func from(_ raw: String?) -> ChatGrant { raw.map { ChatGrant(rawValue: $0) ?? .off } ?? .send }
    var canRead: Bool { self != .off }
    var canSend: Bool { self == .send }
    var explanation: String? {
        switch self {
        case .send: return nil
        case .read: return "Point Guard chat is read-only on this phone. Sending needs Agents and terminals: Control and Workspace management. Change this on the computer you paired with."
        case .off: return "Point Guard chat needs Agents and terminals: View or Control. Change this on the computer you paired with."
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

// Fleet inventory has up to eight batches of four machines. Each batch can
// spend 5s on health, 5s on agents and 5s on parallel project/worktree reads.
// Allow 30s beyond that 120s schedule for projection and transport. Prompt
// delivery and workspace spawn independently permit360s dispatch plus overhead.
// Scoped workspace preflight can spend up to 25s verifying the target and catalog.
// Short mutations allow 65s at dispatch; read-only workspace calls retain 35s.
enum MobileRPCTiming {
    static func timeoutNanoseconds(for operation: String) -> UInt64 {
        switch operation {
        case "agents": return 150_000_000_000
        case "agent.prompt": return 390_000_000_000
        case "workspace.spawn": return 440_000_000_000
        case "workspace.terminal": return 145_000_000_000
        case "workspace.selectTab": return 50_000_000_000
        case "workspace.createWorktree": return 100_000_000_000
        case "workspace.rename": return 100_000_000_000
        case "workspace.stop": return 100_000_000_000
        case "workspace.removeProject": return 100_000_000_000
        case "workspace.removeWorktreeLocal": return 100_000_000_000
        case "workspace.reorderProjects": return 100_000_000_000
        default: return 35_000_000_000
        }
    }
}
