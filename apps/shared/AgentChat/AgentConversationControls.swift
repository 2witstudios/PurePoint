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
    var draft: String { get set }
    /// Requests being answered, so their buttons disable until the agent confirms.
    var answering: Set<String> { get }
    /// False when this device may only read the conversation (an iPhone with View only):
    /// the composer and approval buttons are hidden.
    var canAct: Bool { get }

    /// True after the host acknowledges the submission. The composer owns the draft.
    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool
    func interrupt()
    func respond(to request: ConversationRequest, decision: ConversationDecision)
    func setModel(_ model: String)
    func setMode(_ mode: String)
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
}
