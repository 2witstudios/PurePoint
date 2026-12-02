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
    @State private var signedIn: Bool?

    private var conversation: AgentConversation {
        AgentConversationStore.shared.conversation(for: agent.id)
    }

    /// The agent's daemon, as an identity the subscription can restart on.
    private var clientSocket: String? { appState.client(forAgentId: agent.id)?.socketPath }

    var body: some View {
        let conversation = self.conversation
        let place = self.place
        let banner = self.banner(conversation)
        AgentChatScreenContent(
            snapshot: conversation.snapshot,
            draft: Binding(get: { conversation.draft }, set: { conversation.draft = $0 }),
            error: conversation.error,
            answering: conversation.answering,
            canAct: conversation.canAct,
            actions: AgentChatActions(controls: conversation),
            agentName: agentLabel, project: place.project, branch: place.branch,
            codeHighlighter: .treeSitter, isFocused: isFocused,
            welcomeBanner: banner, onSignIn: signIn
        ) {
            AgentChatTranscript(followKey: conversation.snapshot?.revision ?? 0) {
                transcriptContent(conversation, workspace: place.workspace)
                if let banner {
                    AgentChatBannerView(
                        banner: banner, agentName: agentLabel,
                        onRetry: conversation.retry, onSignIn: signIn)
                }
            }
        }
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .task(id: clientSocket) {
            conversation.workspace = place.workspace
            if let client = appState.client(forAgentId: agent.id) {
                conversation.start(client: client)
            }
        }
        .task(id: HealthCheck(socket: clientSocket, focused: isFocused)) {
            guard let project = appState.projectState(forAgentId: agent.id),
                let client = appState.client(forAgentId: agent.id),
                let response = try? await client.send(.agentHealth(projectRoot: project.projectRoot)),
                case .agentHealthReport(let agents) = response, !Task.isCancelled
            else { return }
            signedIn = agents.first(where: { $0.agent == agent.agentType })?.signedIn
        }
    }

    private struct HealthCheck: Equatable {
        let socket: String?
        let focused: Bool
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

    // MARK: - Transcript

    @ViewBuilder
    private func transcriptContent(_ conversation: AgentConversation, workspace: AgentChatWorkspace?) -> some View {
        let root = workspace?.root
        AgentChatTranscriptItems(
            items: conversation.items,
            context: AgentChatTranscriptContext(
                agentName: agentLabel, projectRoot: root, turn: conversation.snapshot?.turn,
                showsLocalAttachments: workspace?.host.isLocal == true,
                onOpenFile: onOpenFile.map { open -> (String) -> Void in
                    { path in open(path.hasPrefix("/") ? path : root.map { $0 + "/" + path } ?? path) }
                }))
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
    }

    private func banner(_ conversation: AgentConversation) -> AgentChatBanner? {
        AgentChatBanner.derive(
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
