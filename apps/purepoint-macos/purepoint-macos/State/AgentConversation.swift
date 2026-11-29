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
    /// Requests being answered, so their buttons disable until the daemon confirms.
    private(set) var answering: Set<String> = []

    @ObservationIgnored private var subscription: DaemonConversationSubscription?
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var client: DaemonClient?

    init(agentId: String) {
        self.agentId = agentId
    }

    var items: [ConversationItem] { snapshot?.items ?? [] }
    var requests: [ConversationRequest] { snapshot?.requests ?? [] }
    var isRunning: Bool { snapshot?.isRunning ?? false }
    var canInterrupt: Bool { isRunning && (snapshot?.capabilities.interrupt ?? false) }
    var canSend: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// Follow the conversation on `client`. Safe to call again; a second call
    /// with the same daemon does nothing.
    func start(client: DaemonClient) {
        if subscription != nil, self.client?.socketPath == client.socketPath { return }
        stop()
        self.client = client
        let subscription = DaemonConversationSubscription(agentId: agentId, client: client)
        self.subscription = subscription
        task = Task { [weak self] in
            await subscription.start(
                onSnapshot: { snapshot in
                    self?.snapshot = snapshot
                    self?.error = nil
                },
                onEvent: { event, revision in
                    guard let self, var current = self.snapshot else { return }
                    current.apply(event)
                    current.revision = revision
                    self.snapshot = current
                    if case .request(let request) = event, request.status != "pending" {
                        self.answering.remove(request.id)
                    }
                },
                onUnavailable: { message in
                    self?.error = message
                })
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

    func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        draft = ""
        perform(.conversationSend(agentId: agentId, text: text)) { [weak self] in
            // Nothing was sent: give the text back rather than lose it.
            if self?.draft.isEmpty == true { self?.draft = text }
        }
    }

    func interrupt() {
        perform(.conversationInterrupt(agentId: agentId))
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
            do {
                let response = try await client.send(request)
                if case .error(_, let message) = response {
                    self?.error = message
                    onFailure?()
                } else {
                    self?.error = nil
                }
            } catch {
                self?.error = error.localizedDescription
                onFailure?()
            }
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

/// Whether a new agent opens as a chat. The app asks for chat on agents whose
/// conversation it can render, unless the person prefers terminals.
nonisolated enum AgentChatPreference {
    static let defaultsKey = "PP_openAgentsAsChat"
    /// Agent types with a built-in chat driver in the daemon.
    static let chatAgentTypes: Set<String> = ["claude", "codex", "opencode", "gemini", "cursor"]

    static var isEnabled: Bool {
        UserDefaults.standard.object(forKey: defaultsKey) as? Bool ?? true
    }

    /// The `mode` to send with a spawn, or nil to leave it to the daemon.
    static func mode(forAgentType agentType: String, command: String?) -> String? {
        guard isEnabled, command?.isEmpty ?? true, chatAgentTypes.contains(agentType) else { return nil }
        return "chat"
    }
}
