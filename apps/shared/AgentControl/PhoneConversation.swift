import Foundation
import Observation

/// What this device may do with a chat agent, from its Agents and terminals grant on the agent's
/// machine. The machine enforces it; the app mirrors it.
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

/// The pure rules of the iPhone's conversation client (CHAT-5.2).
nonisolated enum PhoneConversationRules {
    /// The newest items read at first; older ones are asked for as the person scrolls back.
    static let itemLimit = 200
    static let maxUploadBytes = AgentAttachment.maxBytes
    /// Most files the `@` menu index holds, as the Mac's own index.
    static let maxFiles = 5000
    /// Folders and files the index skips, the same noise the Mac's file index skips.
    private static let skipped: Set<String> = [
        ".git", ".DS_Store", ".build", ".swiftpm", "xcuserdata", "DerivedData", "__pycache__", ".tsbuildinfo", "node_modules", "target",
    ]

    /// The request ids still worth showing as being answered: only those still pending.
    static func answering(_ answering: Set<String>, in snapshot: ConversationSnapshot?) -> Set<String> {
        answering.intersection(Set(snapshot?.requests.map(\.id) ?? []))
    }

    /// The files under `root` in a recursive listing of it, by their paths from it.
    static func files(_ entries: [FsEntryPayload], under root: String) -> [ConversationFileEntry] {
        func portable(_ path: String) -> String { path.replacingOccurrences(of: "\\", with: "/") }
        // A POSIX name may hold a backslash; only a Windows root says they separate folders.
        let windows = !root.hasPrefix("/")
        var prefix = windows ? portable(root) : root
        if !prefix.hasSuffix("/") { prefix += "/" }
        return Array(entries.lazy.compactMap { entry -> ConversationFileEntry? in
            guard !entry.isDir, !entry.ignored else { return nil }
            let path = windows ? portable(entry.path) : entry.path
            guard path.hasPrefix(prefix) else { return nil }
            let relative = String(path.dropFirst(prefix.count))
            guard !relative.isEmpty, !relative.split(separator: "/").contains(where: { skipped.contains(String($0)) }) else { return nil }
            return ConversationFileEntry(relativePath: relative)
        }.prefix(maxFiles))
    }

    /// The command that signs an agent in, run in a terminal on its machine.
    static func signInCommand(_ agentType: String) -> String? {
        KnownAgent.all[agentType]?.login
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

/// One chat agent's conversation on the iPhone, followed and driven through its machine's daemon.
/// The shared chat views drive it through `AgentConversationControls`, the same as
/// `AgentConversation` on macOS and iPad.
///
/// It subscribes while it is on screen and in the foreground: the newest items, then each change.
@MainActor
@Observable
final class PhoneConversation: AgentConversationControls {
    let scope: AgentScope
    private(set) var snapshot: ConversationSnapshot?
    /// The last action's failure, else why the conversation could not be read.
    var error: String? { actionFailure ?? readFailure }
    private(set) var actionFailure: String?
    private(set) var readFailure: String?
    private var lastSteeringReceipt: ConversationDelivery?
    var steeringFeedback: String? {
        canAct ? lastSteeringReceipt?.steeringStatus(in: snapshot) : nil
    }

    private enum SendMode: Equatable {
        case followUp
        case queueNext
        case steer
    }

    private struct Submission {
        let text: String
        let attachments: [ConversationAttachment]
        let mentions: [ConversationMention]
        let mode: SendMode
        let expectedSessionId: String

        func matches(_ attempted: Submission) -> Bool {
            text == attempted.text && attachments == attempted.attachments && mentions == attempted.mentions
                && mode == attempted.mode
                && (expectedSessionId == attempted.expectedSessionId || expectedSessionId.isEmpty)
        }
    }
    /// Sent without a receipt yet. Sending the same again asks after the same request, never a second.
    @ObservationIgnored private var pending: [(submission: Submission, requestId: String, turnId: String?)] = []
    var draft: String {
        didSet { if draft != oldValue { onDraftChange(draft) } }
    }
    private(set) var answering: Set<String> = []
    let triggers: AgentChatTriggers?
    private(set) var access: PhoneConversationAccess
    var canAct: Bool { access == .act }
    var signedIn: Bool? {
        guard healthFailedTurnId == authFailure(in: snapshot) else { return nil }
        return healthSignedIn
    }
    private var healthSignedIn: Bool?
    private var healthFailedTurnId: String?
    private var healthKnown = false

    private func authFailure(in snapshot: ConversationSnapshot?) -> String? {
        let turn = snapshot?.turn
        return turn?.status == "failed" && turn?.failure == "auth" ? turn?.id : nil
    }
    var canSignIn: Bool {
        canAct && healthKnown && !signingIn && projectRoot != nil && PhoneConversationRules.signInCommand(agentType) != nil
    }
    private var signingIn = false

    @ObservationIgnored private let client: DaemonClient
    /// Seconds the daemon has to answer a request.
    @ObservationIgnored private let replyLimit: Double
    @ObservationIgnored private let agentType: String
    @ObservationIgnored private let projectRoot: String?
    @ObservationIgnored private let cwd: String?
    @ObservationIgnored private let onDraftChange: (String) -> Void
    @ObservationIgnored private var subscription: DaemonConversationSubscription?
    /// Bumped whenever the subscription starts or stops; what an older one says is dropped.
    @ObservationIgnored private var epoch = 0
    @ObservationIgnored private var foreground = true
    @ObservationIgnored private var running = false
    @ObservationIgnored private var files: [ConversationFileEntry]?
    @ObservationIgnored private var historyTask: UUID?
    @ObservationIgnored private var healthTask: Task<Void, Never>?
    @ObservationIgnored private var sending = false

    init(
        scope: AgentScope, agent: ControlledAgent, access: PhoneConversationAccess, draft: String = "", client: DaemonClient,
        replyLimit: Double = 35,
        onDraftChange: @escaping (String) -> Void = { _ in }
    ) {
        self.scope = scope
        self.access = access
        self.draft = draft
        self.client = client
        self.replyLimit = replyLimit
        agentType = agent.agentType
        projectRoot = agent.projectRoot
        cwd = agent.cwd
        triggers = agent.projectRoot.map { root in
            let service = TriggerService(projectRoot: root) { try await Self.answer(client, replyLimit, $0) }
            return AgentChatTriggers(source: service.source(agentId: agent.id))
        }
        triggers?.show(agent.triggers)
        self.onDraftChange = onDraftChange
    }

    var items: [ConversationItem] { snapshot?.items ?? [] }
    var requests: [ConversationRequest] { snapshot?.requests ?? [] }
    var isRunning: Bool { snapshot?.isRunning ?? false }
    var isStarting: Bool { snapshot?.isStarting ?? false }

    // MARK: - Following

    /// Follow the conversation while it is on screen.
    func start() {
        running = true
        follow()
    }

    func stop() {
        running = false
        historyTask = nil
        follow()
    }

    /// Nothing is followed in the background; the foreground starts again from a fresh snapshot.
    func setForeground(_ value: Bool) {
        guard foreground != value else { return }
        foreground = value
        follow()
    }

    /// The grant changed. Off stops everything; the host closes the screen as for terminals.
    func setAccess(_ value: PhoneConversationAccess) {
        guard access != value else { return }
        access = value
        if value == .off {
            stop()
            triggers?.show(nil)
            snapshot = nil
            answering = []
            files = nil
            healthSignedIn = nil
            healthFailedTurnId = nil
            healthKnown = false
        } else if subscription == nil {
            follow()
        }
    }

    /// Reads it again from the start.
    func refresh() { follow() }

    private func follow() {
        epoch += 1
        healthTask?.cancel()
        healthTask = nil
        if let subscription { Task { await subscription.stop() } }
        subscription = nil
        guard running, foreground, access != .off else { return }
        let subscription = DaemonConversationSubscription(
            agentId: scope.agent, client: client, limit: PhoneConversationRules.itemLimit)
        self.subscription = subscription
        let epoch = epoch
        Task { [weak self] in
            await subscription.start(
                onSnapshot: { [weak self] snapshot in
                    guard let self, epoch == self.epoch else { return }
                    self.receive(snapshot)
                },
                onEvents: { [weak self] events, revision in
                    guard let self, epoch == self.epoch else { return }
                    self.receive(events, revision: revision)
                },
                onUnavailable: { [weak self] message in
                    guard let self, epoch == self.epoch else { return }
                    self.readFailure = message
                })
        }
        checkHealth()
    }

    /// A fresh snapshot, keeping older history already loaded.
    func receive(_ next: ConversationSnapshot) {
        guard next.agentId == scope.agent else { return }
        var next = next
        next.retainHistory(from: snapshot)
        show(next)
    }

    func receive(_ events: [ConversationEvent], revision: Int) {
        guard var next = snapshot else { return }
        next.apply(events: events)
        next.revision = revision
        show(next)
    }

    private func show(_ next: ConversationSnapshot) {
        let failed = authFailure(in: snapshot)
        snapshot = next
        answering = PhoneConversationRules.answering(answering, in: next)
        readFailure = nil
        // A turn that failed to sign in, or one that no longer does, says to look again.
        if authFailure(in: next) != failed { checkHealth() }
    }

    /// Whether the agent is signed in on its machine.
    private func checkHealth() {
        guard let projectRoot else { return }
        healthTask?.cancel()
        healthTask = Task { [weak self, client, replyLimit, agentType] in
            guard case let .agentHealthReport(agents)? = try? await Self.answer(client, replyLimit, .agentHealth(projectRoot: projectRoot)),
                  let self, !Task.isCancelled, self.access != .off
            else { return }
            self.healthSignedIn = agents.first { $0.agent == agentType }?.signedIn
            self.healthFailedTurnId = self.authFailure(in: self.snapshot)
            self.healthKnown = true
        }
    }

    // MARK: - Actions (AgentConversationControls)

    private var expectedSessionId: String { snapshot?.thread.nativeSessionId ?? "" }

    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        await submit(text, attachments, mentions, turnId: snapshot?.nativeFollowUpTurnId, mode: .followUp)
    }

    func queueNextTurn(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        await submit(text, attachments, mentions, turnId: nil, mode: .queueNext)
    }

    func steer(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String
    ) async -> Bool {
        await submit(text, attachments, mentions, turnId: expectedTurnId, mode: .steer)
    }

    private func submit(
        _ text: String, _ attachments: [ConversationAttachment], _ mentions: [ConversationMention], turnId: String?, mode: SendMode
    ) async -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard canAct, !sending, !text.isEmpty || !attachments.isEmpty else { return false }
        sending = true
        defer { sending = false }
        let submission = Submission(
            text: text, attachments: attachments, mentions: mentions, mode: mode, expectedSessionId: expectedSessionId)
        let sent = pending.first { $0.submission.matches(submission) }
            ?? (submission: submission, requestId: UUID().uuidString, turnId: turnId)
        if !pending.contains(where: { $0.requestId == sent.requestId }) { pending.append(sent) }
        let request: DaemonRequest
        if mode == .steer, let expected = sent.turnId {
            request = .conversationSubmitSteered(
                agentId: scope.agent, requestId: sent.requestId, text: text, attachments: attachments, mentions: mentions,
                expectedTurnId: expected, expectedSessionId: sent.submission.expectedSessionId)
        } else {
            request = .conversationSubmit(
                agentId: scope.agent, requestId: sent.requestId, text: text, attachments: attachments, mentions: mentions,
                followUpTurnId: sent.turnId, expectedSessionId: sent.submission.expectedSessionId)
        }
        do {
            let delivery = try receipt(try await ask(request))
            guard canAct else { return false }
            guard delivery.requestId == sent.requestId else { throw unexpected }
            pending.removeAll { $0.requestId == sent.requestId }
            accept(delivery, tracked: mode != .queueNext)
            return true
        } catch {
            if (error as? AgentControlFailure)?.code == "INVALID_STATE",
               error.localizedDescription == "This chat has switched sessions. Send again from the current session." {
                pending.removeAll { $0.requestId == sent.requestId }
            }
            if canAct { actionFailure = error.localizedDescription }
            return false
        }
    }

    func sendNow(queuedId: String) {
        guard canAct else { return }
        let request = DaemonRequest.conversationSteerTracked(
            agentId: scope.agent, queuedId: queuedId, expectedTurnId: snapshot?.turn?.id)
        Task { [weak self] in
            guard let self, self.canAct else { return }
            do {
                let delivery = try self.receipt(try await self.ask(request))
                guard self.canAct else { return }
                guard delivery.messageId == queuedId else { throw self.unexpected }
                self.accept(delivery, tracked: true)
            } catch {
                if self.canAct { self.actionFailure = error.localizedDescription }
            }
        }
    }

    private func receipt(_ reply: DaemonResponse) throws -> ConversationDelivery {
        guard case let .conversationReceipt(agent, delivery) = reply, agent == scope.agent else { throw unexpected }
        return delivery
    }

    private func accept(_ delivery: ConversationDelivery, tracked: Bool) {
        // A joined receipt can still receive a delivery failure in a later snapshot.
        let steered = delivery.steeringLabel != nil || delivery.steerOutcome == "joined_running_turn"
        lastSteeringReceipt = tracked && steered ? delivery : nil
        actionFailure = delivery.error
    }

    /// Starts the agent's own sign-in in a terminal on its machine, and names that terminal.
    func signIn() async -> String? {
        guard canSignIn, let projectRoot, let command = PhoneConversationRules.signInCommand(agentType) else { return nil }
        signingIn = true
        defer { signingIn = false }
        let request = DaemonRequest.spawn(
            projectRoot: projectRoot, prompt: "", agent: "terminal", root: true, command: command, mode: "terminal", bare: true)
        guard case let .spawnResult(_, agent, _)? = await act(request), canAct else { return nil }
        return agent
    }

    func loadOlder(before cursor: String) async -> Bool {
        guard access != .off, historyTask == nil, snapshot?.historyCursor == cursor else { return false }
        let task = UUID()
        historyTask = task
        defer { if historyTask == task { historyTask = nil } }
        guard case let .conversation(page)? = try? await answer(
            .conversationGet(agentId: scope.agent, limit: PhoneConversationRules.itemLimit, beforeItemId: cursor)),
            historyTask == task, access != .off, !Task.isCancelled, var current = snapshot
        else { return false }
        let count = current.items.count
        guard current.prependHistory(page, before: cursor) else { return false }
        snapshot = current
        return current.items.count > count
    }

    func fetchAttachment(itemId: String, index: Int) async -> Data? {
        guard access != .off,
            case let .conversationAttachmentData(data)? = try? await answer(
                .conversationAttachmentRead(agentId: scope.agent, itemId: itemId, attachmentIndex: index, offset: 0)),
            access != .off, !data.isEmpty
        else { return nil }
        return data
    }

    /// The question with a whole plan that the request `requestId` stands in for.
    func fetchPlan(requestId: String) async -> AgentChatPlanQuestion? {
        guard access != .off,
            case let .conversationPlan(asked)? = try? await answer(
                .conversationPlan(agentId: scope.agent, requestId: requestId)),
            access != .off
        else { return nil }
        return asked
    }

    func interrupt() { perform(.conversationInterrupt(agentId: scope.agent)) }

    func respond(to request: ConversationRequest, decision: ConversationDecision) {
        guard canAct else { return }
        let id = request.id
        answering.insert(id)
        perform(.conversationRespond(agentId: scope.agent, requestId: id, decision: decision)) { [weak self] in
            self?.answering.remove(id)
        }
    }

    func setModel(_ model: String) { perform(.conversationSetModel(agentId: scope.agent, model: model)) }
    func setMode(_ mode: String) async -> Bool {
        await act(.conversationSetMode(agentId: scope.agent, mode: mode)) != nil
    }
    func setEffort(_ effort: String) { perform(.conversationSetEffort(agentId: scope.agent, effort: effort)) }
    func setSetting(_ settingId: String, value: String) {
        perform(.conversationSetSetting(agentId: scope.agent, settingId: settingId, value: value))
    }
    func perform(_ action: ConversationAction) async -> ConversationActionResult? {
        guard let reply = await act(.conversationAction(agentId: scope.agent, action: action)) else { return nil }
        guard case let .conversationActionResult(agent, result) = reply, agent == scope.agent else {
            actionFailure = "PurePoint sent an unexpected answer to \(action.name)."
            return nil
        }
        return result
    }
    func unqueue(queuedId: String) { perform(.conversationUnqueue(agentId: scope.agent, queuedId: queuedId)) }
    func compact() { perform(.conversationCompact(agentId: scope.agent)) }
    func retry() { perform(.conversationRetry(agentId: scope.agent)) }

    /// Uploads one file to the agent's machine in chunks; the returned path goes in
    /// `send(text:attachments:mentions:)`.
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment {
        let readOnly = AgentControlFailure(message: "Chat agents are read-only on this iPhone.")
        guard canAct else { throw readOnly }
        guard data.count <= PhoneConversationRules.maxUploadBytes else {
            throw AgentControlFailure(message: "\(name) is larger than 20 MB.")
        }
        let file = AgentAttachment(name: AgentAttachment.fittedName(name), data: data)
        let client = client
        let path = try await ReplyDeadline.within(replyLimit) { try await file.upload(to: client, onReceive: $0.extend) }
        guard canAct else { throw readOnly }
        return ConversationAttachment(path: path, mime: mime, name: file.name)
    }

    /// What Review… lists, from the daemon; nil (Uncommitted changes and Custom instructions
    /// only) when it cannot say.
    func reviewSource() async -> AgentChatReviewSource? {
        guard canAct else { return nil }
        return await AgentChatReviewSource.resolve(
            nowMs: ConversationSnapshot.nowMs(),
            daemon: {
                guard case let .conversationReviewSources(reply)? = try? await answer(
                    .conversationReviewSources(agentId: scope.agent)) else { return nil }
                return reply
            },
            fallback: { nil })
    }

    /// What the agent may do with the apps on its machine, and which it uses now; nil when the
    /// machine doesn't tell this phone.
    func computer(after: String?) async throws -> ChatComputerAnswer? {
        guard case let .conversationComputer(reply) = try await answer(
            .conversationComputer(agentId: scope.agent, after: after)) else { return nil }
        return reply
    }

    /// The files in the agent's folder, read once. Empty when they can't be, which hides the `@` menu.
    func listFiles() async -> [ConversationFileEntry] {
        guard canAct, let cwd else { return [] }
        if let files { return files }
        guard case let .fsListResult(path, entries, _)? = try? await answer(.fsList(path: cwd, recursive: true)), canAct else { return [] }
        let loaded = await Task.detached { PhoneConversationRules.files(entries, under: path) }.value
        guard canAct else { return [] }
        files = loaded
        return loaded
    }

    /// The project's saved prompts with their text.
    func listSavedPrompts() async -> [ConversationSavedPrompt] {
        guard canAct, let projectRoot,
              case let .templateList(templates)? = try? await answer(.listTemplates(projectRoot: projectRoot))
        else { return [] }
        var prompts: [ConversationSavedPrompt] = []
        for template in templates {
            guard canAct else { return [] }
            guard case let .templateDetail(_, _, _, body, _, variables, _)? = try? await answer(
                .getTemplate(projectRoot: projectRoot, name: template.name)) else { continue }
            prompts.append(ConversationSavedPrompt(
                name: template.name, description: template.description, body: body, file: "\(template.name).md",
                variables: variables))
        }
        return prompts
    }

    // MARK: - Asking

    private var unexpected: AgentControlFailure { AgentControlFailure(message: "The machine sent an unexpected conversation reply.") }

    /// The daemon's answer, in time. A submission that ran out of time is safe to send again: it
    /// keeps its request ID.
    private func answer(_ request: DaemonRequest) async throws -> DaemonResponse {
        try await Self.answer(client, replyLimit, request)
    }

    private static func answer(_ client: DaemonClient, _ limit: Double, _ request: DaemonRequest) async throws -> DaemonResponse {
        try await ReplyDeadline.within(limit) { deadline in
            do {
                return try await client.sendTracked(request, onReceive: deadline.extend)
            } catch let failure as DaemonSendFailure {
                throw failure.underlying
            }
        }
    }

    /// The daemon's answer; its refusal throws.
    private func ask(_ request: DaemonRequest) async throws -> DaemonResponse {
        let reply = try await answer(request)
        if case let .error(code, message, _) = reply {
            throw AgentControlFailure(message: MeshErrors.refusalText(code: code, message: message), code: code)
        }
        return reply
    }

    /// One action's answer; nil, with the failure shown, when it was refused.
    private func act(_ request: DaemonRequest) async -> DaemonResponse? {
        guard canAct else { return nil }
        do {
            let reply = try await ask(request)
            actionFailure = nil
            return reply
        } catch {
            actionFailure = error.localizedDescription
            return nil
        }
    }

    private func perform(_ request: DaemonRequest, onFailure: (@MainActor () -> Void)? = nil) {
        guard canAct else {
            onFailure?()
            return
        }
        Task { [weak self] in
            guard let self else { return }
            if await self.act(request) == nil { onFailure?() }
        }
    }
}
