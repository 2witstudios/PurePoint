import SwiftUI

/// A chat agent's pane on macOS and iPad: the shared `AgentChatView`
/// (`apps/shared/AgentChat/`) filled from this agent's `AgentConversation`. The same pane
/// serves Claude Code, Codex and any ACP agent, because the daemon delivers them all in one
/// shape (`ConversationSnapshot`).
struct AgentChatPane: View {
    let agent: AgentModel
    var isFocused = false
    var onFocus: () -> Void = {}
    /// Opens a file (absolute path) in the app's editor; nil hides "Open" on diff cards.
    var onOpenFile: ((String) -> Void)? = nil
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
            AgentChatTranscript(
                followKey: AgentChatTranscriptBuilder.followKey(
                    items: conversation.items, requests: conversation.requests.count)
            ) {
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
        AgentChatTranscriptItems(items: conversation.items, context: transcriptContext)
        ForEach(conversation.requests) { request in
            ConversationRequestCard(
                agentName: agent.displayName,
                request: request,
                isAnswering: conversation.answering.contains(request.id),
                onDecide: { conversation.respond(to: request, decision: $0) })
        }
        if (conversation.isStarting || conversation.isRunning) && conversation.requests.isEmpty
            && !AgentChatTranscriptBuilder.showsLiveActivity(conversation.items)
        {
            HStack(spacing: AgentChatTheme.space14) {
                AgentChatAvatar(size: AgentChatTheme.avatarSize)
                TypingDots()
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(agentLabel) is working")
        }
        if let banner = banner(conversation) {
            AgentChatBannerView(
                banner: banner, agentName: agentLabel,
                onRetry: (conversation as AnyObject as? AgentConversationControls).map { controls -> () -> Void in { controls.retry() } },
                onSignIn: signIn)
        }
    }

    private var transcriptContext: AgentChatTranscriptContext {
        let root = agentRoot
        return AgentChatTranscriptContext(
            agentName: agentLabel, projectRoot: root,
            onOpenFile: onOpenFile.map { open -> (String) -> Void in
                { (path: String) in open(path.hasPrefix("/") ? path : root.map { $0 + "/" + path } ?? path) }
            })
    }

    /// Where the agent works: its worktree, else its project.
    private var agentRoot: String? {
        guard let project = appState.projectState(forAgentId: agent.id) else { return nil }
        if let worktreeId = project.worktreeId(forAgentId: agent.id),
            let path = project.worktrees.first(where: { $0.id == worktreeId })?.path
        {
            return path
        }
        return project.projectRoot
    }

    private func banner(_ conversation: AgentConversation) -> AgentChatBanner? {
        var signedIn: Bool?
        #if os(macOS)
        // The health check looks at this Mac's agents; a remote project's agent runs elsewhere.
        if appState.projectState(forAgentId: agent.id)?.isRemote == false {
            signedIn = appState.agentConfigState.agentHealth?.first(where: { $0.agent == agent.agentType })?.signedIn
        }
        #endif
        return AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            signedIn: signedIn, nowMs: ConversationSnapshot.nowMs())
    }

    /// "Sign in": a terminal running the agent's own login command, through the usual spawn.
    private var signIn: (() -> Void)? {
        guard let command = AgentChatBanner.loginCommand(agentType: agent.agentType),
            let project = appState.projectState(forAgentId: agent.id)
        else { return nil }
        return { project.createAgent(agent: agent.agentType, prompt: "", selection: nil, command: command) }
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
