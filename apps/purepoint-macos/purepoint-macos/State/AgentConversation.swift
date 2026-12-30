import Foundation
import Observation

/// One chat agent's conversation as the app shows it: the daemon's snapshot,
/// kept current by a subscription, plus what the person is typing.
@MainActor
@Observable
final class AgentConversation {
    let agentId: String
    private(set) var snapshot: ConversationSnapshot?
    /// Why the conversation cannot be shown or the last action failed.
    var error: String?
    var draft = ""
    /// When its pane last had the focus, for choosing among a workspace's chats.
    @ObservationIgnored var usedAt: Date?
    /// Requests being answered, so their buttons disable until the daemon confirms.
    private(set) var answering: Set<String> = []
    private var lastSteeringReceipt: ConversationDelivery?

    @ObservationIgnored private var subscription: DaemonConversationSubscription?
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var client: DaemonClient?
    private struct Submission: Equatable {
        let text: String
        let attachments: [ConversationAttachment]
        let mentions: [ConversationMention]
        let expectedSessionId: String?
        let expectedTurnId: String?
        let followUpTurnId: String?
        let queueNext: Bool

        func matches(_ other: Submission) -> Bool {
            text == other.text && attachments == other.attachments && mentions == other.mentions
                && (expectedSessionId == other.expectedSessionId || expectedSessionId?.isEmpty != false)
                && queueNext == other.queueNext && (expectedTurnId == nil) == (other.expectedTurnId == nil)
        }
    }
    @ObservationIgnored private var pendingSubmissions: [String: Submission] = [:]
    /// Where the agent works, for the composer's files, saved prompts and uploads.
    @ObservationIgnored var workspace: AgentChatWorkspace? {
        didSet {
            guard workspace?.client.socketPath != oldValue?.client.socketPath
                    || workspace?.projectRoot != oldValue?.projectRoot else { return }
            triggers = workspace.map { place in
                AgentChatTriggers(
                    source: TriggerService(projectRoot: place.projectRoot, send: place.client.send).source(agentId: agentId))
            }
        }
    }
    private(set) var triggers: AgentChatTriggers?

    /// Newest items asked for; older ones are counted in `omittedItems`.
    static let itemLimit = 400

    /// The newest transcript rows drawn; older loaded ones page in near the top (PERF-NAV-7).
    let transcriptWindow = AgentChatTranscriptWindow()
    /// The transcript's grouping, kept while the chat is off screen so switching back to it
    /// does not regroup an unchanged conversation.
    let transcriptCache = AgentChatTranscriptCache()
    /// Flattened block-level display items cached across reopens for the virtualized transcript.
    let displayItemCache = AgentChatDisplayItemCache()
    /// Model-owned tool/diff/notice-group disclosure state (survives virtual cell recycling).
    let disclosureStore = AgentChatDisclosureStore()
    /// Geometry-keyed row height cache for the virtualized macOS transcript.
    let heightCache = AgentChatTranscriptHeightCache()

    init(agentId: String) {
        self.agentId = agentId
    }

    #if DEBUG && os(macOS)
    func installFixtureSnapshot(_ snapshot: ConversationSnapshot) {
        self.snapshot = snapshot
    }
    #endif

    var items: [ConversationItem] { snapshot?.items ?? [] }
    var requests: [ConversationRequest] { snapshot?.requests ?? [] }
    var isRunning: Bool { snapshot?.isRunning ?? false }
    /// Sent, and the agent has not shown it took the message yet.
    var isStarting: Bool { snapshot?.isStarting ?? false }
    /// Older items the daemon holds that are not loaded here.
    var omittedItems: Int { snapshot?.omittedItems ?? 0 }
    var canInterrupt: Bool { isRunning && (snapshot?.capabilities.interrupt ?? false) }
    var canSend: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    var steeringFeedback: String? { lastSteeringReceipt?.steeringStatus(in: snapshot) }

    /// Follow the conversation on `client`. Safe to call again; a second call
    /// with the same daemon does nothing.
    func start(client: DaemonClient) {
        if subscription != nil, self.client?.socketPath == client.socketPath { return }
        stop()
        self.client = client
        let subscription = DaemonConversationSubscription(
            agentId: agentId, client: client, limit: Self.itemLimit)
        self.subscription = subscription
        task = Task { [weak self] in
            await subscription.start(
                onSnapshot: { snapshot in
                    self?.receive(snapshot)
                },
                onEvents: { events, revision in
                    self?.receive(events, revision: revision)
                },
                onUnavailable: { message in
                    self?.error = message
                })
        }
    }

    /// Replace the conversation with a fresh daemon snapshot, keeping any
    /// older history already loaded.
    func receive(_ snapshot: ConversationSnapshot) {
        var snapshot = snapshot
        snapshot.retainHistory(from: self.snapshot)
        self.snapshot = snapshot
        error = nil
    }

    /// Fold a flushed batch of changes into the snapshot and publish it once,
    /// so views re-evaluate per batch rather than per token. `revision` is
    /// the daemon's revision after the batch's last event.
    func receive(_ events: [ConversationEvent], revision: Int) {
        guard !events.isEmpty, var current = snapshot else { return }
        current.apply(events: events)
        current.revision = revision
        snapshot = current
        for case .request(let request) in events where request.status != "pending" {
            answering.remove(request.id)
        }
    }

    func stop() {
        task?.cancel()
        task = nil
        if let subscription {
            Task { await subscription.stop() }
        }
        subscription = nil
    }

    /// The chat left the screen: draw only the newest rows when it comes back, and let go of
    /// history loaded while reading back past the subscription's window, so reopening a long
    /// chat costs what the first open did (PERF-NAV-7).
    func leaveTranscript() {
        transcriptWindow.reset()
        guard var current = snapshot, current.trimHistory(keepingNewest: Self.itemLimit) else { return }
        snapshot = current
    }

    func loadOlder(before cursor: String) async -> Bool {
        guard snapshot?.historyCursor == cursor, let client,
            case .conversation(let page)? = try? await client.send(
                .conversationGet(agentId: agentId, limit: Self.itemLimit, beforeItemId: cursor)),
            !Task.isCancelled, self.client?.socketPath == client.socketPath,
            var current = snapshot
        else { return false }
        let count = current.items.count
        guard current.prependHistory(page, before: cursor) else { return false }
        snapshot = current
        return current.items.count > count
    }

    func fetchAttachment(itemId: String, index: Int) async -> Data? {
        guard let client,
            case .conversationAttachmentData(let data)? = try? await client.send(
                .conversationAttachmentRead(agentId: agentId, itemId: itemId, attachmentIndex: index, offset: 0)),
            self.client?.socketPath == client.socketPath, !data.isEmpty
        else { return nil }
        return data
    }

    /// The question with a whole plan that the request `requestId` stands in for.
    func fetchPlan(requestId: String) async -> AgentChatPlanQuestion? {
        guard let client,
            case .conversationPlan(let asked)? = try? await client.send(
                .conversationPlan(agentId: agentId, requestId: requestId)),
            self.client?.socketPath == client.socketPath
        else { return nil }
        return asked
    }

    /// The machine's answer, whatever it says.
    func ask(_ request: DaemonRequest) async throws -> DaemonResponse {
        guard let client else { throw CancellationError() }
        return try await ReplyDeadline.within(30) { try await client.send(request) }
    }

    /// Submit a message with files uploaded by `attach_file` and files named with `@`.
    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        await submit(text: text, attachments: attachments, mentions: mentions, expectedTurnId: nil,
            followUpTurnId: snapshot?.nativeFollowUpTurnId)
    }

    func queueNextTurn(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        await submit(text: text, attachments: attachments, mentions: mentions, expectedTurnId: nil, queueNext: true)
    }

    func steer(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String
    ) async -> Bool {
        await submit(text: text, attachments: attachments, mentions: mentions, expectedTurnId: expectedTurnId)
    }

    private func submit(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String?,
        followUpTurnId: String? = nil, queueNext: Bool = false
    ) async -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty || !attachments.isEmpty else { return false }
        guard let client else {
            error = "Not connected to PurePoint."
            return false
        }
        let submission = Submission(
            text: text, attachments: attachments, mentions: mentions,
            expectedSessionId: snapshot.map { $0.thread.nativeSessionId ?? "" }, expectedTurnId: expectedTurnId,
            followUpTurnId: followUpTurnId, queueNext: queueNext)
        let previous = pendingSubmissions.first { $0.value.matches(submission) }
        let requestId = previous?.key ?? UUID().uuidString
        let pending = previous?.value ?? submission
        pendingSubmissions[requestId] = pending
        let request: DaemonRequest
        if let expectedTurnId = pending.expectedTurnId {
            request = .conversationSubmitSteered(
                agentId: agentId, requestId: requestId, text: text, attachments: attachments,
                mentions: mentions, expectedTurnId: expectedTurnId, expectedSessionId: pending.expectedSessionId)
        } else {
            request = .conversationSubmit(
                agentId: agentId, requestId: requestId, text: text, attachments: attachments,
                mentions: mentions, followUpTurnId: pending.followUpTurnId, expectedSessionId: pending.expectedSessionId)
        }
        do {
            switch try await client.send(request) {
            case .conversationReceipt(let id, let receipt) where id == agentId && receipt.requestId == requestId:
                pendingSubmissions.removeValue(forKey: requestId)
                // A joined receipt can still receive a delivery failure in a later snapshot.
                lastSteeringReceipt = receipt.steeringLabel != nil || receipt.steerOutcome == "joined_running_turn"
                    ? receipt : nil
                error = receipt.error
                return true
            case .error("PARSE_ERROR", let message, _)
                where pending.expectedTurnId == nil && message.contains("unknown variant `conversation_submit`"):
                let legacy = DaemonRequest.conversationSend(
                    agentId: agentId, text: text, attachments: attachments, mentions: mentions,
                    expectedSessionId: pending.expectedSessionId)
                guard case .conversationSent(let id, _)? = await transmit(legacy, via: client), id == agentId else {
                    return false
                }
                pendingSubmissions.removeValue(forKey: requestId)
                return true
            case .error(let code, let message, _):
                if code == "INVALID_STATE", message == "This chat has switched sessions. Send again from the current session." {
                    pendingSubmissions.removeValue(forKey: requestId)
                }
                error = MeshErrors.refusalText(code: code, message: message)
            default:
                error = "PurePoint sent an unexpected chat receipt."
            }
        } catch {
            self.error = error.localizedDescription
        }
        return false
    }

    func interrupt() {
        perform(.conversationInterrupt(agentId: agentId))
    }

    /// Shown once the agent confirms it (`capabilities.setModel`).
    func setModel(_ model: String) {
        perform(.conversationSetModel(agentId: agentId, model: model))
    }

    /// Shown once the agent confirms it (`capabilities.setMode`).
    func setMode(_ mode: String) async -> Bool {
        guard let client else {
            error = "Not connected to PurePoint."
            return false
        }
        return await transmit(.conversationSetMode(agentId: agentId, mode: mode), via: client) != nil
    }

    /// Shown once the agent confirms it (`capabilities.setEffort`).
    func setEffort(_ effort: String) {
        perform(.conversationSetEffort(agentId: agentId, effort: effort))
    }

    /// One of the session's settings; shown once the agent confirms it.
    func setSetting(_ settingId: String, value: String) {
        perform(.conversationSetSetting(agentId: agentId, settingId: settingId, value: value))
    }

    /// Run a conversation action and return its answer; nil, with `error` set, when it failed.
    func perform(_ action: ConversationAction) async -> ConversationActionResult? {
        guard let client else {
            error = "Not connected to PurePoint."
            return nil
        }
        guard let response = await transmit(.conversationAction(agentId: agentId, action: action), via: client)
        else { return nil }
        guard case .conversationActionResult(let id, let result) = response, id == agentId else {
            error = "PurePoint sent an unexpected answer to \(action.name)."
            return nil
        }
        return result
    }

    /// Hand a queued message to the agent now (`capabilities.steer`).
    func sendNow(queuedId: String) {
        guard let client else {
            error = "Not connected to PurePoint."
            return
        }
        let request = DaemonRequest.conversationSteerTracked(
            agentId: agentId, queuedId: queuedId, expectedTurnId: snapshot?.turn?.id)
        Task { [weak self] in
            guard let self, let response = await self.transmit(request, via: client) else { return }
            guard case .conversationReceipt(let id, let receipt) = response,
                id == self.agentId, receipt.messageId == queuedId
            else {
                self.error = "PurePoint sent an unexpected chat receipt."
                return
            }
            self.lastSteeringReceipt = receipt
            self.error = receipt.error
        }
    }

    /// Remove a queued message so it is never sent.
    func unqueue(queuedId: String) {
        perform(.conversationUnqueue(agentId: agentId, queuedId: queuedId))
    }

    /// Compact the conversation as a turn of its own (`capabilities.compact`).
    func compact() {
        perform(.conversationCompact(agentId: agentId))
    }

    /// Send the last failed or stopped turn's message again.
    func retry() {
        perform(.conversationRetry(agentId: agentId))
    }

    func respond(to request: ConversationRequest, decision: ConversationDecision) {
        answering.insert(request.id)
        let id = request.id
        perform(.conversationRespond(agentId: agentId, requestId: id, decision: decision)) { [weak self] in
            self?.answering.remove(id)
        }
    }

    private func perform(_ request: DaemonRequest, onFailure: (@MainActor () -> Void)? = nil) {
        guard let client else {
            error = "Not connected to PurePoint."
            onFailure?()
            return
        }
        Task { [weak self] in
            guard let self else { return }
            if await self.transmit(request, via: client) == nil { onFailure?() }
        }
    }

    private func transmit(_ request: DaemonRequest, via client: DaemonClient) async -> DaemonResponse? {
        do {
            let response = try await client.send(request)
            if case .error(let code, let message, _) = response {
                error = MeshErrors.refusalText(code: code, message: message)
                return nil
            }
            error = nil
            return response
        } catch {
            self.error = error.localizedDescription
            return nil
        }
    }
}

/// Keeps each chat agent's conversation alive across tab switches, the way
/// `TerminalViewCache` keeps terminals.
@MainActor
final class AgentConversationStore {
    static let shared = AgentConversationStore()
    private var conversations: [String: AgentConversation] = [:]

    func conversation(for agentId: String) -> AgentConversation {
        if let existing = conversations[agentId] { return existing }
        let conversation = AgentConversation(agentId: agentId)
        conversations[agentId] = conversation
        return conversation
    }

    /// Drop conversations for agents that no longer exist.
    func prune(keeping agentIds: Set<String>) {
        for (id, conversation) in conversations where !agentIds.contains(id) {
            conversation.stop()
            conversations[id] = nil
        }
    }
}

/// The daemon chooses the default mode. A saved opt-out requests a terminal.
nonisolated enum AgentChatPreference {
    static let defaultsKey = "PP_openAgentsAsChat"

    static var isEnabled: Bool {
        UserDefaults.standard.object(forKey: defaultsKey) as? Bool ?? true
    }

    static func spawnMode(enabled: Bool = isEnabled) -> String? {
        enabled ? nil : "terminal"
    }
}
