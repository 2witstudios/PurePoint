import SwiftUI

/// A simulator tab on the iPhone: the shared `SimView` over this app's connection to the machine.
/// Leaving the screen or the app closes the stream, and coming back opens it again.
struct PhoneSimulatorView: View {
    @ObservedObject var model: AgentControlModel
    let machine: String
    let project: String
    /// The simulator the layout names; nil while the tab is still choosing one.
    let simId: String?
    let name: String?
    /// Agents of the simulator's workspace, in layout order.
    var agents: [String] = []
    @State private var session: SimSession?
    @State private var visible = false
    @Environment(\.scenePhase) private var scenePhase

    private var found: AgentMachine? { model.machines.first { $0.id == machine } }

    var body: some View {
        Group {
            if let session {
                SimView(
                    session: session, mayDrive: model.permission(on: machine) == .control, machineName: found?.name,
                    agentName: { id in found?.agents.first { $0.id == id }?.displayName },
                    chat: { model.simulatorChat(on: machine, among: agents) })
            } else {
                Text("Not connected to that machine.").font(.subheadline).foregroundStyle(Theme.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .tint(Theme.ink)
        .background(Theme.ground)
        .onAppear {
            visible = true
            connect()
            if scenePhase == .active { session?.start() }
        }
        .onDisappear {
            visible = false
            session?.stop()
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { if visible { session?.start() } } else if phase == .background { session?.stop() }
        }
        .onChange(of: model.contextToken) { connect() }
        .onChange(of: simId) { _, simId in session?.follow(simId, name: name) }
    }

    /// Makes the session, or moves it to the app's new connection.
    private func connect() {
        guard let client = model.daemon(for: machine) else { return }
        if let session {
            if visible, scenePhase != .background { session.reconnect(over: client) } else { session.use(client) }
        } else {
            // Another simulator chosen here is shown here; the saved layout stays the desktop's.
            session = SimSession(client: client, projectRoot: project, simId: simId, name: name, onChoice: { _, _ in })
            if visible, scenePhase == .active { session?.start() }
        }
    }
}

/// A saved workspace that holds browser or simulator tabs and no agent, opened from its sidebar row (PHBR-12).
struct PhoneViewerRoute: Hashable {
    let machine: String
    let project: String
    let workspaceId: String
}

/// The screen of a workspace without an agent: its browser and simulator tabs, one shown at a time.
struct PhoneViewerWorkspaceScreen: View {
    @ObservedObject var model: AgentControlModel
    let route: PhoneViewerRoute
    /// Nil until the layout is read.
    @State private var tabs: [AgentWorkspaceLayout.Tab]?
    @State private var selected: Int?
    @State private var error: String?

    private func label(_ tab: AgentWorkspaceLayout.Tab, _ index: Int, of count: Int) -> String {
        if tab.kind == "simulator" { return tab.simName ?? "Simulator" }
        if let url = tab.url, !url.isEmpty { return PhoneBrowserAddress.host(of: url) }
        return count > 1 ? "Browser \(index + 1)" : "Browser"
    }

    var body: some View {
        let tabs = tabs ?? []
        let current = tabs.first { $0.id == selected } ?? tabs.first
        VStack(spacing: 0) {
            if tabs.count > 1 {
                Picker("Tab", selection: Binding(get: { current?.id ?? 0 }, set: { selected = $0 })) {
                    ForEach(Array(tabs.enumerated()), id: \.element.id) { index, tab in
                        Text(label(tab, index, of: tabs.count)).tag(tab.id)
                    }
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Theme.chrome)
            }
            if let current {
                let place = BrowserPlace(
                    machine: route.machine, project: route.project, workspace: route.workspaceId, surface: current.id)
                if let browserTab = current.browserTab {
                    PhoneBrowserView(model: model, place: place, tabId: browserTab, url: current.url).id(place)
                } else {
                    PhoneSimulatorView(
                        model: model, machine: route.machine, project: route.project,
                        simId: current.simId, name: current.simName)
                        .id(place)
                }
            } else if let error {
                message(error) { Button("Try Again") { Task { await load() } }.buttonStyle(.bordered).tint(Theme.ink) }
            } else if self.tabs == nil, model.connected {
                ProgressView("Opening…").tint(Theme.muted).foregroundStyle(Theme.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                message(self.tabs == nil ? "Not connected to that machine." : "This workspace has no browser or simulator open.") {}
            }
        }
        .background(Theme.ground)
        .navigationTitle(current?.kind == "simulator" ? "Simulator" : "Browser")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.chrome, for: .navigationBar).toolbarBackground(.visible, for: .navigationBar)
        .task(id: model.connected) { await load() }
    }

    private func load() async {
        guard model.connected else { return }
        do {
            let layout = try await model.workspaceLayout(machine: route.machine, project: route.project, workspaceId: route.workspaceId)
            tabs = layout.panes.flatMap(\.tabs).filter { $0.browserTab != nil || $0.simId != nil }
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func message(_ text: String, @ViewBuilder action: () -> some View) -> some View {
        VStack(spacing: 12) {
            Text(text).font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            action()
        }
        .padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
