import SwiftUI

/// A simulator in a pane tab: `SimView` with this app's workspace, agents and grants.
struct SimPaneView: View {
    let project: ProjectState
    let simId: String?
    let name: String?
    let onFocus: () -> Void
    private let workspaceId: String
    private let surfaceId: Int
    private let registry: WorkspaceRegistry
    @State private var session: SimSession
    @Environment(AppState.self) private var appState

    init(
        workspaceId: String, surfaceId: Int, project: ProjectState, simId: String?, name: String?,
        registry: WorkspaceRegistry, onFocus: @escaping () -> Void
    ) {
        (self.workspaceId, self.surfaceId, self.registry) = (workspaceId, surfaceId, registry)
        self.project = project
        self.simId = simId
        self.name = name
        self.onFocus = onFocus
        _session = State(
            initialValue: SimSession(
                client: project.client, projectRoot: project.projectRoot, simId: simId, name: name,
                onChoice: { [weak registry] simId, name in
                    registry?.updateSimulator(workspaceId: workspaceId, surfaceId: surfaceId, simId: simId, name: name)
                }))
    }

    var body: some View {
        let machine = appState.machine(for: project)
        SimView(
            session: session,
            mayDrive: machine?.meshGrants?.allows("sim", inProject: project.identity?.projectId) ?? true,
            isLocal: !project.isRemote, machineName: machine?.machine.name,
            agentName: { [appState] in appState.agent(byId: $0)?.displayName },
            chat: chat,
            onFocus: onFocus
        )
        .onAppear {
            session.start()
            registry.simulatorAppeared(session, workspaceId: workspaceId, surfaceId: surfaceId)
        }
        .onDisappear {
            registry.simulatorDisappeared(session, workspaceId: workspaceId, surfaceId: surfaceId)
            session.stop()
        }
        // Another app may have chosen another simulator for this tab.
        .onChange(of: simId) { _, simId in session.follow(simId, name: name) }
    }
}

extension SimPaneView {
    /// The chat of this workspace used last. Its agent can open the simulator's files when both
    /// are on one machine.
    private func chat() -> SimChat? {
        guard let workspace = registry.workspace(id: workspaceId) else { return nil }
        let shown = Set(workspace.panes.values.compactMap { $0.activeTab?.content.agentId })
        let chats = workspace.agentIds.compactMap { appState.agent(byId: $0) }.filter(\.isChat)
        let store = AgentConversationStore.shared
        return SimPicked.chat(
            of: chats, usedAt: { store.conversation(for: $0.id).usedAt }, isShown: { shown.contains($0.id) }
        ).map { agent in
            SimChat(
                name: agent.displayName,
                sharesFiles: appState.client(forAgentId: agent.id)?.socketPath == project.client.socketPath
            ) { text in
                let conversation = store.conversation(for: agent.id)
                conversation.draft = SimPicked.draft(conversation.draft, adding: text)
            }
        }
    }
}

extension SimSession: SimOnScreen {}

nonisolated extension MeshGrants.Effective {
    /// Whether `op` is granted here: on the whole machine, or in this project.
    func allows(_ op: String, inProject project: String?) -> Bool {
        all || ops.contains { entry in
            entry.op == op && (entry.projects.map { list in project.map(list.contains) == true } ?? true)
        }
    }
}
