import Combine
import SwiftUI
import UIKit

/// Screens pushed over the sidebar home.
enum MobileRoute: Hashable { case agent, browser(PhoneBrowserRoute) }

/// App root: the open mesh computer's sidebar is the home screen; its agents and browsers push over
/// it. Devices opens a computer (C47). The root owns the device's mesh (`DeviceMesh`), which holds the
/// one `pu-device/3` session and drives the agent model.
struct PhoneRootView: View {
    @StateObject private var actions = WorkspaceActions()
    @StateObject private var mesh = DeviceMesh()
    /// The computer last opened, reopened at launch.
    @AppStorage("mesh.lastComputer") private var lastComputer = ""
    @Environment(\.scenePhase) private var scenePhase
    @State private var path: [MobileRoute] = []
    @State private var showConnection = false
    /// The computer whose Home Devices asked to open: its launch sheet opens once Devices has
    /// closed (MESH-ONE).
    @State private var pendingHome: AgentMachine?
    @State private var homeLaunch: AgentMachine?
    /// The host of the last session; a session to another one returns to the sidebar.
    @State private var sessionHost: String?

    var body: some View {
        NavigationStack(path: $path) {
            HomeView(
                model: mesh.agentControl, actions: actions,
                openAgent: openAgent,
                openBrowser: { route in
                    mesh.agentControl.cancelPendingAgentRestore()
                    path = [.browser(route)]
                },
                openConnections: {
                    mesh.agentControl.cancelPendingAgentRestore()
                    showConnection = true
                },
                connectionNotice: AnyView(MeshConnectionNotice(connection: mesh.connection)),
                homeLaunch: $homeLaunch)
            .navigationDestination(for: MobileRoute.self) { route in
                switch route {
                case .agent:
                    AgentScreen(model: mesh.agentControl, actions: actions, open: openAgent)
                case .browser(let route):
                    PhoneBrowserWorkspaceScreen(model: mesh.agentControl, route: route)
                }
            }
        }
        .tint(Theme.accentText)
        .sheet(isPresented: $showConnection, onDismiss: {
            if let machine = pendingHome { pendingHome = nil; homeLaunch = machine }
        }) {
            ConnectionView(mesh: mesh, openHome: { machine in pendingHome = machine; showConnection = false })
        }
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
        // Closing a computer, or its leaving the mesh, forgets it; the background keeps it.
        .onReceive(mesh.connection.$computer.dropFirst()) { computer in lastComputer = computer?.id ?? "" }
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
            PhonePush.shared.start()
        }
        .task {
            guard mesh.connection.computer == nil else { return }
            // Reopen the computer last open; with none, Devices is where one is chosen or a mesh joined.
            if let computer = mesh.membership.membership?.computers.first(where: { $0.id == lastComputer }) {
                mesh.connection.open(computer)
            } else { showConnection = true }
        }
    }

    // Inventory polls while the sidebar or an agent is on screen, not under a browser.
    private func updateInventoryVisibility() { mesh.agentControl.setInventoryVisible(path.last == nil || path.last == .agent) }
    private func openAgent(_ machine: AgentMachine, _ agent: ControlledAgent) {
        let control = mesh.agentControl
        control.open(machine: machine, agent: agent, context: control.contextToken)
        guard control.selected?.machine == machine.id && control.selected?.agent == agent.id else { return }
        if path.last != .agent { path = [.agent] }
    }
}
