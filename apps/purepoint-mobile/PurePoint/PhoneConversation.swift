import Foundation
import Observation

/// What this phone may do with chat agents, from its Agents and terminals grant (the bridge's
/// `conversations: off|read|act`). The bridge enforces it; the app mirrors it.
enum PhoneConversationAccess: String, Sendable {
    case off, read, act

    init(_ permission: AgentTerminalPermission) {
        switch permission {
        case .control: self = .act
        case .view: self = .read
        case .off: self = .off
        }
    }
}

/// The pure rules of the iPhone's conversation client (CHAT-5.2), over the bridge relay's
/// protocol notes (`apps/purepoint-mobile/README.md`, Chat agents).
enum PhoneConversationRules {
    /// While a turn is starting or working, or a request awaits an answer.
    static let activePollNanoseconds: UInt64 = 1_000_000_000
    /// Otherwise, while the conversation is on screen.
    static let idlePollNanoseconds: UInt64 = 3_000_000_000
    /// The bridge's `conversation_attach` chunk and the phone's per-file bound.
    static let maxUploadBytes = AgentAttachment.maxBytes

    static func pollNanoseconds(_ snapshot: ConversationSnapshot?) -> UInt64 {
        guard let snapshot else { return activePollNanoseconds }
        let busy = snapshot.isRunning || snapshot.isStarting || !snapshot.requests.isEmpty
        return busy ? activePollNanoseconds : idlePollNanoseconds
    }

    /// A get or poll reply: a whole snapshot to hold, or the changes after a revision.
    enum Reply {
        case snapshot(ConversationSnapshot)
        case updates(agentId: String, revision: Int, events: [ConversationEvent])
    }

    static func reply(_ data: JSONValue) throws -> Reply {
        switch data["type"].text {
        case "conversation":
            return .snapshot(try data["snapshot"].decode(ConversationSnapshot.self))
        case "conversation_updates":
            struct Updates: Decodable {
                let agent_id: String
                let revision: Int
                let events: [ConversationEvent]
            }
            let updates = try data.decode(Updates.self)
            return .updates(agentId: updates.agent_id, revision: updates.revision, events: updates.events)
        default:
            throw AgentControlFailure(message: "The computer sent an unexpected conversation reply.")
        }
    }

    /// `held` after `reply`, with the shared reducer (CONV-023). Nil when changes arrive for a
    /// conversation this phone does not hold, so it asks for a snapshot again.
    static func fold(
        _ held: ConversationSnapshot?, _ reply: Reply, agentId: String,
        nowMs: Int64 = ConversationSnapshot.nowMs()
    ) -> ConversationSnapshot? {
        switch reply {
        case .snapshot(var snapshot):
            guard snapshot.agentId == agentId else { return held }
            snapshot.retainHistory(from: held)
            return snapshot
        case .updates(let id, let revision, let events):
            guard id == agentId, var snapshot = held else { return held }
            for event in events { snapshot.apply(event, nowMs: nowMs) }
            snapshot.revision = revision
            return snapshot
        }
    }

    /// The request ids still worth showing as being answered: only those still pending.
    static func answering(_ answering: Set<String>, in snapshot: ConversationSnapshot?) -> Set<String> {
        answering.intersection(Set(snapshot?.requests.map(\.id) ?? []))
    }

    /// An `Encodable` as the plain JSON object the bridge request takes.
    static func object<T: Encodable>(_ value: T) throws -> Any {
        try JSONSerialization.jsonObject(with: JSONEncoder().encode(value), options: [.fragmentsAllowed])
    }

    /// The `conversation_send` payload: text, and attachments and mentions only when there are
    /// any, so a daemon that takes text alone still reads it.
    static func sendFields(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]
    ) throws -> [String: Any] {
        var fields: [String: Any] = ["text": text]
        if !attachments.isEmpty { fields["attachments"] = try object(attachments) }
        if !mentions.isEmpty { fields["mentions"] = try object(mentions) }
        return fields
    }

    /// The media type the daemon is told for an uploaded file, from its name.
    static func mime(forName name: String) -> String {
        switch URL(fileURLWithPath: name).pathExtension.lowercased() {
        case "png": return "image/png"
        case "jpg", "jpeg": return "image/jpeg"
        case "gif": return "image/gif"
        case "webp": return "image/webp"
        case "heic": return "image/heic"
        case "pdf": return "application/pdf"
        case "txt", "md", "log": return "text/plain"
        case "json": return "application/json"
        default: return "application/octet-stream"
        }
    }
}

/// One chat agent's conversation on the iPhone, read and driven through the Point Guard
/// bridge's conversation relay (CHAT-5.1). The shared chat views drive it through
/// `AgentConversationControls`, the same as `AgentConversation` on macOS and iPad.
///
/// It polls (CONV-016): `conversation_get` once, then `conversation_poll` with the revision it
/// holds, every second while the agent works or waits for an answer and every three seconds
/// otherwise, and at once after any action. It stops in the background.
@MainActor
@Observable
final class PhoneConversation: AgentConversationControls {
    typealias Request = @MainActor (String, [String: Any]) async throws -> JSONValue
    typealias Sleep = @Sendable (UInt64) async throws -> Void

    let scope: AgentScope
    private(set) var snapshot: ConversationSnapshot?
    /// The last action's failure, else why the conversation could not be read.
    var error: String? { actionFailure ?? readFailure }
    private(set) var actionFailure: String?
    private(set) var readFailure: String?
    var draft: String {
        didSet { if draft != oldValue { onDraftChange(draft) } }
    }
    private(set) var answering: Set<String> = []
    private(set) var access: PhoneConversationAccess
    var canAct: Bool { access == .act }

    @ObservationIgnored private let request: Request
    @ObservationIgnored private let sleep: Sleep
    @ObservationIgnored private let onDraftChange: (String) -> Void
    @ObservationIgnored private var pollTask: Task<Void, Never>?
    /// Bumped on every restart and stop; a reply to an older poll is dropped.
    @ObservationIgnored private var pollToken = 0
    @ObservationIgnored private var foreground = true
    @ObservationIgnored private var running = false
    @ObservationIgnored private var files: [ConversationFileEntry]?

    init(
        scope: AgentScope, access: PhoneConversationAccess, draft: String = "", request: @escaping Request,
        sleep: @escaping Sleep = { try await Task.sleep(nanoseconds: $0) },
        onDraftChange: @escaping (String) -> Void = { _ in }
    ) {
        self.scope = scope
        self.access = access
        self.draft = draft
        self.request = request
        self.sleep = sleep
        self.onDraftChange = onDraftChange
    }

    var items: [ConversationItem] { snapshot?.items ?? [] }
    var requests: [ConversationRequest] { snapshot?.requests ?? [] }
    var isRunning: Bool { snapshot?.isRunning ?? false }
    var isStarting: Bool { snapshot?.isStarting ?? false }

    // MARK: - Polling

    /// Follow the conversation while it is on screen.
    func start() {
        running = true
        restartPolling()
    }

    func stop() {
        running = false
        pollToken += 1
        pollTask?.cancel()
        pollTask = nil
    }

    /// Polling stops in the background and resumes, at once, in the foreground.
    func setForeground(_ value: Bool) {
        guard foreground != value else { return }
        foreground = value
        restartPolling()
    }

    /// The grant changed. Off stops everything; the host closes the screen as for terminals.
    func setAccess(_ value: PhoneConversationAccess) {
        guard access != value else { return }
        access = value
        if value == .off {
            stop()
            snapshot = nil
            answering = []
            files = nil
        } else {
            restartPolling()
        }
    }

    /// Ask again now (after an action, or from the screen).
    func refresh() { restartPolling() }

    private func restartPolling() {
        pollToken += 1
        pollTask?.cancel()
        pollTask = nil
        guard running, foreground, access != .off else { return }
        let token = pollToken
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, token == self.pollToken else { return }
                await self.pollOnce(token: token)
                guard token == self.pollToken else { return }
                let interval = PhoneConversationRules.pollNanoseconds(self.snapshot)
                do { try await self.sleep(interval) } catch { return }
            }
        }
    }

    /// One get or poll, applied only if no restart or stop came in between.
    func pollOnce(token: Int? = nil) async {
        let token = token ?? pollToken
        guard token == pollToken, access != .off else { return }
        var fields: [String: Any] = ["machine": scope.machine, "agent_id": scope.agent]
        let op: String
        if let snapshot {
            op = "conversation_poll"
            fields["after_revision"] = snapshot.revision
        } else {
            op = "conversation_get"
        }
        do {
            let reply = try PhoneConversationRules.reply(try await request(op, fields))
            guard token == pollToken, access != .off else { return }
            let next = PhoneConversationRules.fold(snapshot, reply, agentId: scope.agent)
            if let next {
                if next != snapshot { snapshot = next }
                answering = PhoneConversationRules.answering(answering, in: next)
                readFailure = nil
            } else {
                snapshot = nil
            }
        } catch {
            guard token == pollToken else { return }
            readFailure = error.localizedDescription
        }
    }

    func loadOlder(before cursor: String) async -> Bool {
        guard access != .off, snapshot?.historyCursor == cursor else { return false }
        let token = pollToken
        let fields: [String: Any] = [
            "machine": scope.machine, "agent_id": scope.agent,
            "limit": 200, "before_item_id": cursor,
        ]
        guard let reply = try? PhoneConversationRules.reply(await request("conversation_get", fields)),
            case .snapshot(let page) = reply, token == pollToken, access != .off, !Task.isCancelled,
            var current = snapshot
        else { return false }
        let count = current.items.count
        guard current.prependHistory(page, before: cursor) else { return false }
        snapshot = current
        return current.items.count > count
    }

    func fetchAttachment(itemId: String, index: Int) async -> Data? {
        await AgentChatAttachmentPreview.download { offset in
            guard access != .off,
                let reply = try? await request("conversation_attachment_read", [
                    "machine": scope.machine, "agent_id": scope.agent,
                    "item_id": itemId, "attachment_index": index, "offset": offset,
                ]),
                access != .off, reply["type"].text == "conversation_attachment_data"
            else { return nil }
            return try? reply.decode(AgentChatAttachmentChunk.self)
        }
    }

    // MARK: - Actions (AgentConversationControls)

    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard canAct, !text.isEmpty || !attachments.isEmpty else { return false }
        let fields: [String: Any]
        do { fields = try PhoneConversationRules.sendFields(text: text, attachments: attachments, mentions: mentions) } catch {
            actionFailure = error.localizedDescription
            return false
        }
        guard let response = await requestAction("conversation_send", fields) else { return false }
        guard response["type"].text == "conversation_sent", response["agent_id"].text == scope.agent else {
            actionFailure = "The computer sent an unexpected conversation reply."
            return false
        }
        return true
    }

    func interrupt() { perform("conversation_interrupt", [:]) }

    func respond(to request: ConversationRequest, decision: ConversationDecision) {
        guard canAct else { return }
        let decisionObject: Any
        do { decisionObject = try PhoneConversationRules.object(decision) } catch {
            actionFailure = error.localizedDescription
            return
        }
        let id = request.id
        answering.insert(id)
        perform("conversation_respond", ["request_id": id, "decision": decisionObject]) { [weak self] in
            self?.answering.remove(id)
        }
    }

    func setModel(_ model: String) { perform("conversation_set_model", ["model": model]) }
    func setMode(_ mode: String) { perform("conversation_set_mode", ["mode": mode]) }
    func sendNow(queuedId: String) { perform("conversation_steer", ["queued_id": queuedId]) }
    func unqueue(queuedId: String) { perform("conversation_unqueue", ["queued_id": queuedId]) }
    func compact() { perform("conversation_compact", [:]) }
    func retry() { perform("conversation_retry", [:]) }

    /// Uploads one file to the agent's machine in `conversation_attach` chunks; the returned
    /// path goes in `send(text:attachments:mentions:)`.
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment {
        guard canAct else { throw AgentControlFailure(message: "Chat agents are read-only on this iPhone.") }
        guard data.count <= PhoneConversationRules.maxUploadBytes else {
            throw AgentControlFailure(message: "\(name) is larger than 20 MB.")
        }
        let file = AgentAttachment(name: AgentAttachment.fittedName(name), data: data)
        let uploadId = UUID().uuidString.lowercased()
        var path: String?
        for chunk in file.chunks {
            guard canAct else { throw AgentControlFailure(message: "Chat agents are read-only on this iPhone.") }
            let reply = try await request(
                "conversation_attach",
                [
                    "machine": scope.machine, "agentId": scope.agent, "uploadId": uploadId, "name": file.name,
                    "offset": chunk.offset, "data": chunk.data.base64EncodedString(), "done": chunk.done,
                ]
            ).decode(AgentAttachReply.self)
            guard canAct else { throw AgentControlFailure(message: "Chat agents are read-only on this iPhone.") }
            path = reply.path
        }
        guard let path else { throw AgentControlFailure(message: "The agent's machine did not accept \(name).") }
        return ConversationAttachment(path: path, mime: mime, name: file.name)
    }

    /// The agent's files from the bridge's read-only index (`conversation_files`), loaded once.
    /// Empty when the bridge has none (an older bridge), which hides the `@` menu.
    func listFiles() async -> [ConversationFileEntry] {
        guard access != .off else { return [] }
        if let files { return files }
        do {
            let reply = try await request("conversation_files", ["machine": scope.machine, "agent_id": scope.agent])
            guard access != .off, reply["type"].text == "conversation_files" else { return [] }
            let loaded = reply["files"].strings.map { ConversationFileEntry(relativePath: $0) }
            files = loaded
            return loaded
        } catch {
            return []
        }
    }

    /// The bridge relays no saved prompts, so the iPhone's `/` menu lists the agent's own
    /// commands only.
    func listSavedPrompts() async -> [ConversationSavedPrompt] { [] }

    private func perform(_ op: String, _ payload: [String: Any], onFailure: (@MainActor () -> Void)? = nil) {
        guard canAct else {
            onFailure?()
            return
        }
        Task { [weak self] in
            guard let self else { return }
            if await self.requestAction(op, payload) == nil { onFailure?() }
        }
    }

    private func requestAction(_ op: String, _ payload: [String: Any]) async -> JSONValue? {
        guard canAct else { return nil }
        var fields = payload
        fields["machine"] = scope.machine
        fields["agent_id"] = scope.agent
        defer { refresh() }
        do {
            let response = try await request(op, fields)
            actionFailure = nil
            return response
        } catch {
            actionFailure = error.localizedDescription
            return nil
        }
    }
}
