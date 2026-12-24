import SwiftUI

/// A chat agent's pane on macOS and iPad: the shared `AgentChatScreenContent`
/// (`apps/shared/AgentChat/`) filled from this agent's `AgentConversation`. The same pane
/// serves Claude Code, Codex and any ACP agent, because the daemon delivers them all in one
/// shape (`ConversationSnapshot`).
struct AgentChatPane: View {
    let agent: AgentModel
    var workspaceProjectId: String? = nil
    var isFocused = false
    var onFocus: () -> Void = {}
    /// Opens a file (absolute path) in the app's editor; nil hides "Open" on diff cards.
    var onOpenFile: ((String) -> Void)? = nil
    /// Opens a chat agent the daemon started for this one (Sessions… Open, Fork) as a new tab
    /// beside it; nil hides those actions.
    var onOpenAgent: ((String) -> Void)? = nil
    @Environment(AppState.self) private var appState
    @Environment(\.scenePhase) private var scenePhase
    @State private var health: (scope: HealthScope, signedIn: Bool?)?
    /// `deliveriesByMessage`, rebuilt only when the snapshot's deliveries change.
    @State private var deliveryIndex = AgentChatMemo<[String: ConversationDelivery], [String: ConversationDelivery]>()

    /// The mesh roster's computer names, for messages from another computer ("from Studio").
    @State private var meshMemberNames: [String: String] = [:]

    private var conversation: AgentConversation {
        AgentConversationStore.shared.conversation(for: agent.id)
    }

    /// The agent's daemon, as an identity the subscription can restart on.
    private var clientSocket: String? { appState.client(forAgentId: agent.id)?.socketPath }

    var body: some View {
        ChatPerf.measure("AgentChatPane.body") { pane }
    }

    @ViewBuilder
    private var pane: some View {
        let conversation = self.conversation
        let place = self.place
        let banner = self.banner(conversation)
        AgentChatScreen(
            controls: conversation,
            agentName: agentLabel, project: place.project, branch: place.branch,
            codeHighlighter: .treeSitter, isFocused: isFocused,
            dropHost: place.workspace?.host.identity, welcomeBanner: banner, onSignIn: signIn,
            openAgent: onOpenAgent, openCommitChecks: openCommitChecks, managePresets: managePresets
        ) {
            #if os(macOS)
            if AgentChatVirtualTranscriptPreference.isEnabled {
                virtualTranscript(conversation, workspace: place.workspace, banner: banner)
            } else {
                legacyTranscript(conversation, workspace: place.workspace, banner: banner)
            }
            #else
            legacyTranscript(conversation, workspace: place.workspace, banner: banner)
            #endif
        }
        .environment(\.agentChatMeshMemberNames, meshMemberNames)
        .environment(\.agentChatIsCovered, appState.isWorkspaceCovered)
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .onAppear(perform: claimNavigation)
        .onChange(of: conversation.snapshot == nil) { _, _ in claimNavigation() }
        .onDisappear { conversation.leaveTranscript() }
        .task(id: clientSocket) {
            conversation.workspace = place.workspace
            conversation.triggers?.show(agent.triggers)
            if let client = appState.client(forAgentId: agent.id) {
                conversation.start(client: client)
            }
        }
        .onChange(of: agent.triggers) { _, summary in conversation.triggers?.show(summary) }
        .task(id: MeshRosterNeed(socket: clientSocket, machines: conversation.snapshot?.meshPeerMachines ?? [])) {
            // Only a chat showing a message from another computer asks; an older daemon, or one in
            // no mesh, leaves the labels on member IDs.
            guard conversation.snapshot?.meshPeerMachines.isEmpty == false,
                let client = appState.client(forAgentId: agent.id),
                let response = try? await client.send(.meshStatus),
                case .meshResult(let names) = response, !Task.isCancelled
            else { return }
            meshMemberNames = names
        }
        .task(id: HealthCheck(scope: healthScope, focused: isFocused, phase: scenePhase)) {
            let scope = healthScope
            guard scenePhase == .active, let project = appState.observedProject(forAgentId: agent.id),
                let client = appState.client(forAgentId: agent.id),
                let response = try? await client.send(.agentHealth(projectRoot: project.projectRoot)),
                case .agentHealthReport(let agents) = response, !Task.isCancelled
            else { return }
            health = (scope, agents.first(where: { $0.agent == agent.agentType })?.signedIn)
        }
    }

    private struct MeshRosterNeed: Equatable {
        let socket: String?
        let machines: [String]
    }

    private struct HealthScope: Equatable {
        let socket: String?
        let agentId: String
        let failedTurnId: String?
    }

    private struct HealthCheck: Equatable {
        let scope: HealthScope
        let focused: Bool
        let phase: ScenePhase
    }

    private var healthScope: HealthScope {
        let turn = conversation.snapshot?.turn
        let failedTurnId = turn?.status == "failed" && turn?.failure == "auth" ? turn?.id : nil
        return HealthScope(socket: clientSocket, agentId: agent.id, failedTurnId: failedTurnId)
    }

    /// The agent's project, its branch (in a worktree) and where it works, resolved through
    /// `AgentIndex` so unrelated agent status/signal ticks do not invalidate this pane.
    private var place: (project: String?, branch: String?, workspace: AgentChatWorkspace?) {
        guard let project = appState.observedProject(forAgentId: agent.id) else { return (nil, nil, nil) }
        let location = project.agentIndex.slot(for: agent.id)?.location
        let workspace = AgentChatWorkspace(
            root: location?.worktreePath ?? project.projectRoot, projectRoot: project.projectRoot, host: project.host,
            client: project.client, baseBranch: location?.baseBranch)
        return (project.projectName, location?.branch, workspace)
    }

    /// Settings switches the checks of the daemon it talks to; a chat elsewhere shows them in its panel.
    private var openCommitChecks: (() -> Void)? {
        isOfLibrary ? { appState.openSettings(.commitChecks) } : nil
    }

    private var managePresets: (() -> Void)? {
        isOfLibrary ? { appState.openLibrary(at: .presets) } : nil
    }

    /// Whether the chat's project is one of those the page and Settings show.
    private var isOfLibrary: Bool {
        guard let root = appState.observedProject(forAgentId: agent.id)?.projectRoot,
            place.workspace?.client.socketPath == appState.triggerSettingsState.socketPath,
            appState.libraryProjectRoots.contains(root)
        else { return false }
        return true
    }

    private var agentNames: [String: String] {
        guard let workspaceProjectId,
              let project = appState.projectState(forId: workspaceProjectId),
              project === appState.observedProject(forAgentId: agent.id),
              !project.isUnavailable else { return [:] }
        return project.agentIndex.roster.names
    }

    /// A sidebar click on this chat's workspace lands once the frame drawing its transcript is
    /// committed (PERF-NAV-7). Before the first snapshot there is nothing to draw yet.
    private func claimNavigation() {
        guard conversation.snapshot != nil else { return }
        AppPerf.endAfterCommit(AppPerf.claim(.navChatContent, key: agent.id))
    }

    // MARK: - Transcript

    private func transcriptContext(
        _ conversation: AgentConversation, workspace: AgentChatWorkspace?
    ) -> AgentChatTranscriptContext {
        let root = workspace?.root
        return AgentChatTranscriptContext(
            agentName: agentLabel, projectRoot: root, turn: conversation.snapshot?.turn,
            deliveriesByMessage: deliveryIndex.value(
                for: conversation.snapshot?.deliveries ?? [:], AgentChatTranscriptBuilder.deliveriesByMessage),
            fetchAttachment: conversation.fetchAttachment,
            onOpenFile: onOpenFile.map { open -> (String) -> Void in
                { path in open(path.hasPrefix("/") ? path : root.map { $0 + "/" + path } ?? path) }
            },
            agentNames: agentNames,
            rewind: AgentChatRewindActions(controls: conversation, openAgent: onOpenAgent))
    }

    #if os(macOS)
    private func virtualTranscript(
        _ conversation: AgentConversation, workspace: AgentChatWorkspace?, banner: AgentChatBanner?
    ) -> some View {
        let root = workspace?.root
        let showsWorking = (conversation.isStarting || conversation.isRunning) && conversation.requests.isEmpty
            && !conversation.transcriptCache.derived(for: conversation.items, projectRoot: root).showsLiveActivity
        return AgentChatVirtualTranscript(
            items: conversation.items,
            context: transcriptContext(conversation, workspace: workspace),
            requests: conversation.requests,
            answering: conversation.answering,
            canAct: conversation.canAct,
            onDecide: { conversation.respond(to: $0, decision: $1) },
            showsWorkingIndicator: showsWorking,
            compacting: AgentChatCompacting.from(conversation.snapshot),
            banner: banner,
            onRetry: conversation.retry,
            onSignIn: signIn,
            followKey: conversation.snapshot?.revision ?? 0,
            historyCursor: conversation.snapshot?.historyCursor,
            loadOlder: conversation.loadOlder,
            cache: conversation.transcriptCache,
            displayCache: conversation.displayItemCache,
            disclosureStore: conversation.disclosureStore,
            heightCache: conversation.heightCache)
    }
    #endif

    private func legacyTranscript(
        _ conversation: AgentConversation, workspace: AgentChatWorkspace?, banner: AgentChatBanner?
    ) -> some View {
        AgentChatTranscript(
            followKey: conversation.snapshot?.revision ?? 0,
            historyCursor: conversation.snapshot?.historyCursor,
            loadOlder: conversation.loadOlder,
            window: conversation.transcriptWindow
        ) {
            transcriptContent(conversation, workspace: workspace)
            if let banner {
                AgentChatBannerView(
                    banner: banner, agentName: agentLabel,
                    onRetry: conversation.retry, onSignIn: signIn)
            }
        }
    }

    @ViewBuilder
    private func transcriptContent(_ conversation: AgentConversation, workspace: AgentChatWorkspace?) -> some View {
        let _ = ChatPerf.event("AgentChatPane.transcriptContent")
        let root = workspace?.root
        AgentChatTranscriptItems(
            items: conversation.items,
            window: conversation.transcriptWindow,
            cache: conversation.transcriptCache,
            context: transcriptContext(conversation, workspace: workspace))
        AgentChatRequestList(
            snapshot: conversation.snapshot, answering: conversation.answering, canAct: conversation.canAct,
            onDecide: { conversation.respond(to: $0, decision: $1) })
        AgentChatActivityIndicator(
            agentName: agentLabel, compacting: AgentChatCompacting.from(conversation.snapshot),
            showsWorking: (conversation.isStarting || conversation.isRunning) && conversation.requests.isEmpty
                && !conversation.transcriptCache.derived(for: conversation.items, projectRoot: root).showsLiveActivity)
    }

    private func banner(_ conversation: AgentConversation) -> AgentChatBanner? {
        AgentChatBanner.derive(
            turn: conversation.snapshot?.turn, rateLimit: conversation.snapshot?.session.rateLimit,
            signedIn: health?.scope == healthScope ? health?.signedIn : nil, nowMs: ConversationSnapshot.nowMs(),
            items: conversation.items)
    }

    /// "Sign in": a terminal running the agent's own login command, through the usual spawn.
    private var signIn: (() -> Void)? {
        guard let command = AgentChatBanner.loginCommand(agentType: agent.agentType),
            let project = appState.observedProject(forAgentId: agent.id)
        else { return nil }
        return { project.createAgent(agent: agent.agentType, prompt: "", selection: nil, command: command) }
    }

    private var agentLabel: String {
        KnownAgent.name(agent.agentType)
    }
}
