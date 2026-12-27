import Combine
import Network
import SwiftUI
import UIKit

/// Screens pushed over the sidebar home.
enum MobileRoute: Hashable { case agent, viewer(PhoneViewerRoute) }

/// App root. With no computer connected it offers to connect one or try the demo. In a mesh the home screen is the sidebar of every machine in the mesh; its agents, browsers and
/// simulators push over it. The root owns the device's mesh (`DeviceMesh`), which keeps the one `pu-device/3`
/// session open by itself and drives the agent model.
struct PhoneRootView: View {
    @StateObject private var actions = WorkspaceActions()
    @StateObject private var mesh = DeviceMesh()
    @Environment(\.scenePhase) private var scenePhase
    @State private var path: [MobileRoute] = []
    @State private var showConnection = false
    @State private var inDemo = false
    /// The mesh of the last session; a session to another one returns to the sidebar.
    @State private var sessionHost: String?

    var body: some View {
        Group {
            if isJoined {
                workspace
            } else if inDemo {
                DemoView(connect: { showConnection = true }, leave: { inDemo = false })
            } else {
                WelcomeView(connect: { showConnection = true }, tryDemo: { inDemo = true })
                    .frame(maxWidth: .infinity, maxHeight: .infinity).background(Theme.ground)
            }
        }
        .environment(\.agentChatMeshMemberNames, mesh.memberNames)
        .tint(Theme.accentText)
        .sheet(isPresented: $showConnection) { ConnectionView(mesh: mesh) }
        .sheet(item: $actions.review) { launch in LaunchStatusSheet(model: mesh.agentControl, actions: actions, launch: launch) }
        .onReceive(mesh.agentControl.$pushOpenRevision.dropFirst()) { _ in
            showConnection = false
            if path.last != .agent { path = [.agent] }
        }
        .onReceive(mesh.agentControl.$selected) { selected in
            if selected != nil && path.isEmpty && !showConnection { path = [.agent] }
        }
        .onChange(of: path) { previous, next in
            if previous.last == .agent && next.last != .agent && mesh.agentControl.selected != nil {
                mesh.agentControl.closeScreen()
            }
            updateInventoryVisibility()
        }
        // Only a real background pauses; .inactive (Notification Center, sheets, app switcher) keeps the agent open.
        .onChange(of: scenePhase) { _, phase in guard phase != .inactive else { return }; mesh.setForeground(phase == .active) }
        .task {
            while !Task.isCancelled {
                mesh.agentControl.updateSignalBadge()
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
            }
        }
        .onReceive(mesh.$session) { session in
            PhonePush.shared.mesh = mesh
            PhonePush.shared.connected(session)
            guard let session else { return }
            if let sessionHost, sessionHost != session.host { path = [] }
            sessionHost = session.host
        }
        .onAppear {
            LaunchLog.logger.notice("Home appeared"); updateInventoryVisibility()
            mesh.membership.resumePendingJoin()
            PhonePush.shared.mesh = mesh
            PhonePush.shared.refresh()
            mesh.start()
        }
        // A join still waiting for an admin is shown in Devices.
        .task { if !isJoined, mesh.membership.isJoining { showConnection = true } }
        // A real computer ends the demo.
        .onChange(of: isJoined) { inDemo = false; path = []; if isJoined { PhonePush.shared.refresh() } }
        .task {
            for await path in NWPathMonitor() where path.status == .satisfied { mesh.retry() }
        }
    }

    private var isJoined: Bool { mesh.membership.membership != nil }

    private var workspace: some View {
        NavigationStack(path: $path) {
            HomeView(
                model: mesh.agentControl, actions: actions,
                openAgent: openAgent,
                openViewer: { route in
                    mesh.agentControl.cancelPendingAgentRestore()
                    path = [.viewer(route)]
                },
                openConnections: {
                    mesh.agentControl.cancelPendingAgentRestore()
                    showConnection = true
                },
                connectionNotice: AnyView(MeshConnectionNotice(mesh: mesh)))
            .navigationDestination(for: MobileRoute.self) { route in
                switch route {
                case .agent:
                    AgentScreen(model: mesh.agentControl, actions: actions, open: openAgent)
                case .viewer(let route):
                    PhoneViewerWorkspaceScreen(model: mesh.agentControl, route: route)
                }
            }
        }
    }

    // Inventory polls while the sidebar or an agent is on screen, not under a browser or simulator.
    private func updateInventoryVisibility() { mesh.agentControl.setInventoryVisible(path.last == nil || path.last == .agent) }
    private func openAgent(_ machine: AgentMachine, _ agent: ControlledAgent) {
        let control = mesh.agentControl
        control.open(machine: machine, agent: agent, context: control.contextToken)
        guard control.selected?.machine == machine.id && control.selected?.agent == agent.id else { return }
        if path.last != .agent { path = [.agent] }
    }
}
