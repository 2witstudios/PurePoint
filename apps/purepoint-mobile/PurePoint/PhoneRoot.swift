import Combine
import SwiftUI
import UIKit

/// Screens pushed over the sidebar home.
enum MobileRoute: Hashable { case pointGuard, history, agent, browser(PhoneBrowserRoute) }

/// App root: the open mesh computer's sidebar is the home screen; its Point Guard, history and agents
/// push over it. Devices opens a computer (C47). The root owns the device's mesh (`DeviceMesh`), which
/// holds the one `pu-device/1` session and drives the agent model; the Point Guard chat (`chat`) is
/// a client of that session (`DeviceMesh.client`) and nothing else here depends on it.
struct PhoneRootView: View {
    @StateObject private var chat: ChatModel
    @StateObject private var actions = WorkspaceActions()
    @StateObject private var mesh = DeviceMesh()
    @MainActor init(chat: ChatModel? = nil) { _chat = StateObject(wrappedValue: chat ?? ChatModel()) }
    /// The computer last opened, reopened at launch.
    @AppStorage("mesh.lastComputer") private var lastComputer = ""
    @Environment(\.scenePhase) private var scenePhase
    @State private var path: [MobileRoute] = []
    @State private var showConnection = false
    /// The computer whose Home Devices asked to open: its launch sheet opens once Devices has
    /// closed (MESH-ONE).
    @State private var pendingHome: AgentMachine?
    @State private var homeLaunch: AgentMachine?
    @State private var showPhotos = false
    @State private var showFiles = false
    @State private var dialogSelection = 0
    @State private var presentedDialog: ExtensionDialog?

    var body: some View {
        NavigationStack(path: $path) {
            HomeView(
                model: mesh.agentControl, actions: actions,
                pointGuardStatus: chat.statusLabel, pointGuardTone: chat.statusTone,
                openPointGuard: {
                    mesh.agentControl.cancelPendingAgentRestore()
                    path = [.pointGuard]
                },
                openAgent: openAgent,
                openBrowser: { route in
                    mesh.agentControl.cancelPendingAgentRestore()
                    path = [.browser(route)]
                },
                openConnections: {
                    mesh.agentControl.cancelPendingAgentRestore()
                    showConnection = true
                },
                showsPointGuard: chat.demo || chat.served,
                connectionNotice: chat.demo ? nil : AnyView(MeshConnectionNotice(connection: mesh.connection)),
                homeLaunch: $homeLaunch)
            .navigationDestination(for: MobileRoute.self) { route in
                switch route {
                case .pointGuard:
                    PointGuardRouteView(model: chat, showPhotos: $showPhotos, showFiles: $showFiles,
                                     openHistory: openHistory, openConnection: { showConnection = true })
                case .history:
                    ConversationView(model: chat, selection: chat.selectionToken, closeOverlay: { if path.last == .history { path.removeLast() } })
                case .agent:
                    AgentScreen(model: mesh.agentControl, actions: actions, open: openAgent)
                case .browser(let route):
                    PhoneBrowserWorkspaceScreen(model: mesh.agentControl, route: route)
                }
            }
        }
        .tint(Theme.accentText)
        .sheet(isPresented: $showConnection, onDismiss: {
            if let machine = pendingHome { pendingHome = nil; homeLaunch = machine } else { presentPendingDialog() }
        }) {
            ConnectionView(mesh: mesh, openHome: { machine in pendingHome = machine; showConnection = false })
        }
        .sheet(item: dialogBinding) { dialog in ExtensionDialogView(model: chat, dialog: dialog, selection: dialogSelection) }
        .sheet(item: $actions.review, onDismiss: presentPendingDialog) { launch in LaunchStatusSheet(model: mesh.agentControl, actions: actions, launch: launch) }
        .onChange(of: chat.snapshot?.dialogs.first?.id) { _, _ in
            if chat.snapshot?.dialogs.first != nil && (showPhotos || showFiles) {
                showPhotos = false; showFiles = false
                let token = chat.selectionToken
                Task { try? await Task.sleep(nanoseconds: 400_000_000); if chat.isSelected(token) { presentPendingDialog() } }
            } else { presentPendingDialog() }
        }
        .onChange(of: chat.chatGrant) { _, grant in
            if !grant.canRead { path.removeAll { $0 == .history } }
            presentPendingDialog()
        }
        .onChange(of: chat.selectionToken) { _, _ in
            presentedDialog = nil; showPhotos = false; showFiles = false; path = []
        }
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
        .onChange(of: scenePhase) { _, phase in guard phase != .inactive else { return }; setForeground(phase == .active) }
        .task {
            while !Task.isCancelled {
                mesh.agentControl.updateSignalBadge()
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
            }
        }
        .onReceive(mesh.connection.$status.combineLatest(mesh.connection.$computer)) { status, computer in
            chat.show(status, computer: computer)
        }
        // Closing a computer, or its leaving the mesh, forgets it; the background keeps it.
        .onReceive(mesh.connection.$computer.dropFirst()) { computer in lastComputer = computer?.id ?? "" }
        .onReceive(mesh.$session) { session in if !chat.demo { PhonePush.shared.connected(session) } }
        .onAppear {
            LaunchLog.logger.notice("Chat view appeared"); updateInventoryVisibility()
            if !chat.demo {
                mesh.client = chat
                mesh.membership.resumePendingJoin()
                PhonePush.shared.mesh = mesh
                PhonePush.shared.start()
            }
        }
        .task {
            guard !chat.demo, mesh.connection.computer == nil else { return }
            // Reopen the computer last open; with none, Devices is where one is chosen or a mesh joined.
            if let computer = mesh.membership.membership?.computers.first(where: { $0.id == lastComputer }) {
                mesh.connection.open(computer)
            } else { showConnection = true }
        }
    }

    private func setForeground(_ active: Bool) {
        chat.setForeground(active); mesh.setForeground(active)
    }
    // Inventory polls while the sidebar or an agent is on screen, not under Point Guard.
    private func updateInventoryVisibility() { mesh.agentControl.setInventoryVisible(path.last == nil || path.last == .agent) }
    private func openAgent(_ machine: AgentMachine, _ agent: ControlledAgent) {
        let control = mesh.agentControl
        control.open(machine: machine, agent: agent, context: control.contextToken)
        guard control.selected?.machine == machine.id && control.selected?.agent == agent.id else { return }
        if path.last != .agent { path = [.agent] }
    }
    private func openHistory() {
        guard chat.chatGrant.canRead else { return }
        if path.last != .history { path.append(.history) }
        let token = chat.selectionToken
        Task { await chat.loadConversations(selection: token) }
    }
    private func presentPendingDialog() {
        // Read-only phones cannot answer extension requests; the computer or a Send phone does.
        guard chat.chatGrant.canSend else { presentedDialog = nil; return }
        guard !showConnection, !showPhotos, !showFiles, actions.review == nil else { return }
        dialogSelection = chat.selectionToken; presentedDialog = chat.snapshot?.dialogs.first
    }
    private var dialogBinding: Binding<ExtensionDialog?> {
        Binding(get: { presentedDialog }, set: { newValue in
            let previous = presentedDialog
            let token = dialogSelection
            presentedDialog = newValue
            if newValue == nil, let previous, chat.snapshot?.dialogs.contains(where: { $0.id == previous.id }) == true { Task { await chat.answer(previous, cancelled: true, selection: token) } }
        })
    }
}
