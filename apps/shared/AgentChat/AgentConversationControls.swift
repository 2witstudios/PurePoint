import Foundation

// What the shared chat views (header, approvals, plan, composer) drive, whoever holds the
// conversation: `AgentConversation` on macOS and iPad (daemon IPC), `PhoneConversation` on
// iPhone (the Point Guard bridge relay). The action names are CHAT-2.5's `AgentConversation`
// methods; a host hides any control the snapshot's capabilities do not report (CONV-005).

/// A file already uploaded to the agent's machine, sent with a message. Encodes as the
/// daemon's `Attachment` (`{path, mime}`); `name` is for the composer's chip only.
nonisolated struct ConversationAttachment: Codable, Equatable, Sendable {
    var path: String
    /// Its media type, such as `image/png`.
    var mime: String
    var name: String

    private enum CodingKeys: String, CodingKey { case path, mime }

    init(path: String, mime: String, name: String) {
        self.path = path
        self.mime = mime
        self.name = name
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let path = try c.decode(String.self, forKey: .path)
        self.init(path: path, mime: try c.decode(String.self, forKey: .mime),
                  name: (path as NSString).lastPathComponent)
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(path, forKey: .path)
        try c.encode(mime, forKey: .mime)
    }
}

/// A file the person named with `@`, relative to the agent's working folder.
nonisolated struct ConversationMention: Codable, Equatable, Sendable {
    var path: String
}

/// One row of the composer's `@` menu.
nonisolated struct ConversationFileEntry: Equatable, Sendable, Identifiable {
    /// Relative to the agent's working folder; what a mention sends.
    var relativePath: String
    var id: String { relativePath }
    var name: String { relativePath.split(separator: "/").last.map(String.init) ?? relativePath }
    /// The folder part, shown dimmed; empty at the top level.
    var directory: String {
        guard let slash = relativePath.lastIndex(of: "/") else { return "" }
        return String(relativePath[..<slash])
    }
}

/// A PurePoint saved prompt for the composer's `/` menu.
nonisolated struct ConversationSavedPrompt: Equatable, Sendable, Identifiable {
    var name: String
    var description: String
    var body: String
    var file: String
    var id: String { name }
}

@MainActor
protocol AgentConversationControls: AnyObject {
    var snapshot: ConversationSnapshot? { get }
    /// Why the conversation cannot be shown or the last action failed.
    var error: String? { get }
    var steeringFeedback: String? { get }
    var draft: String { get set }
    /// Requests being answered, so their buttons disable until the agent confirms.
    var answering: Set<String> { get }
    /// False when this device may only read the conversation (an iPhone with View only):
    /// the composer and approval buttons are hidden.
    var canAct: Bool { get }

    /// True after the host acknowledges the submission. The composer owns the draft.
    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool
    func queueNextTurn(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool
    func steer(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String
    ) async -> Bool
    func interrupt()
    func respond(to request: ConversationRequest, decision: ConversationDecision)
    func setModel(_ model: String)
    /// True when the agent took the mode; false, with `error` saying why, when it refused
    /// (Codex refuses during its turn).
    func setMode(_ mode: String) async -> Bool
    /// Change the reasoning effort (`capabilities.setEffort`); one of `session.efforts`.
    func setEffort(_ effort: String)
    /// Change one of `session.settings`: a choice ID, or `"true"`/`"false"` for a toggle.
    func setSetting(_ settingId: String, value: String)
    /// Do or ask something of the session (`ConversationAction.isOffered(by:)`). Nil when it
    /// failed; `error` then says why.
    func perform(_ action: ConversationAction) async -> ConversationActionResult?
    /// Hand a queued message to the running turn now (`capabilities.steer`).
    func sendNow(queuedId: String)
    func unqueue(queuedId: String)
    func compact()
    /// Resend the last failed turn's message.
    func retry()

    /// Upload one file to the agent's machine for `send(text:attachments:mentions:)`.
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment
    /// Files for the `@` menu; empty hides it.
    func listFiles() async -> [ConversationFileEntry]
    /// Saved prompts for the `/` menu; empty when the host has none.
    func listSavedPrompts() async -> [ConversationSavedPrompt]
    /// What Review… lists (Codex); nil offers only Uncommitted changes and Custom instructions.
    func reviewSource() async -> AgentChatReviewSource?
}

extension AgentConversationControls {
    func reviewSource() async -> AgentChatReviewSource? { nil }
}

extension ConversationSnapshot {
    nonisolated var nativeFollowUpTurnId: String? {
        guard capabilities.nativeFollowUp, isRunning else { return nil }
        return turn?.id
    }

    nonisolated var steeringActionLabel: String? {
        guard capabilities.steer, isRunning else { return nil }
        switch thread.driver {
        case "claude": return "Interrupt and send next"
        case "codex": return "Steer current turn"
        default: return nil
        }
    }

    nonisolated var historyCursor: String? { omittedItems > 0 ? items.first?.id : nil }

    /// Update history only. State such as the revision and pending requests belongs to the live feed.
    @discardableResult
    nonisolated mutating func prependHistory(_ page: ConversationSnapshot, before cursor: String) -> Bool {
        guard page.agentId == agentId, page.thread.nativeSessionId == thread.nativeSessionId,
            historyCursor == cursor, page.omittedItems <= omittedItems else { return false }
        let currentIDs = Set(items.map(\.id))
        var inserted = Set<String>()
        let older = page.items.prefix { !currentIDs.contains($0.id) }.filter { inserted.insert($0.id).inserted }
        guard !older.isEmpty || page.omittedItems < omittedItems else { return false }
        items.insert(contentsOf: older, at: 0)
        omittedItems = page.omittedItems
        return true
    }

    /// Let go of loaded history older than the newest `limit` items: they count as omitted
    /// again and page back in through `historyCursor` (PERF-NAV-7).
    @discardableResult
    nonisolated mutating func trimHistory(keepingNewest limit: Int) -> Bool {
        let excess = items.count - max(0, limit)
        guard excess > 0 else { return false }
        items.removeFirst(excess)
        omittedItems += excess
        return true
    }

    /// Keep the loaded prefix when a reconnect sends a new window with a shared boundary.
    nonisolated mutating func retainHistory(from previous: ConversationSnapshot?) {
        guard let previous, previous.agentId == agentId, previous.thread.nativeSessionId == thread.nativeSessionId,
            omittedItems > 0, let first = items.first,
            let boundary = previous.items.firstIndex(where: { $0.id == first.id })
        else { return }
        let currentIDs = Set(items.map(\.id))
        let prefix = previous.items[..<boundary].filter { !currentIDs.contains($0.id) }
        items.insert(contentsOf: prefix, at: 0)
        omittedItems = max(0, omittedItems - prefix.count)
    }
}

nonisolated struct AgentChatAttachmentChunk: Decodable, Sendable {
    let data: Data
    let done: Bool

    private enum CodingKeys: String, CodingKey {
        case data = "data_base64"
        case done
    }
}

/// Fetches the daemon's stored copy of a sent image by conversation item.
nonisolated enum AgentChatAttachmentPreview {
    static let chunkSize = 512 * 1024
    static let byteLimit = 64 * 1024 * 1024

    @MainActor
    static func load(
        item: ConversationItem, index: Int, fetch: (String, Int) async -> Data?
    ) async -> Data? {
        guard case .userMessage = item.body, item.attachments.indices.contains(index),
            item.attachments[index].mime.hasPrefix("image/")
        else { return nil }
        return await fetch(item.id, index)
    }

    @MainActor
    static func download(next: (Int) async -> AgentChatAttachmentChunk?) async -> Data? {
        var data = Data()
        while !Task.isCancelled {
            guard let chunk = await next(data.count), !Task.isCancelled,
                chunk.data.count <= min(chunkSize, byteLimit - data.count)
            else { return nil }
            data.append(chunk.data)
            if chunk.done { return data.isEmpty ? nil : data }
            guard !chunk.data.isEmpty else { return nil }
        }
        return nil
    }
}

/// The paired host declares the selected Point Guard conversation.
nonisolated struct PointGuardConversationSelection: Decodable, Equatable, Sendable {
    let kind: String
    let session: String?
    let sessions: [String]?
    let label: String?
    let cwd: String?
}
