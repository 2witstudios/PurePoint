import SwiftUI

/// A chat agent's pane on macOS and iPad: the shared `AgentChatScreenContent`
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
        let place = self.place
        AgentChatScreenContent(
            snapshot: conversation.snapshot,
            draft: Binding(get: { conversation.draft }, set: { conversation.draft = $0 }),
            error: conversation.error,
            answering: conversation.answering,
            canAct: conversation.canAct,
            actions: actions(conversation),
            agentName: agentLabel, project: place.project, branch: place.branch,
            codeHighlighter: .treeSitter, isFocused: isFocused
        ) {
            AgentChatTranscript(followKey: conversation.items.count &* 31 &+ conversation.requests.count) {
                transcriptContent(conversation)
            }
        }
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .task(id: clientSocket) {
            conversation.workspace = place.workspace
            if let client = appState.client(forAgentId: agent.id) {
                conversation.start(client: client)
            }
        }
    }

    /// The agent's project, its branch (in a worktree) and where it works.
    private var place: (project: String?, branch: String?, workspace: AgentChatWorkspace?) {
        guard let project = appState.projectState(forAgentId: agent.id) else { return (nil, nil, nil) }
        let worktree = project.worktrees.first { $0.agents.contains { $0.id == agent.id } }
        let workspace = AgentChatWorkspace(
            root: worktree?.path ?? project.projectRoot, projectRoot: project.projectRoot, host: project.host,
            client: project.client)
        return (project.projectName, worktree?.branch, workspace)
    }

    /// The conversation's controls. Until `AgentConversation` conforms to
    /// `AgentConversationControls` (its CHAT-2.5 requests), the controls those requests serve
    /// are hidden and a message goes as text alone.
    private func actions(_ conversation: AgentConversation) -> AgentChatActions {
        if let controls = (conversation as AnyObject) as? any AgentConversationControls {
            return AgentChatActions(controls: controls)
        }
        return AgentChatActions(
            send: { [weak conversation] text, _, _ in
                conversation?.draft = text
                conversation?.send()
            },
            interrupt: { [weak conversation] in conversation?.interrupt() },
            respond: { [weak conversation] in conversation?.respond(to: $0, decision: $1) },
            listFiles: { [weak conversation] in await conversation?.listFiles() ?? [] },
            listSavedPrompts: { [weak conversation] in await conversation?.listSavedPrompts() ?? [] })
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
        AgentChatRequestList(
            snapshot: conversation.snapshot, answering: conversation.answering, canAct: conversation.canAct,
            onDecide: { conversation.respond(to: $0, decision: $1) })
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

    private var agentLabel: String {
        switch agent.agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return agent.agentType.capitalized
        }
    }
}
