import SwiftUI

/// The demo: the app's own screens over `DemoMachines`, with a model and saved state of their own,
/// so nothing of it reaches the real ones or outlives it.
struct DemoView: View {
    let connect: () -> Void
    let leave: () -> Void
    @StateObject private var control: AgentControlModel
    @StateObject private var actions: WorkspaceActions
    @State private var machines = DemoMachines()
    @State private var path: [MobileRoute] = []
    @Environment(\.scenePhase) private var scenePhase
    private let defaults: UserDefaults

    static let suite = "dev.purepoint.demo"

    init(connect: @escaping () -> Void, leave: @escaping () -> Void) {
        self.connect = connect
        self.leave = leave
        let defaults = UserDefaults(suiteName: Self.suite)!
        self.defaults = defaults
        _control = StateObject(wrappedValue: {
            // Left by a demo the app was closed in.
            defaults.removePersistentDomain(forName: Self.suite)
            return AgentControlModel(defaults: defaults, inventoryRefreshNanoseconds: 1_000_000_000)
        }())
        _actions = StateObject(wrappedValue: WorkspaceActions(defaults: defaults))
    }

    var body: some View {
        VStack(spacing: 0) {
            DemoBar(connect: connect, leave: leave).background(Theme.chrome.ignoresSafeArea(edges: .top))
            NavigationStack(path: $path) {
                HomeView(model: control, actions: actions, openAgent: open, openConnections: connect)
                    .navigationDestination(for: MobileRoute.self) { _ in AgentScreen(model: control, actions: actions, open: open) }
            }
        }
        .defaultAppStorage(defaults)
        .sheet(item: $actions.review) { launch in LaunchStatusSheet(model: control, actions: actions, launch: launch) }
        .onAppear {
            control.badgesIcon = false
            let machines = machines, roster = DemoContent.machines.map { MachineRoster.Machine(id: $0.id, name: $0.name) }
            control.transport(host: "demo", connected: true, service: DeviceMachines(
                sessionMachine: roster[0].id, roster: MachineRoster(roster), clients: { machines.client(for: $0) }))
            control.setRoster(roster, host: "demo")
            control.setInventoryVisible(true)
        }
        .onChange(of: path) { previous, next in
            if !previous.isEmpty, next.isEmpty, control.selected != nil { control.closeScreen() }
        }
        .onChange(of: scenePhase) { _, phase in if phase != .inactive { control.setInventoryForeground(phase == .active) } }
        .onDisappear {
            // Ends the reads under way first, or one could still save what it found.
            control.transport(host: "demo", connected: false)
            control.revokeAccess()
            defaults.removePersistentDomain(forName: Self.suite)
        }
    }

    private func open(_ machine: AgentMachine, _ agent: ControlledAgent) {
        control.open(machine: machine, agent: agent, context: control.contextToken)
        if control.selected?.agent == agent.id, path.last != .agent { path = [.agent] }
    }
}
