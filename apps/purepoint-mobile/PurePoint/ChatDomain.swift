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
        case .read: return "Point Guard chat is read-only on this phone. Sending needs Agents and terminals: Control and Workspace management. Change this device’s grants on a machine in your mesh."
        case .off: return "Point Guard chat needs Agents and terminals: View or Control. Change this device’s grants on a machine in your mesh."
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

