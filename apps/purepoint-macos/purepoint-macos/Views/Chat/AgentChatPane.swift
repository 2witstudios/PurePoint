import SwiftUI

/// A chat agent's pane on macOS and iPad: the shared `AgentChatView`
/// (`apps/shared/AgentChat/`) filled from this agent's `AgentConversation`. The same pane
/// serves Claude Code, Codex and any ACP agent, because the daemon delivers them all in one
/// shape (`ConversationSnapshot`).
struct AgentChatPane: View {
    let agent: AgentModel
    var isFocused = false
    var onFocus: () -> Void = {}
    @Environment(AppState.self) private var appState

    private var conversation: AgentConversation {
        AgentConversationStore.shared.conversation(for: agent.id)
    }

    /// The agent's daemon, as an identity the subscription can restart on.
    private var clientSocket: String? { appState.client(forAgentId: agent.id)?.socketPath }

    var body: some View {
        let conversation = self.conversation
        AgentChatView(
            isEmpty: conversation.items.isEmpty && conversation.requests.isEmpty,
            codeHighlighter: .treeSitter
        ) {
            AgentChatHeader(
                title: agent.displayName,
                subtitle: conversation.snapshot?.thread.model,
                isWorking: conversation.isRunning || conversation.isStarting)
        } transcript: {
            AgentChatTranscript(followKey: conversation.items.count &* 31 &+ conversation.requests.count) {
                transcriptContent(conversation)
            }
        } composer: {
            composer(conversation)
        }
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .task(id: clientSocket) {
            if let client = appState.client(forAgentId: agent.id) {
                conversation.start(client: client)
            }
        }
    }

    // MARK: - Transcript

    @ViewBuilder
    private func transcriptContent(_ conversation: AgentConversation) -> some View {
        if conversation.omittedItems > 0 {
            Text("\(conversation.omittedItems) earlier \(conversation.omittedItems == 1 ? "item" : "items") not shown")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
        }
        ForEach(conversation.items) { item in
            ConversationItemView(item: item)
        }
        ForEach(conversation.requests) { request in
            ConversationRequestCard(
                agentName: agent.displayName,
                request: request,
                isAnswering: conversation.answering.contains(request.id),
                onDecide: { conversation.respond(to: request, decision: $0) })
        }
        if conversation.isStarting && conversation.requests.isEmpty {
            // Sent, not yet taken: the agent's program is still coming up.
            Text("Starting \(agentLabel)…")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textSecondary).padding(.vertical, 4)
        } else if conversation.isRunning && conversation.requests.isEmpty {
            TypingDots().padding(.vertical, 4).accessibilityLabel("\(agent.displayName) is working")
        } else if let failure = conversation.snapshot?.turn?.failureText(agentName: agentLabel) {
            Label(failure, systemImage: "xmark.octagon")
                .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
        }
    }

    // MARK: - Composer

    private func composer(_ conversation: AgentConversation) -> some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if let error = conversation.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error).textSelection(.enabled)
            }
            AgentChatComposer(
                text: Binding(get: { conversation.draft }, set: { conversation.draft = $0 }),
                placeholder: "Message \(agentLabel)",
                isFocused: isFocused,
                canSend: conversation.canSend,
                showsStop: conversation.canInterrupt && !conversation.canSend,
                onSend: { conversation.send() },
                onStop: { conversation.interrupt() })
        }
    }

    private var agentLabel: String {
        switch agent.agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return agent.agentType.capitalized
        }
    }
}
