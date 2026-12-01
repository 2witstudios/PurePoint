import SwiftUI

/// A chat agent's pane on macOS and iPad: the shared `AgentChatScreenContent`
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
            AgentChatTranscript(followKey: conversation.snapshot?.revision ?? 0) {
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
        AgentChatTranscriptItems(items: conversation.items, context: transcriptContext)
        AgentChatRequestList(
            snapshot: conversation.snapshot, answering: conversation.answering, canAct: conversation.canAct,
            onDecide: { conversation.respond(to: $0, decision: $1) })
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

    private var agentLabel: String {
        switch agent.agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return agent.agentType.capitalized
        }
    }
}
