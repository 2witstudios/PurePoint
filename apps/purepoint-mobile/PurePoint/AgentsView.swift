import SwiftUI
import UIKit
import PhotosUI
import UniformTypeIdentifiers

// MARK: - Theme

/// The dark workspace palette.
enum Theme {
    static let ground = AgentControlTheme.ground
    static let chrome = AgentControlTheme.chrome
    static let surface = AgentControlTheme.surface
    static let cardBackground = surface
    static let raised = AgentControlTheme.raised
    static let bubble = Color(hex: 0x26262B)
    static let ink = AgentControlTheme.ink
    static let muted = AgentControlTheme.muted
    static let faint = Color(hex: 0x7C7C85)
    static let line = AgentControlTheme.line
    static let accent = AgentControlTheme.accent
    static let accentText = AgentControlTheme.accentText
    static let online = Color(hex: 0x30D158)
    static let offline = Color(hex: 0xFF453A)
    static let warning = AgentControlTheme.warning
    static let danger = AgentControlTheme.danger
    static let mono = Font.system(.caption, design: .monospaced)
    static let terminalBackground = AgentControlTheme.terminalBackground
}

/// The phone workspace uses the dark sidebar palette. The app fixes its appearance to dark.
enum WorkspaceSidebarPalette {
    static let background = Color(hex: 0x1F1F21)
    static let text = Color(hex: 0xDEDEE3)
    static let secondaryText = Color(hex: 0xA6A6AE)
    static let icon = Color(hex: 0x8E8E97)
    static let projectIcon = Color(hex: 0xD68A47)
    static let selection = Theme.accent.opacity(0.18)
    static let hover = Color.white.opacity(0.045)
    static let success = Color(hex: 0x74BD8F)
    static let error = Color(hex: 0xF0837B)
    /// Each computer's color, by `PhoneCheckoutLocation.hue`, as the desktops draw it
    /// (`Theme.computerBlue`…`computerMagenta`). Never orange or red.
    static func computer(_ hue: Int) -> Color {
        let colors: [UInt32] = [0x5A9CF0, 0x4FC2AE, 0xB67EEB, 0xEB7A9A, 0xE0BE5A, 0x7CC65A, 0x7D86EE, 0xCC7AD6]
        return Color(hex: colors[hue % colors.count])
    }
}

/// The color of a sidebar status label's icon.
private func statusColor(_ label: String) -> Color {
    switch label {
    case "Permission", "Question", "Dialog", "Working": Theme.accent
    case "Finished", "Done", "Running": WorkspaceSidebarPalette.success
    case "Error": WorkspaceSidebarPalette.error
    default: WorkspaceSidebarPalette.icon
    }
}

extension ControlledAgent {
    var phaseLabel: String? { phase?.replacingOccurrences(of: "_", with: " ") }
    var shortIdleLabel: String? { idleSeconds == nil ? nil : idleLabel }
    func tone(available: Bool) -> Color {
        statusColor(sidebarStatus(available: available).label)
    }
}

/// An agent's state as one icon; the phone has no room for the word, which VoiceOver reads.
private struct WorkspaceAgentStatus: View {
    let agent: ControlledAgent
    let available: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let state = agent.sidebarStatus(available: available, now: context.date)
            let status = state.label
            let color = statusColor(status)
            Group {
                switch status {
                case "Working":
                    TimelineView(.animation(paused: reduceMotion)) { frame in
                        Circle().trim(from: 0, to: 0.75)
                            .stroke(color, style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
                            .rotationEffect(.degrees(reduceMotion ? 0 : frame.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1.1) * 360 / 1.1))
                    }
                    .frame(width: 10, height: 10)
                case "Question", "Dialog": glyph("questionmark", color: color)
                case "Permission": glyph("exclamationmark", color: color)
                case "Finished", "Done": glyph("checkmark", color: color)
                case "Error": glyph("xmark", color: color)
                case "Idle": glyph("circle", color: color)
                case "Suspended": glyph("pause.fill", color: color)
                case "Stopped": glyph("square", color: color)
                case "Unavailable": glyph("wifi.slash", color: color)
                default: StatusDot(color: color)
                }
            }
            .frame(width: 14)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Agent state: \(state.accessibilityDescription)")
        }
    }

    private func glyph(_ symbol: String, color: Color) -> some View {
        Image(systemName: symbol).font(.system(size: 11, weight: .bold)).foregroundStyle(color)
    }
}

private struct WorkspaceSidebarButtonStyle: ButtonStyle {
    var selected = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(
            selected ? WorkspaceSidebarPalette.selection
                : configuration.isPressed ? WorkspaceSidebarPalette.hover : .clear,
            in: RoundedRectangle(cornerRadius: 7))
    }
}

/// A workspace's pane and tab counts, drawn as the desktop sidebar does: panes when there
/// is more than one, tabs when some pane stacks more than one.
private struct WorkspaceCounts: View {
    let panes: Int
    let tabs: Int

    static func descriptions(panes: Int, tabs: Int) -> [String] {
        (panes > 1 ? ["\(panes) panes"] : []) + (tabs > panes ? ["\(tabs) tabs"] : [])
    }

    var body: some View {
        HStack(spacing: 6) {
            if panes > 1 { count("rectangle.split.2x2", panes) }
            if tabs > panes { count("square.stack", tabs) }
        }
        .accessibilityHidden(true)
    }

    private func count(_ symbol: String, _ value: Int) -> some View {
        HStack(spacing: 2) {
            Image(systemName: symbol).font(.system(size: 9))
            Text("\(value)").font(.caption2)
        }
        .foregroundStyle(WorkspaceSidebarPalette.secondaryText)
        .fixedSize()
    }
}

struct StatusDot: View {
    let color: Color
    var size: CGFloat = 7
    var body: some View { Circle().fill(color).frame(width: size, height: size).accessibilityHidden(true) }
}

/// The ringed PurePoint mark on the Devices hero.
struct LogoRing: View {
    var size: CGFloat = 64
    var body: some View {
        Image("PurePointLogo").resizable().scaledToFit().frame(width: size * 0.56, height: size * 0.56)
            .frame(width: size, height: size)
            .background(Color(hex: 0x1F1F23), in: Circle())
            .overlay(Circle().stroke(Color.white.opacity(0.09), lineWidth: 1))
            .background(Circle().fill(Theme.ground.opacity(0.9)).padding(-size * 0.08))
            .accessibilityHidden(true)
    }
}

// MARK: - Workspace actions

/// Where a New, Rename or Stop applies. The project root has no worktree.
struct WorkspaceTarget: Identifiable, Equatable {
    let host: String
    let machine: String
    let machineName: String
    let project: String
    let projectName: String
    var worktree: String? = nil
    var branch: String? = nil
    var isMachineHome = false
    var placement: AgentWorkspacePlacement? = nil
    var id: String { WorkspaceLocation.key([host, machine, project, worktree ?? ""]) }
    var path: String { [machineName, projectName, branch ?? "root"].joined(separator: " · ") }

    /// This place on `checkout`'s computer: itself when it is already there, else the project's main
    /// checkout there. A worktree and a workspace's tabs belong to their own computer.
    func at(_ checkout: PhoneProjectCheckout) -> Self {
        guard checkout.machine.id != machine else { return self }
        return Self(host: host, machine: checkout.machine.id, machineName: checkout.machine.name,
                    project: checkout.project.id, projectName: checkout.project.name)
    }

    static func forAgent(_ agent: ControlledAgent, machine: AgentMachine, host: String) -> Self? {
        guard let project = agent.projectRoot else { return nil }
        if let home = machine.machineHome, home.id == project {
            guard home.available, agent.worktreeId == nil else { return nil }
            return Self(host: host, machine: machine.id, machineName: machine.name,
                        project: project, projectName: "Home", isMachineHome: true)
        }
        guard let registered = machine.registeredProjects?.first(where: { $0.id == project && $0.available })
        else { return nil }
        let worktree = machine.worktrees?.first { $0.projectId == project && $0.id == agent.worktreeId && $0.status == "active" }
        guard agent.worktreeId == nil || worktree != nil else { return nil }
        return Self(host: host, machine: machine.id, machineName: machine.name, project: project, projectName: registered.name,
                    worktree: worktree?.id, branch: worktree?.branch)
    }
}

extension WorkspaceProject {
    /// Unavailable because its `.pu` worktree manifest predates the current format: the
    /// daemon's inventory error then points at `pu migrate-worktrees`, which Convert… runs.
    var needsWorktreeMigration: Bool { !available && error?.contains("migrate-worktrees") == true }
}

/// One launch or management request. It is saved before dispatch and kept while its outcome is uncertain.
struct QuickLaunch: Codable, Identifiable, Equatable {
    let id: String
    let host: String
    let machine: String
    let machineName: String
    let project: String
    let projectName: String
    let worktree: String?
    let branch: String?
    let kind: String
    let label: String
    var agentType: String? = nil
    var presetId: String? = nil
    var name: String? = nil
    var agentId: String? = nil
    var placement: AgentWorkspacePlacement? = nil
    /// New worktrees: fetch the base from the remote first (C6), and the explicit choice to use
    /// the local tip after a failed fetch.
    var fetchBase: Bool? = nil
    var allowLocalBase: Bool? = nil
    /// Worktree conversion: `true` converts; otherwise it only previews.
    var apply: Bool? = nil
    /// In the machine's Home rather than a project.
    var home: Bool? = nil
    var state = "pending"
    var message: String? = nil
    /// Set once the person refreshed the authoritative workspace after an uncertain outcome.
    var reviewed = false
    var opensAgent: Bool { kind == "spawn" || kind == "terminal" }
    /// The same new worktree, as a new request that starts from the local base at the tip shown,
    /// without fetching (C6 Rev 2.1: `fetch_base: false, allow_local_base: true`).
    func usingLocalBase(id: String) -> Self {
        Self(id: id, host: host, machine: machine, machineName: machineName, project: project, projectName: projectName,
             worktree: worktree, branch: branch, kind: kind, label: label, name: name, fetchBase: false, allowLocalBase: true)
    }
    /// Launches that create work; an unconfirmed one must be reviewed before another runs in the same place.
    var createsWork: Bool { opensAgent || kind == "createWorktree" }
    /// Succeeded or failed are final; anything else may still have committed on the computer.
    var settled: Bool { state == "succeeded" || state == "failed" }
    var clearable: Bool { settled || reviewed }
    var where_: String { [machineName, projectName, branch ?? "root"].joined(separator: " / ") }
    var title: String {
        switch kind {
        case "spawn", "terminal": return "Starting \(label)"
        case "createWorktree": return "Creating \(name ?? "worktree")"
        case "rename": return "Renaming \(label)"
        case "stop": return "Removing \(label)"
        case "removeProject", "removeWorktreeLocal": return "Removing \(label)"
        case "migrateWorktrees": return "Converting \(label)"
        default: return label
        }
    }
    /// What the machine is asked; nil for a saved launch that is missing what it needs.
    var request: WorkspaceRequest? {
        let action: WorkspaceRequest.Action
        switch kind {
        case "spawn":
            guard let agentType else { return nil }
            action = .spawn(agentType: agentType, preset: presetId, worktree: worktree, placement: placement)
        case "terminal": action = .terminal(worktree: worktree, placement: placement)
        case "createWorktree":
            guard let name else { return nil }
            // A child starts from its parent; the local-base choice never fetches either (C6 Rev 2.1).
            action = .createWorktree(name: name, parent: worktree, base: worktree != nil ? .local : allowLocalBase == true ? .localTip : fetchBase == true ? .fetched : .local)
        case "rename":
            guard let agentId, let name else { return nil }
            action = .rename(agent: agentId, name: name)
        case "stop":
            guard let agentId else { return nil }
            action = .stop(agent: agentId)
        case "removeProject": action = .removeProject
        case "migrateWorktrees": action = .migrateWorktrees(apply: apply == true)
        case "removeWorktreeLocal":
            guard let worktree else { return nil }
            action = .removeWorktreeLocal(worktree: worktree)
        default: return nil
        }
        return WorkspaceRequest(id: id, machine: machine, project: project, home: home == true, action: action)
    }
}

/// Runs one-tap workspace operations. Every request is persisted before the first dispatch,
/// and an unconfirmed one stays visible until the person checks or dismisses it; nothing is resent.
@MainActor final class WorkspaceActions: ObservableObject {
    @Published private(set) var launches: [QuickLaunch] = []
    @Published var review: QuickLaunch?
    @Published var failure: String?
    /// A new worktree whose base could not be fetched (C6): nothing was created, and the person
    /// may choose to start from the local tip instead. Never retried automatically.
    struct FetchRetry: Identifiable, Equatable {
        let launch: QuickLaunch
        let failure: WorkspaceOperation.FetchFailure
        var id: String { launch.id }
    }
    @Published var fetchRetry: FetchRetry?
    /// A worktree conversion previewed and awaiting the person's confirmation.
    struct Conversion: Identifiable, Equatable {
        let launch: QuickLaunch
        let migration: WorkspaceOperation.WorktreeMigration
        var id: String { launch.id }
        var title: String { "Convert worktrees for \(launch.projectName)?" }
        var message: String {
            let count = migration.worktrees.count
            let what = count == 0 ? "this project's manifest" : "\(count) worktree\(count == 1 ? "" : "s")"
            let backup = migration.backup.map { " at \($0)" } ?? ""
            return "PurePoint will convert \(what) on \(launch.machineName) to the current format. The original manifest is kept as a backup\(backup)."
        }
        /// The conversion itself: a new, confirmed request for the same project.
        func applying(id: String) -> QuickLaunch {
            QuickLaunch(id: id, host: launch.host, machine: launch.machine, machineName: launch.machineName, project: launch.project,
                        projectName: launch.projectName, worktree: nil, branch: nil, kind: "migrateWorktrees", label: launch.label, apply: true)
        }
    }
    @Published var conversion: Conversion?
    /// A converted project whose waiting agents recover only when PurePoint relaunches on its computer.
    @Published var convertedNeedingRelaunch: QuickLaunch?
    private let defaults: UserDefaults
    private static let key = "pi.quickLaunch.v1"

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        AgentStateMigration.run(defaults)
        if let data = defaults.data(forKey: Self.key), let saved = try? JSONDecoder().decode([QuickLaunch].self, from: data) {
            // A launch still pending at relaunch was never confirmed.
            launches = saved.map { var launch = $0; if launch.state == "pending" { launch.state = "uncertain"; launch.message = "PurePoint closed before the machine confirmed." }; return launch }
        }
    }

    /// Opens the review sheet after any sheet or alert that triggered it has finished closing.
    func presentReview(_ launch: QuickLaunch) {
        Task { try? await Task.sleep(nanoseconds: 450_000_000); review = launches.first { $0.id == launch.id } }
    }
    var unresolved: [QuickLaunch] { launches.filter { $0.state != "pending" } }
    /// The in-flight or unreviewed request that blocks another launch at this place, if any.
    func blocking(_ target: WorkspaceTarget) -> QuickLaunch? {
        launches.first { $0.createsWork && !$0.clearable && $0.host == target.host && $0.machine == target.machine && $0.project == target.project && $0.worktree == target.worktree }
    }
    func starting(machine: String, project: String, worktree: String?) -> [QuickLaunch] {
        launches.filter { $0.state == "pending" && $0.opensAgent && $0.machine == machine && $0.project == project && $0.worktree == worktree }
    }

    private func save() -> Bool {
        guard let data = try? JSONEncoder().encode(launches) else { return false }
        defaults.set(data, forKey: Self.key)
        return defaults.data(forKey: Self.key) == data
    }
    private func update(_ launch: QuickLaunch) {
        if let index = launches.firstIndex(where: { $0.id == launch.id }) { launches[index] = launch }
        _ = save()
    }
    func dismiss(_ launch: QuickLaunch) {
        launches.removeAll { $0.id == launch.id }
        if review?.id == launch.id { review = nil }
        _ = save()
    }

    func run(_ launch: QuickLaunch, model: AgentControlModel, open: @escaping (AgentMachine, ControlledAgent) -> Void) {
        guard let request = launch.request, model.canManage(launch.machine), model.hostIdentity == launch.host else {
            failure = "Managing workspaces needs Full access for this phone, set in Settings › Machines & devices on a machine in your mesh."; return
        }
        if launch.createsWork, let blocker = blocking(WorkspaceTarget(host: launch.host, machine: launch.machine, machineName: launch.machineName, project: launch.project, projectName: launch.projectName, worktree: launch.worktree)) {
            if blocker.state == "pending" { failure = "\(blocker.title) is still in progress here." } else { presentReview(blocker) }
            return
        }
        launches.append(launch)
        guard save() else {
            launches.removeAll { $0.id == launch.id }
            failure = "Could not save the request on this iPhone. Nothing was sent."; return
        }
        let context = model.contextToken
        Task {
            var result = launch
            do {
                let receipt = try await model.workspaceRequest(request)
                result.state = receipt.state; result.message = receipt.message
                if receipt.state == "succeeded" {
                    dismiss(result)
                    if let warning = receipt.message {
                        failure = warning
                    }
                    // The model refreshed after the request: an already converted project needs nothing more.
                    if launch.kind == "migrateWorktrees", let migration = receipt.detail?.migration, model.contextToken == context {
                        if !migration.applied, !migration.alreadyMigrated {
                            conversion = Conversion(launch: launch, migration: migration)
                        } else if migration.applied, migration.recoveryNeeded {
                            convertedNeedingRelaunch = launch
                        }
                    }
                    if launch.opensAgent, let agentId = receipt.detail?.agentId, model.contextToken == context,
                       let machine = model.machines.first(where: { $0.id == launch.machine }),
                       let agent = machine.agents.first(where: { $0.id == agentId }) { open(machine, agent) }
                    return
                }
                if receipt.state == "failed" {
                    dismiss(result)
                    if let fetchFailed = receipt.detail?.fetchFailed, launch.kind == "createWorktree",
                       PhoneWorktreeLocations.useLocalTitle(fetchFailed) != nil {
                        fetchRetry = FetchRetry(launch: launch, failure: fetchFailed)
                    } else {
                        failure = receipt.message ?? "\(launch.title) failed."
                    }
                    return
                }
            } catch {
                result.state = "uncertain"; result.message = error.localizedDescription
            }
            update(result)
            review = result
        }
    }

    /// Converts the previewed project's worktrees after the person confirmed.
    func convert(_ conversion: Conversion, model: AgentControlModel, open: @escaping (AgentMachine, ControlledAgent) -> Void) {
        self.conversion = nil
        run(conversion.applying(id: UUID().uuidString), model: model, open: open)
    }

    /// The explicit "Use local <base> at <sha>" choice after a failed fetch: a new request.
    func useLocalBase(_ retry: FetchRetry, model: AgentControlModel, open: @escaping (AgentMachine, ControlledAgent) -> Void) {
        fetchRetry = nil
        run(retry.launch.usingLocalBase(id: UUID().uuidString), model: model, open: open)
    }

    /// Only its own mesh can show how it ended.
    static let otherHostMessage = "This request was made in another mesh."

    /// Refreshes the authoritative workspace; only a complete read of the project lets the person clear the request.
    func reviewWorkspace(_ launch: QuickLaunch, model: AgentControlModel) async {
        guard model.hostIdentity == launch.host else { failure = Self.otherHostMessage; return }
        guard await model.refreshWorkspaceForReview(
            machine: launch.machine, project: launch.project, removed: launch.kind == "removeProject"),
              model.hostIdentity == launch.host else {
            failure = "A complete, current workspace could not be loaded. Reconnect or retry before launching here again."; return
        }
        var updated = launch; updated.reviewed = true
        update(updated); if review?.id == launch.id { review = updated }
    }
}

/// Text-field alerts and the stop confirmation shared by the sidebar and the agent screen.
struct AgentManagement: ViewModifier {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    @Binding var renaming: AgentShortcut?
    @Binding var stopping: AgentShortcut?
    @Binding var creatingWorktree: WorkspaceTarget?
    let open: (AgentMachine, ControlledAgent) -> Void
    @State private var name = ""

    func body(content: Content) -> some View {
        content
            .alert("Rename agent", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
                TextField("Agent name", text: $name)
                Button("Cancel", role: .cancel) { renaming = nil }
                Button("Rename") {
                    if let entry = renaming, let launch = Self.request("rename", entry, model: model, name: name) { actions.run(launch, model: model, open: open) }
                    renaming = nil
                }.disabled(!Self.validName(name))
            } message: { Text(renaming.map { "\($0.agent.displayName) on \($0.machine.name)" } ?? "") }
            .sheet(item: $creatingWorktree) { target in
                NewWorktreeSheet(model: model, actions: actions, target: target, open: open) { creatingWorktree = nil }
            }
            .confirmationDialog(
                actions.fetchRetry.map { "Couldn't fetch \($0.failure.base) on \($0.launch.machineName)" } ?? "",
                isPresented: Binding(get: { actions.fetchRetry != nil }, set: { if !$0 { actions.fetchRetry = nil } }),
                titleVisibility: .visible
            ) {
                if let retry = actions.fetchRetry, let title = PhoneWorktreeLocations.useLocalTitle(retry.failure) {
                    Button(title) { actions.useLocalBase(retry, model: model, open: open) }
                }
                Button("Cancel", role: .cancel) { actions.fetchRetry = nil }
            } message: {
                Text(actions.fetchRetry.map { "\($0.failure.reason)\n\nNothing was created. The local branch may be behind the remote." } ?? "")
            }
            .confirmationDialog(stopping.map { "Remove \($0.agent.displayName)?" } ?? "", isPresented: Binding(get: { stopping != nil }, set: { if !$0 { stopping = nil } }), titleVisibility: .visible) {
                Button("Remove agent", role: .destructive) {
                    if let entry = stopping, let launch = Self.request("stop", entry, model: model) { actions.run(launch, model: model, open: open) }
                    stopping = nil
                }
            } message: {
                Text(stopping.map { "On \($0.machine.name) in \(Self.projectName($0)). This ends its session. Other agents keep running." } ?? "")
            }
            .onChange(of: renaming?.id) { _, _ in name = renaming?.agent.displayName ?? "" }
    }

    static func validName(_ name: String) -> Bool {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return !trimmed.isEmpty && trimmed.utf8.count <= 80 && !trimmed.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
    }
    static func projectName(_ entry: AgentShortcut) -> String {
        entry.agent.projectRoot.map { URL(fileURLWithPath: $0).lastPathComponent } ?? "an unknown project"
    }
    static func request(_ kind: String, _ entry: AgentShortcut, model: AgentControlModel, name: String? = nil) -> QuickLaunch? {
        guard let project = entry.agent.projectRoot else { return nil }
        let projectName = entry.machine.machineHome?.id == project ? "Home"
            : entry.machine.registeredProjects?.first { $0.id == project }?.name ?? URL(fileURLWithPath: project).lastPathComponent
        let branch = entry.machine.worktrees?.first { $0.projectId == project && $0.id == entry.agent.worktreeId }?.branch
        return QuickLaunch(id: UUID().uuidString, host: entry.scope.host, machine: entry.machine.id, machineName: entry.machine.name, project: project, projectName: projectName, worktree: entry.agent.worktreeId, branch: branch, kind: kind, label: entry.agent.displayName, name: name?.trimmingCharacters(in: .whitespacesAndNewlines), agentId: entry.agent.id, home: projectName == "Home" && entry.machine.machineHome?.id == project ? true : nil)
    }
}

// MARK: - New worktree

/// Names a new worktree and picks where it runs (MESH-PROJ.5): any computer with a checkout of
/// the project, defaulting to the last one chosen for it. A child worktree runs beside its parent.
struct NewWorktreeSheet: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let target: WorkspaceTarget
    let open: (AgentMachine, ControlledAgent) -> Void
    let close: () -> Void
    var defaults: UserDefaults = .standard
    @State private var name = ""
    @State private var machine = ""

    private var group: PhoneProjectGroup? {
        PhoneWorktreeLocations.group(
            machine: target.machine, project: target.project,
            in: PhoneProjectGrouping.groups(model.machines, connected: model.connected))
    }
    /// A child worktree stays at its parent's computer; otherwise the person picks.
    private var picksLocation: Bool { target.worktree == nil && group != nil }
    private var chosen: PhoneProjectCheckout? {
        guard let group else { return nil }
        return group.checkouts.first { $0.machine.id == machine } ?? group.checkouts.first { $0.machine.id == target.machine }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section { TextField("Worktree name", text: $name).textInputAutocapitalization(.never).autocorrectionDisabled() }
                if picksLocation, let group {
                    Section {
                        Picker("Location", selection: $machine) {
                            ForEach(PhoneWorktreeLocations.choices(group)) { checkout in
                                Text(checkout.isReachable ? checkout.location.name : "\(checkout.location.name) (offline)")
                                    .tag(checkout.machine.id)
                                    .selectionDisabled(!checkout.isReachable)
                            }
                        }
                    } footer: { Text(baseNote) }
                } else {
                    Section { } footer: { Text(target.path) }
                }
            }
            .navigationTitle("New worktree").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", action: close) }
                ToolbarItem(placement: .confirmationAction) { Button("Create", action: create).disabled(!canCreate) }
            }
        }
        .presentationDetents([.medium])
        .onAppear {
            // The row that opened the sheet is the starting choice; the project row opens at the
            // remembered location (HomeView resolves it before presenting).
            machine = target.machine
        }
    }

    private var canCreate: Bool {
        AgentManagement.validName(name) && model.canManage(chosen?.machine.id ?? target.machine) && (!picksLocation || chosen?.isReachable == true)
    }

    private var baseNote: String {
        guard let checkout = chosen else { return "" }
        if checkout.project.identity?.remoteKey == nil {
            return "No remote: the worktree starts from \(checkout.location.name)'s local base branch."
        }
        if PhoneWorktreeLocations.fetchesBase(checkout) {
            return "\(checkout.location.name) fetches the base branch from the remote first."
        }
        return "\(checkout.location.name) can't fetch first until its PurePoint is updated, so the worktree starts from its local base branch."
    }

    private func create() {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if picksLocation, let group, let checkout = chosen {
            PhoneWorktreeLocations.remember(checkout, in: group, defaults: defaults)
            actions.run(QuickLaunch(
                id: UUID().uuidString, host: target.host, machine: checkout.machine.id, machineName: checkout.machine.name,
                project: checkout.project.id, projectName: checkout.project.name, worktree: nil, branch: nil,
                kind: "createWorktree", label: "Worktree", name: trimmed,
                fetchBase: PhoneWorktreeLocations.fetchesBase(checkout) ? true : nil), model: model, open: open)
        } else {
            actions.run(QuickLaunch(
                id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName,
                project: target.project, projectName: target.projectName, worktree: target.worktree, branch: target.branch,
                kind: "createWorktree", label: "Worktree", name: trimmed), model: model, open: open)
        }
        close()
    }
}

// MARK: - New dialog

/// One tap launches: the place is already known from the row that opened it. Its Location says
/// which computer that is, and offers the project's others (MESH-ISSUE.115).
struct LaunchDialog: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let target: WorkspaceTarget
    let open: (AgentMachine, ControlledAgent) -> Void
    var newWorktree: ((WorkspaceTarget) -> Void)? = nil
    var workspaceHeader = false
    var defaults: UserDefaults = .standard
    @Environment(\.dismiss) private var dismiss
    @State private var catalog: WorkspaceCatalog?
    @State private var error: String?
    /// The computer picked in the Location; nil until the person picks one.
    @State private var machine: String?

    /// The project's checkouts to choose among; nil for a computer's Home, which runs there.
    private var group: PhoneProjectGroup? {
        guard !target.isMachineHome else { return nil }
        return PhoneWorktreeLocations.group(
            machine: target.machine, project: target.project,
            in: PhoneProjectGrouping.groups(model.machines, connected: model.connected))
    }
    private var chosen: PhoneProjectCheckout? {
        let there = group?.checkouts.filter { $0.machine.id == machine ?? target.machine } ?? []
        // This place's own checkout, when its machine holds several.
        return there.first { $0.project.id == target.project } ?? there.first
    }
    /// Where a tap launches.
    private var place: WorkspaceTarget { chosen.map(target.at) ?? target }
    /// Why nothing can start there now. It stays chosen: only the person changes it.
    private var unavailable: String? {
        guard let chosen, !chosen.isReachable else { return nil }
        return chosen.location.unreachableReason
            ?? (chosen.machine.pending ? "Still connecting to \(chosen.machine.name)" : "The project isn't available on \(chosen.machine.name)")
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(launchTitle).font(.headline)
                    Text(place.path).font(Theme.mono).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                Button { dismiss() } label: {
                    Image(systemName: "xmark").font(.footnote.weight(.bold)).foregroundStyle(Theme.muted)
                        .frame(width: 30, height: 30).background(Theme.raised, in: Circle()).frame(width: 44, height: 44)
                }.accessibilityLabel("Close")
            }.padding(.leading, 16).padding(.trailing, 6).padding(.top, 14)
            if let group { locationPicker(group) }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let unavailable {
                        NoticeBanner(text: "\(unavailable). Choose another location, or try again later.", systemImage: "wifi.slash", tint: Theme.muted).padding(.horizontal, 12).padding(.top, 10)
                    }
                    if let error, unavailable == nil { NoticeBanner(text: error, actionTitle: "Retry") { Task { await load() } }.padding(.horizontal, 12).padding(.top, 10) }
                    if let blocker = actions.blocking(place) {
                        NoticeBanner(text: blocker.state == "pending" ? "\(blocker.title) is still in progress here." : "\(blocker.title) here couldn't be confirmed. Review it before launching here again.", systemImage: "questionmark.circle.fill", actionTitle: blocker.state == "pending" ? nil : "Review") {
                            dismiss(); actions.presentReview(blocker)
                        }.padding(.horizontal, 12).padding(.top, 10)
                    }
                    if unavailable == nil, !model.canManage(place.machine) {
                        NoticeBanner(text: "Launching needs Full access for this phone, set in Settings › Machines & devices on a machine in your mesh.", systemImage: "lock.fill", tint: Theme.muted).padding(.horizontal, 12).padding(.top, 10)
                    }
                    if catalog == nil, error == nil, unavailable == nil { ProgressView().frame(maxWidth: .infinity).padding(.top, 30) }
                    if let catalog {
                        let agents = catalog.agents.filter(\.available)
                        if !agents.isEmpty {
                            section("AGENT") {
                                ForEach(Array(agents.enumerated()), id: \.element.id) { index, agent in
                                    option(agent.name, systemImage: "sparkle", highlighted: index == 0, purePointMark: workspaceHeader) {
                                        launch("spawn", label: agent.name, agentType: agent.id)
                                    }
                                }
                            }
                        }
                        let presets = catalog.presets.filter { preset in agents.contains { $0.id == preset.agentType } }
                        if !presets.isEmpty {
                            section("PRESETS") {
                                ForEach(presets) { preset in
                                    option(preset.name, subtitle: agents.first { $0.id == preset.agentType }?.name, systemImage: "checklist") {
                                        launch("spawn", label: preset.name, agentType: preset.agentType, preset: preset.id)
                                    }
                                }
                            }
                        }
                        if catalog.terminalAvailable || newWorktree != nil {
                            section("OTHER") {
                                if catalog.terminalAvailable { option("Terminal", systemImage: "terminal") { launch("terminal", label: "Terminal") } }
                                if let newWorktree { option("New worktree…", systemImage: "arrow.triangle.branch") { dismiss(); newWorktree(place) } }
                            }
                        }
                    }
                }.padding(.bottom, 24)
            }
        }
        .background(Theme.ground)
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        // Again once the chosen machine can be used.
        .task(id: WorkspaceLocation.key([place.id, unavailable == nil ? "" : "unavailable"])) { await load() }
    }

    private var launchTitle: String {
        guard workspaceHeader else { return "New" }
        switch target.placement?.action {
        case .tab: return "New Tab"
        case .splitBelow: return "Split Below"
        case nil: return "New Agent"
        }
    }

    /// "Location <computer>", with where the agent goes when that isn't where this was opened.
    private func locationPicker(_ group: PhoneProjectGroup) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text("Location").font(.subheadline)
                Spacer()
                Picker("Location", selection: Binding(get: { machine ?? target.machine }, set: { machine = $0 })) {
                    ForEach(PhoneWorktreeLocations.choices(group)) { checkout in
                        Text(checkout.isReachable || checkout.machine.id == place.machine ? checkout.location.name : "\(checkout.location.name) (offline)")
                            .tag(checkout.machine.id)
                            .selectionDisabled(!checkout.isReachable)
                    }
                }.labelsHidden().tint(Theme.ink)
            }.frame(minHeight: 44)
            if place.machine != target.machine, target.worktree != nil || target.placement != nil {
                Text("Opens in its own workspace on \(place.machineName).").font(.footnote).foregroundStyle(Theme.muted).padding(.bottom, 10)
            }
        }
        .padding(.leading, 14).padding(.trailing, 4)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .padding(.horizontal, 12).padding(.top, 10)
    }

    /// What can start at `place`; its agents and presets are its own computer's.
    private func load() async {
        // The notice says why; there is nothing to ask that machine for.
        guard unavailable == nil else { return }
        let place = self.place
        catalog = nil; error = nil
        do {
            let loaded = try await model.catalog(machine: place.machine, project: place.project, home: place.isMachineHome)
            // Another location may have been picked while this one answered.
            guard !Task.isCancelled else { return }
            catalog = loaded
        } catch {
            guard !Task.isCancelled else { return }
            self.error = error.localizedDescription
        }
    }
    private func launch(_ kind: String, label: String, agentType: String? = nil, preset: String? = nil) {
        let place = self.place
        if let group, let chosen, machine != nil { PhoneWorktreeLocations.remember(chosen, in: group, defaults: defaults) }
        actions.run(QuickLaunch(id: UUID().uuidString, host: place.host, machine: place.machine, machineName: place.machineName, project: place.project, projectName: place.projectName, worktree: place.worktree, branch: place.branch, kind: kind, label: label, agentType: agentType, presetId: preset, placement: place.placement, home: place.isMachineHome ? true : nil), model: model, open: open)
        dismiss()
    }
    private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.system(size: 11, weight: .semibold)).tracking(0.4).foregroundStyle(Theme.muted).padding(.horizontal, 16)
            VStack(spacing: 0) { content() }
                .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .padding(.horizontal, 12)
        }.padding(.top, 16)
    }
    private func option(
        _ title: String, subtitle: String? = nil, systemImage: String, highlighted: Bool = false,
        purePointMark: Bool = false, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Group {
                    if purePointMark {
                        Image("PurePointLogo").resizable().scaledToFit().frame(width: 18, height: 18)
                    } else {
                        Image(systemName: systemImage).font(.callout.weight(.medium))
                    }
                }
                    .foregroundStyle(highlighted ? Theme.ground : Theme.ink)
                    .frame(width: 32, height: 32)
                    .background(highlighted ? Theme.accent : Theme.raised, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.body.weight(.semibold))
                    if let subtitle { Text(subtitle).font(.footnote).foregroundStyle(Theme.muted) }
                }
                Spacer()
            }.padding(.horizontal, 14).frame(minHeight: 54).contentShape(Rectangle())
        }
        .buttonStyle(.plain).disabled(!model.canManage(place.machine) || actions.blocking(place) != nil || unavailable != nil)
        .overlay(alignment: .top) { Rectangle().fill(Theme.line).frame(height: 1).padding(.leading, 58) }
    }
}

/// Shown when a request could not be confirmed. Nothing is resent automatically.
struct LaunchStatusSheet: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let launch: QuickLaunch
    @Environment(\.dismiss) private var dismiss
    @State private var busy = false
    var body: some View {
        NavigationStack {
            List {
                Section("Requested") {
                    LabeledContent("Where") { Text(launch.where_).font(Theme.mono) }
                    LabeledContent(launch.opensAgent ? "Agent" : "Target") { Text(launch.label) }
                    if let name = launch.name { LabeledContent("Name") { Text(name) } }
                }.listRowBackground(Theme.surface)
                Section("Status") {
                    if model.hostIdentity != launch.host {
                        Text(WorkspaceActions.otherHostMessage).font(.subheadline).foregroundStyle(Theme.warning)
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        Label(launch.state.capitalized, systemImage: launch.state == "succeeded" ? "checkmark.circle" : "exclamationmark.circle")
                            .font(.subheadline.weight(.semibold)).foregroundStyle(launch.state == "succeeded" ? Theme.online : Theme.warning)
                        Text(launch.message ?? "The machine hasn't confirmed this yet. Refresh the workspace before starting anything else.").font(.subheadline).textSelection(.enabled)
                        Text("Operation \(launch.id)").font(Theme.mono).foregroundStyle(Theme.muted).textSelection(.enabled)
                    }.padding(.vertical, 4)
                    Button(launch.reviewed ? "Workspace refreshed" : "Refresh workspace") { busy = true; Task { await actions.reviewWorkspace(launch, model: model); busy = false } }
                        .disabled(busy || launch.reviewed || model.hostIdentity != launch.host)
                    Button(launch.createsWork ? "Clear and allow new launches here" : "Clear", role: .destructive) { actions.dismiss(launch); dismiss() }
                        .disabled(!launch.clearable)
                }.listRowBackground(Theme.surface)
                Section { } footer: { Text("Status unknown.") }
            }
            .scrollContentBackground(.hidden).background(Theme.ground)
            .navigationTitle(launch.title).navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Close") { dismiss() } } }
        }
    }
}

// MARK: - Project order

/// Reorders one machine's projects. The order is saved on that machine, so every device shows it.
struct ProjectOrderSheet: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let machine: AgentMachine
    @Environment(\.dismiss) private var dismiss
    @State private var projects: [WorkspaceProject] = []

    var body: some View {
        NavigationStack {
            List {
                ForEach(projects) { project in
                    Label(project.name, systemImage: "folder")
                }.onMove { projects.move(fromOffsets: $0, toOffset: $1) }
            }
            .environment(\.editMode, .constant(.active))
            .navigationTitle("Projects on \(machine.name)").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") {
                        let ids = projects.map(\.id)
                        dismiss()
                        guard ids != machine.registeredProjects?.map(\.id) else { return }
                        Task {
                            do { try await model.reorderProjects(machine: machine.id, projectIds: ids) } catch {
                                actions.failure = error.localizedDescription
                                await model.refresh()
                            }
                        }
                    }
                }
            }
        }
        .onAppear { projects = machine.registeredProjects ?? [] }
    }
}

// MARK: - Home (the desktop sidebar)

struct HomeView: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let openAgent: (AgentMachine, ControlledAgent) -> Void
    var openViewer: (PhoneViewerRoute) -> Void = { _ in }
    let openConnections: () -> Void
    /// A connection problem with the device session, shown with the other notices.
    var connectionNotice: AnyView? = nil
    @AppStorage("pi.workspaceCollapsedRows") private var collapsedRows = Data()
    @State private var collapsed: Set<String> = []
    @State private var launchTarget: WorkspaceTarget?
    @State private var creatingWorktree: WorkspaceTarget?
    @State private var renaming: AgentShortcut?
    @State private var stopping: AgentShortcut?
    @State private var reordering: AgentMachine?
    @State private var removing: WorkspaceTarget?
    @State private var removingWorktree: WorkspaceTarget?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if let connectionNotice { connectionNotice }
                notices
                if !model.accessRefused {
                    // MESH-FOUNDATION: each computer by name, holding its root sessions, then one row
                    // per project holding every checkout's sessions and worktrees, each ending in its
                    // computer's icon in its color.
                    if !model.machines.isEmpty { sectionHeading("Machines") }
                    ForEach(PhoneComputer.all(model.machines, connected: model.connected)) { computer in
                        computerTree(computer)
                    }
                    let groups = PhoneProjectGrouping.groups(model.machines, connected: model.connected)
                    let emptyNote = groups.isEmpty && !(model.loading && model.machines.isEmpty)
                        ? PhoneProjectGrouping.emptyNote(model.machines, connected: model.connected) : nil
                    if !groups.isEmpty || emptyNote != nil { sectionHeading("Projects") }
                    ForEach(groups) { group in
                        projectGroupTree(group)
                    }
                    if let emptyNote {
                        Text(emptyNote).font(.footnote).foregroundStyle(Theme.muted).padding(.horizontal, 12).padding(.vertical, 10)
                    }
                    if model.loading && model.machines.isEmpty { ProgressView().frame(maxWidth: .infinity).padding(.top, 30) }
                }
                ForEach(actions.unresolved.filter { $0.host == model.hostIdentity }) { launch in
                    NoticeBanner(text: "\(launch.title) couldn't be confirmed.", systemImage: "questionmark.circle.fill", actionTitle: "Review") { actions.review = launch }.padding(.horizontal, 4).padding(.top, 8)
                }
            }.padding(.horizontal, 8).padding(.bottom, 16)
        }
        .background(WorkspaceSidebarPalette.background)
        .foregroundStyle(WorkspaceSidebarPalette.text)
        .refreshable { await model.refresh() }
        .safeAreaInset(edge: .bottom, spacing: 0) { footer }
        .toolbar(.hidden, for: .navigationBar)
        .sheet(item: $launchTarget) { target in
            LaunchDialog(model: model, actions: actions, target: target, open: openAgent,
                         newWorktree: target.isMachineHome ? nil : { creatingWorktree = $0 })
        }
        .modifier(AgentManagement(model: model, actions: actions, renaming: $renaming, stopping: $stopping, creatingWorktree: $creatingWorktree, open: openAgent))
        .sheet(item: $reordering) { machine in ProjectOrderSheet(model: model, actions: actions, machine: machine) }
        .confirmationDialog(removing.map { "Remove \($0.projectName) from \($0.machineName)?" } ?? "", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }), titleVisibility: .visible) {
            Button("Remove from \(removing?.machineName ?? "machine")", role: .destructive) {
                if let target = removing {
                    actions.run(QuickLaunch(id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName, project: target.project, projectName: target.projectName, worktree: nil, branch: nil, kind: "removeProject", label: target.projectName), model: model, open: openAgent)
                }
                removing = nil
            }
        } message: {
            Text(removing.map { "It disappears from PurePoint on every device connected to \($0.machineName). Running agents are suspended where possible. Sessions that cannot be resumed are stopped. The checkout, Git data and .pu/ are kept for reopening." } ?? "")
        }
        .confirmationDialog(
            removingWorktree.map { "Remove \($0.branch ?? "worktree") locally on \($0.machineName)?" } ?? "",
            isPresented: Binding(get: { removingWorktree != nil }, set: { if !$0 { removingWorktree = nil } }),
            titleVisibility: .visible
        ) {
            Button("Remove locally only", role: .destructive) {
                guard let target = removingWorktree, let worktree = target.worktree else { return }
                actions.run(
                    QuickLaunch(
                        id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName,
                        project: target.project, projectName: target.projectName, worktree: worktree, branch: target.branch,
                        kind: "removeWorktreeLocal", label: target.branch ?? "worktree"),
                    model: model, open: openAgent)
                removingWorktree = nil
            }
            Button("Cancel", role: .cancel) { removingWorktree = nil }
        } message: {
            Text("Running agents in this worktree will stop. The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. The GitHub branch will be kept.")
        }
        .confirmationDialog(
            actions.conversion?.title ?? "",
            isPresented: Binding(get: { actions.conversion != nil }, set: { if !$0 { actions.conversion = nil } }),
            titleVisibility: .visible
        ) {
            Button("Convert") {
                if let conversion = actions.conversion { actions.convert(conversion, model: model, open: openAgent) }
            }
            Button("Cancel", role: .cancel) { actions.conversion = nil }
        } message: {
            Text(actions.conversion?.message ?? "")
        }
        .alert(
            actions.convertedNeedingRelaunch.map { "\($0.projectName) converted" } ?? "",
            isPresented: Binding(get: { actions.convertedNeedingRelaunch != nil }, set: { if !$0 { actions.convertedNeedingRelaunch = nil } })
        ) {
            Button("OK", role: .cancel) { actions.convertedNeedingRelaunch = nil }
        } message: {
            Text(actions.convertedNeedingRelaunch.map { "Some agents in this project were waiting to be recovered. Relaunch PurePoint on \($0.machineName) once to recover them." } ?? "")
        }
        .onAppear { collapsed = (try? JSONDecoder().decode(Set<String>.self, from: collapsedRows)) ?? [] }
        .onChange(of: collapsed) { _, rows in
            if let data = try? JSONEncoder().encode(rows) { collapsedRows = data }
        }
        .onChange(of: model.hostIdentity) { _, _ in
            launchTarget = nil; creatingWorktree = nil; renaming = nil; stopping = nil; removing = nil; removingWorktree = nil; reordering = nil
            actions.conversion = nil; actions.convertedNeedingRelaunch = nil
        }
    }

    // MARK: Rows

    @ViewBuilder private var notices: some View {
        if model.accessRefused {
            VStack(spacing: 10) {
                Image(systemName: "lock").font(.title2).foregroundStyle(Theme.muted)
                    .frame(width: 56, height: 56).background(Color(hex: 0x1F1F23), in: Circle())
                Text("No terminal access.")
                    .font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            }.frame(maxWidth: .infinity).padding(.horizontal, 32).padding(.top, 48).accessibilityElement(children: .combine)
        }
        if let error = model.error { NoticeBanner(text: error).padding(.horizontal, 4).padding(.top, 6) }
        if let failure = actions.failure {
            NoticeBanner(text: failure, actionTitle: "OK") { actions.failure = nil }.padding(.horizontal, 4).padding(.top, 6)
        }
    }
    private func key(_ parts: String...) -> String { WorkspaceLocation.key([model.hostIdentity] + parts) }
    private func toggle(_ key: String) { withAnimation(.easeOut(duration: 0.15)) { if collapsed.contains(key) { collapsed.remove(key) } else { collapsed.insert(key) } } }
    private func disclosure(_ key: String, label: String) -> some View {
        Button { toggle(key) } label: {
            Image(systemName: "chevron.down").font(.system(size: 10, weight: .bold)).foregroundStyle(Theme.faint)
                .rotationEffect(.degrees(collapsed.contains(key) ? -90 : 0)).frame(width: 26, height: 40).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(label).accessibilityValue(collapsed.contains(key) ? "Collapsed" : "Expanded")
    }
    /// A heading over the machines or the projects, as in the Mac and iPad sidebar.
    private func sectionHeading(_ title: String) -> some View {
        Text(title.uppercased()).font(.caption2.weight(.semibold)).kerning(0.5).foregroundStyle(Theme.faint)
            .padding(.horizontal, 12).padding(.top, 14).padding(.bottom, 4)
            .accessibilityLabel(title).accessibilityAddTraits(.isHeader)
    }

    /// A computer (MESH-FOUNDATION): its name and icon, in its color, holding the sessions running
    /// at its root. Its long-press menu starts one there.
    @ViewBuilder private func computerTree(_ computer: PhoneComputer) -> some View {
        let machine = computer.machine
        let computerKey = key("computer", machine.id)
        HStack(spacing: 8) {
            disclosure(computerKey, label: machine.name)
            Image(systemName: "desktopcomputer").font(.footnote).foregroundStyle(WorkspaceSidebarPalette.computer(computer.location.hue))
            Text(machine.name).font(.subheadline.weight(.semibold)).lineLimit(1)
            if machine.pending { ProgressView().controlSize(.mini).accessibilityLabel("Connecting") } else if !computer.location.isReachable { Text("Offline").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer()
        }.frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(computerKey) }
        .contextMenu {
            if let home = machine.machineHome {
                Button("New…", systemImage: "plus") {
                    launchTarget = WorkspaceTarget(
                        host: model.hostIdentity, machine: machine.id, machineName: machine.name,
                        project: home.id, projectName: "Home", isMachineHome: true)
                }.disabled(!computer.canStart || !model.canManage(machine.id))
            }
        }
        .opacity(computer.location.isReachable ? 1 : 0.55)
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        .accessibilityLabel("\(machine.name), machine")
        if !collapsed.contains(computerKey) {
            Group {
                ForEach(computer.sessions) { agent in agentRow(machine, agent, indent: 50) }
                if let home = machine.machineHome {
                    startingRows(machine: machine.id, project: home.id, worktree: nil, indent: 50)
                }
            }.opacity(computer.location.isReachable ? 1 : 0.55)
        }
    }

    /// One project: every checkout of it, each main checkout by its branch, then each
    /// checkout's worktrees (D-H19).
    @ViewBuilder private func projectGroupTree(_ group: PhoneProjectGroup) -> some View {
        let groupKey = key("project", group.id)
        // The project row acts at the last location chosen for it, else the first reachable (D-H13).
        let primary = PhoneWorktreeLocations.defaultChoice(group, remembered: PhoneWorktreeLocations.remembered(group, defaults: .standard)) ?? group.primary
        let available = primary?.isReachable == true
        let target = primary.map(checkoutTarget)
        HStack(spacing: 8) {
            disclosure(groupKey, label: group.name)
            Image(systemName: "folder").font(.footnote).foregroundStyle(WorkspaceSidebarPalette.projectIcon)
            Text(group.name).font(.subheadline.weight(.semibold)).lineLimit(1)
            if group.isLocalOnly { Text("No remote").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer()
        }.frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(groupKey) }
        .contextMenu {
            if let target {
                Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !model.canManage(target.machine))
                Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !model.canManage(target.machine))
            }
            // Each checkout's own actions, under its computer's name when there are several.
            ForEach(group.checkouts) { checkout in
                if group.checkouts.count > 1 {
                    Section(checkout.machine.name) { checkoutActions(checkout) }
                } else {
                    Divider()
                    checkoutActions(checkout)
                }
            }
        }
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        // What keeps a checkout from answering, or its project from being read, said once.
        ForEach(group.checkouts) { checkout in
            if let reason = checkout.location.unreachableReason {
                Text("\(checkout.machine.name): \(reason)").font(.caption).foregroundStyle(Theme.muted).padding(.leading, 50).padding(.trailing, 12).padding(.bottom, 4)
            }
            if let error = checkout.project.error ?? checkout.project.identity?.gitIdentityError {
                Text(error).font(.caption).foregroundStyle(Theme.warning).padding(.leading, 50).padding(.bottom, 4)
            }
        }
        if !collapsed.contains(groupKey) {
            ForEach(group.checkouts) { checkout in checkoutSessions(checkout) }
            ForEach(group.checkouts) { checkout in checkoutWorktrees(checkout) }
        }
    }

    private func checkoutTarget(_ checkout: PhoneProjectCheckout) -> WorkspaceTarget {
        WorkspaceTarget(host: model.hostIdentity, machine: checkout.machine.id, machineName: checkout.machine.name,
                        project: checkout.project.id, projectName: checkout.project.name)
    }

    /// The row's computer: its icon in its color, named for VoiceOver (MESH-FOUNDATION).
    private func computerIcon(_ location: PhoneCheckoutLocation) -> some View {
        Image(systemName: "desktopcomputer").font(.system(size: 10))
            .foregroundStyle(WorkspaceSidebarPalette.computer(location.hue))
            .accessibilityLabel("on \(location.name)")
    }

    /// A checkout's actions in its project's menu.
    @ViewBuilder private func checkoutActions(_ checkout: PhoneProjectCheckout) -> some View {
        let machine = checkout.machine, project = checkout.project
        let online = checkout.location.isReachable
        let target = checkoutTarget(checkout)
        Button("Reorder Projects…", systemImage: "arrow.up.arrow.down") { reordering = machine }
            .disabled(!online || !model.canManage(machine.id) || (machine.protocolVersion ?? 0) < 14
                || (machine.registeredProjects?.count ?? 0) < 2)
        // An old worktree manifest makes the project unavailable until it is converted.
        if project.needsWorktreeMigration {
            Button("Convert…", systemImage: "arrow.triangle.2.circlepath") {
                actions.run(QuickLaunch(id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName, project: target.project, projectName: target.projectName, worktree: nil, branch: nil, kind: "migrateWorktrees", label: target.projectName), model: model, open: openAgent)
            }.disabled(!online || !model.canManage(machine.id))
        }
        // Removes it on the machine for every device; older daemons cannot.
        Button("Remove from \(machine.name)…", systemImage: "trash", role: .destructive) { removing = target }
            .disabled(!online || !model.canManage(machine.id) || (machine.protocolVersion ?? 0) < 13)
    }

    private func sidebarRows(_ checkout: PhoneProjectCheckout) -> [String?: [WorkspaceSidebarRow]] {
        WorkspaceSidebarRow.rows(
            saved: checkout.project.workspaces, agents: checkout.machine.agents.filter { $0.projectRoot == checkout.project.id },
            worktrees: Set(checkout.worktrees.map(\.id)))
    }

    /// The sessions in a checkout's main folder, one level under the project (there is no row for
    /// the main checkout). An unreachable computer's stay, greyed, with their last-known state.
    @ViewBuilder private func checkoutSessions(_ checkout: PhoneProjectCheckout) -> some View {
        let machine = checkout.machine, project = checkout.project
        let rows = sidebarRows(checkout)
        Group {
            ForEach(rows[nil] ?? []) { row in sidebarRow(machine, project, row, indent: 50, location: checkout.location) }
            startingRows(machine: machine.id, project: project.id, worktree: nil, indent: 50)
            // Agents whose worktree the machine didn't list.
            let orphans = rows.filter { key, _ in key != nil && !checkout.worktrees.contains { $0.id == key } }
                .sorted { ($0.key ?? "") < ($1.key ?? "") }.flatMap(\.value)
            if !orphans.isEmpty {
                Label("Worktree unavailable", systemImage: "questionmark.folder").font(.footnote).foregroundStyle(Theme.muted).padding(.leading, 50).frame(minHeight: 32)
                ForEach(orphans) { row in sidebarRow(machine, project, row, indent: 66, location: checkout.location) }
            }
        }.opacity(checkout.location.isReachable ? 1 : 0.55)
    }

    /// A checkout's worktrees, nested under their parents.
    @ViewBuilder private func checkoutWorktrees(_ checkout: PhoneProjectCheckout) -> some View {
        let machine = checkout.machine, project = checkout.project
        let rows = sidebarRows(checkout)
        ForEach(WorkspaceWorktreeRow.hierarchy(checkout.worktrees)) { row in
            if !row.ancestors.contains(where: { collapsed.contains(key(machine.id, project.id, $0)) }) {
                worktreeTree(machine, project, row.worktree, rows: rows[row.worktree.id] ?? [], available: checkout.isReachable,
                             location: checkout.location, nested: !row.ancestors.isEmpty,
                             indent: 16 + CGFloat(row.ancestors.count) * 16)
            }
        }
    }

    @ViewBuilder private func worktreeTree(_ machine: AgentMachine, _ project: WorkspaceProject, _ worktree: WorkspaceWorktree, rows: [WorkspaceSidebarRow], available: Bool, location: PhoneCheckoutLocation, nested: Bool, indent: CGFloat) -> some View {
        let worktreeKey = key(machine.id, project.id, worktree.id)
        let agents = machine.agents.filter { $0.projectRoot == project.id && $0.worktreeId == worktree.id }
        let active = worktree.status.isEmpty || worktree.status.lowercased() == "active"
        let target = WorkspaceTarget(host: model.hostIdentity, machine: machine.id, machineName: machine.name, project: project.id, projectName: project.name, worktree: worktree.id, branch: worktree.branch)
        HStack(spacing: 8) {
            disclosure(worktreeKey, label: worktree.branch)
            Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(worktree.branch.isEmpty ? worktree.name : worktree.branch).font(.subheadline).lineLimit(1).truncationMode(.middle)
            if !active { Text(worktree.status.capitalized).font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer(minLength: 4)
            if !agents.isEmpty {
                Text("\(agents.count)").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(Color(hex: 0xB4B4BC))
                    .frame(minWidth: 18, minHeight: 18).padding(.horizontal, 3).background(Color.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
                    .accessibilityLabel("\(agents.count) agents")
            }
            // A top-level worktree names its computer; a nested one is on its parent's.
            if !nested { computerIcon(location) }
        }.padding(.leading, indent).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(worktreeKey) }
        .opacity(location.isReachable ? 1 : 0.55)
        .contextMenu {
            Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !active || !model.canManage(machine.id))
            Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !active || !model.canManage(machine.id))
            Button("Remove locally only…", systemImage: "trash", role: .destructive) { removingWorktree = target }
                .disabled(!available || !model.canManage(machine.id))
        }
        if !collapsed.contains(worktreeKey) {
            Group {
                ForEach(rows) { row in sidebarRow(machine, project, row, indent: indent + 42) }
                startingRows(machine: machine.id, project: project.id, worktree: worktree.id, indent: indent + 42)
            }.opacity(location.isReachable ? 1 : 0.55)
        }
    }

    private func startingRows(machine: String, project: String, worktree: String?, indent: CGFloat) -> some View {
        ForEach(actions.starting(machine: machine, project: project, worktree: worktree)) { launch in
            HStack(spacing: 9) {
                ProgressView().controlSize(.mini).tint(Theme.accentText)
                Text("Starting \(launch.label)…").font(.subheadline).foregroundStyle(Theme.muted)
                Spacer()
            }.padding(.leading, indent).frame(minHeight: 40).background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 8))
        }
    }

    private func agentRow(_ machine: AgentMachine, _ agent: ControlledAgent, indent: CGFloat) -> some View {
        agentRow(machine, WorkspaceSidebarRow(id: agent.id, agents: [agent], panes: 1, tabs: 1), indent: indent)
    }

    /// `location`: the computer a project's root session names (MESH-FOUNDATION).
    @ViewBuilder private func sidebarRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat, location: PhoneCheckoutLocation? = nil) -> some View {
        if row.isViewerOnly {
            viewerRow(machine, project, row, indent: indent)
        } else {
            agentRow(machine, row, indent: indent, location: location)
        }
    }

    /// A saved workspace showing only browsers and simulators: opens those, not an agent (PHBR-12).
    private func viewerRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        let available = model.connected && machine.online && machine.metadataStatus != "error"
            && model.permission(on: machine.id) != .off
        let route = PhoneViewerRoute(machine: machine.id, project: project.id, workspaceId: row.id)
        return Button { if available { openViewer(route) } } label: {
            HStack(spacing: 9) {
                Image(systemName: row.browserTabs.isEmpty ? "iphone" : "globe").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon).frame(width: 14)
                Text(row.viewerTitle).font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
                WorkspaceCounts(panes: row.panes, tabs: row.tabs)
                if !available {
                    Text("Unavailable").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                }
                Spacer()
            }.padding(.leading, indent).padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle())
        }
        .buttonStyle(WorkspaceSidebarButtonStyle(selected: false)).disabled(!available)
        .accessibilityLabel(([row.viewerTitle, machine.name] + WorkspaceCounts.descriptions(panes: row.panes, tabs: row.tabs)).joined(separator: ", "))
    }

    /// `location` names the row's computer with its icon: a project's root session.
    private func agentRow(_ machine: AgentMachine, _ row: WorkspaceSidebarRow, indent: CGFloat, location: PhoneCheckoutLocation? = nil) -> some View {
        let agent = row.primary
        let available = model.connected && machine.online && machine.metadataStatus != "error"
        let entry = AgentShortcut(scope: AgentScope(host: model.hostIdentity, machine: machine.id, agent: agent.id), machine: machine, agent: agent)
        let selected = available && model.selected == entry.scope
        let target = WorkspaceTarget.forAgent(agent, machine: machine, host: model.hostIdentity)
        return Button { if available { openAgent(machine, agent) } } label: {
            HStack(spacing: 9) {
                WorkspaceAgentStatus(agent: row.statusAgent(available: available), available: available)
                Text(agent.displayName).font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
                WorkspaceCounts(panes: row.panes, tabs: row.tabs)
                Spacer()
                if let location { computerIcon(location) }
            }.padding(.leading, indent).padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle())
        }
        .buttonStyle(WorkspaceSidebarButtonStyle(selected: selected)).disabled(!available)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityLabel(([agent.displayName, machine.name, agent.agentType, row.statusAgent(available: available).sidebarStatus(available: available).accessibilityDescription] + WorkspaceCounts.descriptions(panes: row.panes, tabs: row.tabs)).joined(separator: ", "))
        .contextMenu {
            if let target {
                Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !model.canManage(machine.id))
            }
            Button("Rename…", systemImage: "pencil") { renaming = entry }.disabled(!model.canManage(machine.id) || agent.projectRoot == nil)
            Button("Remove agent…", systemImage: "trash", role: .destructive) { stopping = entry }.disabled(!model.canManage(machine.id) || agent.projectRoot == nil)
        }
    }

    private var footer: some View {
        HStack {
            Button(action: openConnections) {
                Label("Devices", systemImage: "point.3.connected.trianglepath.dotted").font(.subheadline.weight(.medium)).foregroundStyle(Theme.ink).frame(minHeight: 44)
            }.buttonStyle(.plain).accessibilityIdentifier("open-devices")
            Spacer()
            Button { Task { await model.refresh() } } label: {
                Group { if model.loading { ProgressView() } else { Image(systemName: "arrow.clockwise") } }.foregroundStyle(Theme.muted).frame(width: 44, height: 44)
            }.buttonStyle(.plain).disabled(!model.connected).accessibilityLabel("Refresh")
        }
        .padding(.horizontal, 16).padding(.top, 2)
        // Fill down through the home-indicator area so rows don't scroll visibly beneath the footer.
        .background(Theme.ground.ignoresSafeArea(edges: .bottom).overlay(alignment: .top) { Rectangle().fill(Theme.line).frame(height: 1) })
    }
}

// MARK: - Agent screen

struct AgentScreen: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let open: (AgentMachine, ControlledAgent) -> Void
    @State private var launchTarget: WorkspaceTarget?
    @State private var renaming: AgentShortcut?
    @State private var stopping: AgentShortcut?
    @State private var creatingWorktree: WorkspaceTarget?
    @State private var visible = false
    @State private var mountedScreen: Int?
    @State private var layout: AgentWorkspaceLayout?
    @State private var layoutTarget: String?
    @State private var layoutAnchor: AgentScope?
    @State private var layoutReadSequence = 0
    @State private var selectedTab: AgentWorkspaceLayout.Selection?
    @State private var unsavedTab: AgentWorkspaceLayout.Selection?
    @State private var selecting = false
    @State private var usagePresented = false
    @State private var planPresented = false
    @State private var triggersPresented = false
    @State private var levelPresented = false
    @State private var computer = AgentChatComputer()
    /// A chat panel from More (Sessions…, Rename…, Stats, Saved permissions), as a sheet.
    @State private var chatPanel: AgentChatMorePanel?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @ScaledMetric(relativeTo: .caption) private var contextRowHeight: CGFloat = 36
    @ScaledMetric(relativeTo: .caption) private var tabRowHeight: CGFloat = 34

    private var machine: AgentMachine? { model.machines.first { $0.id == model.selected?.machine } }
    private var canManage: Bool { machine.map { model.canManage($0.id) } ?? false }
    private var entry: AgentShortcut? {
        guard let selected = model.selected, let machine, let agent = model.agent else { return nil }
        return AgentShortcut(scope: selected, machine: machine, agent: agent)
    }
    private var siblings: [ControlledAgent] {
        guard let machine, let agent = model.agent else { return [] }
        return machine.agents.filter { $0.projectRoot == agent.projectRoot && $0.worktreeId == agent.worktreeId }
    }
    private func agentNames(for conversation: PhoneConversation) -> [String: String] {
        guard model.selected == conversation.scope, model.hostIdentity == conversation.scope.host,
              let machine, machine.online,
              let root = model.agent?.projectRoot else { return [:] }
        let peers = machine.agents.filter { $0.projectRoot == root }
        return Dictionary(peers.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    private var target: WorkspaceTarget? {
        guard let machine, let agent = model.agent else { return nil }
        return WorkspaceTarget.forAgent(agent, machine: machine, host: model.hostIdentity)
    }

    private var layoutInScope: AgentWorkspaceLayout? {
        guard layoutTarget == target?.id, let layout, let scope = model.selected,
              layoutAnchor == scope || layout.location(ofAgent: scope.agent) != nil else { return nil }
        return layout
    }
    private var compact: Bool {
        guard let target, !target.isMachineHome,
              let agent = model.agent else { return false }
        return agent.isChat || layoutInScope?.location(ofAgent: agent.id) != nil
    }

    /// One of this screen's sheets is over the chat.
    private var hasSheet: Bool {
        launchTarget != nil || creatingWorktree != nil || chatPanel != nil
            || usagePresented || levelPresented || triggersPresented || planPresented
    }

    private struct ComputerFollow: Equatable {
        let scope: AgentScope?
        let isShown: Bool
    }

    private struct LayoutLoad: Hashable {
        let scope: AgentScope
        let project: String
        let targetId: String
    }

    private var layoutLoad: LayoutLoad? {
        guard compact, scenePhase != .background, model.connected,
              model.selectedPermission != .off, let scope = model.selected, let target
        else { return nil }
        return LayoutLoad(scope: scope, project: target.project, targetId: target.id)
    }

    var body: some View {
        VStack(spacing: 0) {
            if compact, let target {
                compactHeader(target)
                if isDisplayingAgent { AgentChatInUseLine(computer: computer) }
            } else if (model.agent?.isChat == false || target?.isMachineHome == true),
                      siblings.count > 1 || target != nil {
                tabStrip
            }
            let inactiveSurface = compact ? selectedTab.flatMap { layoutInScope?.tab(at: $0) } : nil
            let coversChat = inactiveSurface.map { $0.agentId != model.selected?.agent } == true
            ZStack {
                Group {
                    if let conversation = model.conversation {
                        chat(conversation)
                    } else {
                        AgentControlView(model: model, screen: model.screenToken)
                    }
                }
                .opacity(coversChat ? 0 : 1).accessibilityHidden(coversChat).allowsHitTesting(!coversChat)
                .environment(\.agentChatIsCovered, coversChat || hasSheet)
                if coversChat, let inactiveSurface {
                    if inactiveSurface.kind == "browser", let browserTab = inactiveSurface.browserTab,
                       let scope = model.selected, let target, let workspace = layoutInScope?.id {
                        let place = BrowserPlace(
                            machine: scope.machine, project: target.project, workspace: workspace, surface: inactiveSurface.id)
                        PhoneBrowserView(model: model, place: place, tabId: browserTab, url: inactiveSurface.url)
                            .id(place)
                    } else if inactiveSurface.kind == "simulator", let scope = model.selected, let target,
                              let workspace = layoutInScope?.id {
                        let place = BrowserPlace(
                            machine: scope.machine, project: target.project, workspace: workspace, surface: inactiveSurface.id)
                        PhoneSimulatorView(
                            model: model, machine: scope.machine, project: target.project,
                            simId: inactiveSurface.simId, name: inactiveSurface.simName,
                            agents: layoutInScope?.panes.flatMap(\.tabs).compactMap(\.agentId) ?? [])
                            .id(place)
                    } else {
                        VStack(spacing: 6) {
                            Text(tabLabel(inactiveSurface, full: true))
                                .font(.subheadline).foregroundStyle(Theme.muted)
                            if inactiveSurface.kind == "browser" {
                                Text("This browser has not opened a page yet.")
                                    .font(.caption).foregroundStyle(Theme.faint).multilineTextAlignment(.center)
                            }
                        }
                        .padding(24)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
            }
        }
        .background(Theme.ground)
        .toolbar(compact ? .hidden : .visible, for: .navigationBar)
        .toolbarBackground(Theme.chrome, for: .navigationBar).toolbarBackground(.visible, for: .navigationBar)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) { principal }
            ToolbarItem(placement: .topBarTrailing) { options }
        }
        .sheet(item: $launchTarget) { target in
            LaunchDialog(model: model, actions: actions, target: target, open: open,
                         newWorktree: target.placement == nil && !target.isMachineHome ? { creatingWorktree = $0 } : nil,
                         workspaceHeader: compact)
        }
        .sheet(isPresented: $usagePresented) {
            if let conversation = model.conversation, let snapshot = conversation.snapshot {
                let usage = AgentChatUsageSummary(snapshot: snapshot)
                ScrollView {
                    AgentChatUsagePopover(usage: usage, onCompact: conversation.canAct && usage.canCompact ? {
                        usagePresented = false
                        conversation.compact()
                    } : nil, perform: { await conversation.perform($0) }, canAct: conversation.canAct,
                    shells: snapshot)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .background(AgentChatTheme.raised)
                .modifier(AgentChatSheetChrome(dismiss: { usagePresented = false }))
            }
        }
        .sheet(item: $chatPanel) { panel in
            if let conversation = model.conversation, let snapshot = conversation.snapshot {
                ScrollView {
                    AgentChatMorePanelView(
                        panel: panel, snapshot: snapshot, title: chatTitle(snapshot), agentName: chatAgentName,
                        project: target?.projectName, canAct: conversation.canAct,
                        perform: { await conversation.perform($0) }, openAgent: openSpawnedAgent,
                        reviewSource: { await conversation.reviewSource() }, isSheet: true,
                        dismiss: { chatPanel = nil })
                }
                .background(AgentChatTheme.raised)
                .modifier(AgentChatSheetChrome(dismiss: { chatPanel = nil }))
            }
        }
        .sheet(isPresented: $levelPresented) {
            AgentChatLevelPanel(computer: computer, close: { levelPresented = false })
                .frame(maxWidth: .infinity, alignment: .leading)
                .modifier(AgentChatSheetChrome(dismiss: { levelPresented = false }))
        }
        .task(id: ComputerFollow(scope: model.conversation?.scope, isShown: scenePhase != .background)) {
            guard scenePhase != .background, let conversation = model.conversation else { return }
            computer.changedIn = "Devices"
            await computer.follow(
                conversation.scope, on: machine?.name ?? "this machine",
                ask: { after in
                    guard model.isConnected(to: conversation.scope.machine) else { throw ComputerIsRelayed() }
                    return try await conversation.computer(after: after)
                })
        }
        .sheet(isPresented: $triggersPresented) {
            if let conversation = model.conversation, let triggers = conversation.triggers {
                AgentChatTriggersPanel(
                    triggers: triggers, canAct: conversation.canAct, listSavedPrompts: conversation.listSavedPrompts, isSheet: true)
                    .modifier(AgentChatSheetChrome(dismiss: { triggersPresented = false }))
            }
        }
        .sheet(isPresented: $planPresented) {
            if let plan = model.conversation?.snapshot.flatMap({ AgentChatPlanProgress(items: $0.items) }) {
                AgentChatPlanPanel(plan: plan, isPopover: true)
                    .modifier(AgentChatSheetChrome(dismiss: { planPresented = false }))
            }
        }
        .modifier(AgentManagement(model: model, actions: actions, renaming: $renaming, stopping: $stopping, creatingWorktree: $creatingWorktree, open: open))
        .task(id: layoutLoad) {
            guard let load = layoutLoad else { return }
            while !Task.isCancelled {
                await reloadLayout(load)
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
            }
        }
        .onAppear {
            visible = true
            mountedScreen = model.screenToken
        }
        .onChange(of: model.screenToken) { _, token in
            if visible, model.selected != nil { mountedScreen = token }
        }
        .onDisappear {
            visible = false
            if let mountedScreen { model.closeScreen(screen: mountedScreen) }
            mountedScreen = nil
        }
        // Losing the selection (permission off, another mesh, agent stopped) returns to the sidebar.
        .onChange(of: model.selected) { _, selected in if selected == nil && visible { dismiss() } }
    }

    private func chat(_ conversation: PhoneConversation) -> some View {
        let root = machine?.worktrees?.first { $0.projectId == model.agent?.projectRoot && $0.id == model.agent?.worktreeId }?.path
            ?? model.agent?.projectRoot
        return AgentConversationView(
            conversation: conversation, agentName: model.agent?.displayName ?? conversation.scope.agent,
            agentType: model.agent?.agentType ?? "", project: target?.projectName, branch: target?.branch,
            projectRoot: root, agentNames: agentNames(for: conversation),
            onOpenSignInTerminal: { await model.openSignInTerminal(agentId: $0, from: conversation.scope) },
            openAgent: openSpawnedAgent, showsHeader: !compact, onClose: {})
            .environment(\.agentChatRole, model.agent?.role)
            .environment(\.agentChatComputer, computer)
            .id(conversation.scope)
    }

    private func reloadLayout(_ load: LayoutLoad) async {
        guard !selecting else { return }
        layoutReadSequence += 1
        let sequence = layoutReadSequence
        do {
            let incoming = try await model.workspaceLayout(machine: load.scope.machine, project: load.project, agentId: load.scope.agent)
            guard !Task.isCancelled, load == layoutLoad, sequence == layoutReadSequence, !selecting else { return }
            let retained = layoutInScope?.id == incoming.id
            let anchorChanged = layoutAnchor != load.scope
            let oldSelection = selectedTab
            let requested = incoming.location(ofAgent: load.scope.agent).map {
                AgentWorkspaceLayout.Selection(leafId: $0.pane.leafId, surfaceId: $0.tab.id)
            }
            // Leave open native menus alone when the polled layout has not changed.
            if layoutTarget != load.targetId { layoutTarget = load.targetId }
            if layout != incoming { layout = incoming }
            if anchorChanged { layoutAnchor = load.scope }
            if !retained {
                unsavedTab = nil
                if let preferred = incoming.selection ?? requested { showTab(preferred) }
            } else if anchorChanged || oldSelection.flatMap({ incoming.tab(at: $0) }) == nil {
                selectedTab = requested
            }
        } catch {
            // Keep the last scoped layout during transient failures. A new placement is still validated on the machine.
        }
    }

    private func showTab(_ selection: AgentWorkspaceLayout.Selection) {
        guard let surface = layoutInScope?.tab(at: selection) else { return }
        selectedTab = selection
        if let machine, let agent = machine.agents.first(where: {
            $0.id == surface.agentId && $0.projectRoot == target?.project && $0.worktreeId == target?.worktree
        }), model.selected?.agent != agent.id {
            layoutAnchor = AgentScope(host: model.hostIdentity, machine: machine.id, agent: agent.id)
            open(machine, agent)
        }
    }

    private func selectTab(_ selection: AgentWorkspaceLayout.Selection) {
        guard !selecting, let layout = layoutInScope, let target, let anchor = model.selected,
              let tab = layout.tab(at: selection) else { return }
        let save = canManage
            && (selection != selectedTab || unsavedTab == selection)
        let needsAgent = tab.agentId.map { $0 != anchor.agent } == true
        guard selection != selectedTab || needsAgent || save else { return }
        selecting = save
        if save { layoutReadSequence += 1 }
        unsavedTab = nil
        showTab(selection)
        guard save else { return }
        Task {
            defer { selecting = false }
            do {
                try await model.selectWorkspaceTab(scope: anchor, project: target.project, workspace: layout.id, selection: selection)
            } catch {
                guard self.target?.id == target.id, layoutInScope?.id == layout.id else { return }
                unsavedTab = selection
                actions.failure = error.localizedDescription
            }
        }
    }

    private func place(_ action: AgentWorkspacePlacement.Action, target: WorkspaceTarget) {
        guard let layout = layoutInScope, let anchor = model.selected?.agent, let selection = selectedTab else { return }
        var destination = target
        destination.placement = .init(workspaceId: layout.id, anchorAgentId: anchor, leafId: selection.leafId, action: action)
        launchTarget = destination
    }

    private struct WorkspaceTab: Identifiable {
        let id: AgentWorkspaceLayout.Selection
        let label: String
        let fullLabel: String
    }

    private func tabLabel(_ tab: AgentWorkspaceLayout.Tab, full: Bool = false) -> String {
        switch tab.kind {
        case "agent":
            return machine?.agents.first(where: {
                $0.id == tab.agentId && $0.projectRoot == target?.project && $0.worktreeId == target?.worktree
            })?.displayName ?? tab.agentId ?? "Agent"
        case "file":
            guard let path = tab.path, !path.isEmpty else { return "File" }
            return full ? path : URL(fileURLWithPath: path).lastPathComponent
        case "browser":
            guard let url = tab.url, !url.isEmpty else { return "Browser" }
            return full ? url : PhoneBrowserAddress.host(of: url)
        case "simulator": return tab.simName ?? "Simulator"
        case "empty": return "Empty pane"
        default: return "Workspace tab"
        }
    }

    private var explicitTabs: [WorkspaceTab] {
        if let layout = layoutInScope {
            return layout.panes.flatMap { pane in
                pane.tabs.map { tab in
                    WorkspaceTab(
                        id: .init(leafId: pane.leafId, surfaceId: tab.id),
                        label: tabLabel(tab), fullLabel: tabLabel(tab, full: true))
                }
            }
        }
        guard let name = model.agent?.displayName else { return [] }
        // Until the layout is read, only the open chat is known.
        return [WorkspaceTab(id: .init(leafId: 0, surfaceId: 0), label: name, fullLabel: name)]
    }

    private var displayedSelection: AgentWorkspaceLayout.Selection? {
        guard let layout = layoutInScope else { return explicitTabs.first?.id }
        if let selectedTab { return selectedTab }
        return layout.selection
    }

    private var displayedSnapshot: ConversationSnapshot? {
        isDisplayingAgent ? model.conversation?.snapshot : nil
    }

    private var isDisplayingAgent: Bool {
        guard let selectedTab, let tab = layoutInScope?.tab(at: selectedTab) else { return true }
        return tab.agentId == model.selected?.agent
    }

    private func compactHeader(_ target: WorkspaceTarget) -> some View {
        // The role first: it is what the line must not cut off.
        let role = isDisplayingAgent ? model.agent?.role.map { "Role: \($0)" } : nil
        let names = [target.projectName, target.branch ?? "", target.machineName]
        let context = ([role].compactMap(\.self) + names).filter { !$0.isEmpty }.joined(separator: " · ")
        let snapshot = displayedSnapshot
        let usage = snapshot?.session.usage
        let meter = usage?.reportedContextUsed != nil ? AgentChatContextUsage(usage: usage) : nil
        let selection = displayedSelection
        let tabs = explicitTabs
        return VStack(spacing: 0) {
            HStack(spacing: 0) {
                Button { dismiss() } label: { headerGlyph("chevron.left") }
                    .buttonStyle(.plain).accessibilityLabel("Back")
                    .accessibilityIdentifier("managed-chat-back")
                // The context line opens Usage (CP05).
                Button { usagePresented = true } label: {
                    Text(context)
                        .font(.caption).foregroundStyle(Theme.muted)
                        .lineLimit(1).truncationMode(.tail)
                        .frame(maxWidth: .infinity, minHeight: contextRowHeight).padding(.horizontal, 4)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(model.conversation?.snapshot == nil)
                .accessibilityLabel(([role].compactMap(\.self) + [AgentChatHeaderText.placeLabel(
                    project: target.projectName, branch: target.branch, machine: target.machineName)]).joined(separator: ", "))
                .accessibilityHint("Shows usage")
                .accessibilityIdentifier("managed-chat-context")
                if isDisplayingAgent, model.conversation != nil, let headline = computer.headline {
                    Button { levelPresented = true } label: {
                        Text(headline)
                            .font(.caption.weight(.semibold)).foregroundStyle(Theme.ink)
                            .lineLimit(1).fixedSize()
                            .padding(.horizontal, 8).frame(minWidth: 44, minHeight: contextRowHeight)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Apps on \(computer.name): \(headline)")
                    .accessibilityIdentifier("managed-chat-level")
                }
                if isDisplayingAgent, let summary = model.conversation?.triggers?.summary {
                    Button { triggersPresented = true } label: {
                        TriggersChipLabel(chip: TriggersChip(summary: summary), tier: .compact)
                            .font(.caption.weight(.semibold)).foregroundStyle(Theme.ink)
                            .padding(.horizontal, 8).frame(minWidth: 44, minHeight: contextRowHeight)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).accessibilityIdentifier("managed-chat-triggers")
                }
                compactOptions(target: target, context: context, tabs: tabs, snapshot: snapshot)
            }
            .frame(height: contextRowHeight)
            .overlay(alignment: .bottom) { contextDivider(meter) }

            HStack(spacing: 0) {
                ScrollViewReader { proxy in
                    ScrollView(.horizontal) {
                        HStack(spacing: 2) {
                            ForEach(tabs) { tab in
                                let active = tab.id == selection
                                Button { selectTab(tab.id) } label: {
                                    Text(tab.label)
                                        .font(.caption.weight(active ? .semibold : .regular))
                                        .foregroundStyle(active ? Theme.ink : Theme.muted)
                                        .lineLimit(1).truncationMode(.tail)
                                        .padding(.horizontal, 7)
                                        .frame(minWidth: 28, maxWidth: 92, minHeight: tabRowHeight)
                                        .contentShape(Rectangle())
                                        .overlay(alignment: .bottom) {
                                            if active {
                                                Capsule().fill(Theme.accentText).frame(height: 2)
                                                    .padding(.horizontal, 7).padding(.bottom, 4)
                                            }
                                        }
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel(tab.fullLabel)
                                .accessibilityAddTraits(active ? .isSelected : [])
                                .accessibilityIdentifier("managed-tab-\(tab.id.leafId)-\(tab.id.surfaceId)")
                                .id(tab.id)
                            }
                        }
                        .padding(.horizontal, 3)
                    }
                    .scrollIndicators(.hidden)
                    .accessibilityIdentifier("managed-chat-tabs")
                    .onChange(of: selection, initial: true) { _, current in
                        if let current { proxy.scrollTo(current, anchor: .center) }
                    }
                    .onChange(of: tabs.map(\.id)) { _, _ in
                        if let selection { proxy.scrollTo(selection, anchor: .center) }
                    }
                }
                Button { place(.tab, target: target) } label: { headerGlyph("plus", height: tabRowHeight) }
                    .buttonStyle(.plain)
                    .disabled(!canManage || layoutInScope == nil || selectedTab == nil || selecting)
                    .accessibilityLabel("New Tab").accessibilityIdentifier("managed-chat-new-tab")
            }
            .frame(height: tabRowHeight)
            .overlay(alignment: .bottom) { Rectangle().fill(Theme.line).frame(height: 1).allowsHitTesting(false) }
        }
        .background(Theme.chrome.ignoresSafeArea(edges: .top))
    }

    private func headerGlyph(_ symbol: String, height: CGFloat? = nil) -> some View {
        Image(systemName: symbol).font(.footnote.weight(.semibold))
            .foregroundStyle(Theme.accentText)
            .frame(width: 44, height: height ?? contextRowHeight)
            .contentShape(Rectangle())
    }

    @ViewBuilder private func contextDivider(_ usage: AgentChatContextUsage?) -> some View {
        if let usage, let percent = usage.percent {
            GeometryReader { geometry in
                ZStack(alignment: .leading) {
                    Rectangle().fill(Theme.line)
                    Rectangle().fill(Color(hex: 0xA8754B)).frame(width: geometry.size.width * usage.fraction)
                }
            }
            .frame(height: 1)
            .accessibilityElement()
            .accessibilityLabel("Context usage").accessibilityValue("\(percent)%")
            .accessibilityIdentifier("managed-chat-context-meter")
            .allowsHitTesting(false)
        } else {
            Rectangle().fill(Theme.line).frame(height: 1).accessibilityHidden(true).allowsHitTesting(false)
        }
    }

    private func compactOptions(
        target: WorkspaceTarget, context: String, tabs: [WorkspaceTab], snapshot: ConversationSnapshot?
    ) -> some View {
        Menu {
            Section {
                Text(context).accessibilityLabel(context)
                if let snapshot {
                    let status = AgentChatStatus.derive(
                        turn: snapshot.turn, pendingRequests: snapshot.requests.count,
                        activity: snapshot.session.activity, nowMs: Int64(Date.now.timeIntervalSince1970 * 1000))
                    Text(status.label)
                    if let usage = AgentChatContextUsage(usage: snapshot.session.usage),
                       snapshot.session.usage?.reportedContextUsed != nil {
                        Text("Context used · \(usage.summary)")
                    }
                    let limits = AgentChatLimits(windows: snapshot.session.rateLimits, nowMs: ConversationSnapshot.nowMs())
                    if limits.hasChip { Text(limits.chipText) }
                    Button("Usage", systemImage: "chart.pie") { usagePresented = true }
                    if let plan = AgentChatPlanProgress(items: snapshot.items) {
                        Button(plan.chipText, systemImage: "list.bullet") { planPresented = true }
                    }
                } else if isDisplayingAgent, let status = model.destinationContext?.status {
                    Text(status)
                }
            } header: { Text("Workspace") }
            if let snapshot, let conversation = model.conversation {
                chatActions(snapshot, conversation: conversation)
            }
            if tabs.count > 4 {
                Menu("Workspace tabs", systemImage: "rectangle.on.rectangle") {
                    workspaceTabActions(tabs)
                }
            } else {
                Section { workspaceTabActions(tabs) } header: { Text("Workspace tabs") }
            }
            if canManage {
                Section {
                    Button("Split Below", systemImage: "rectangle.split.1x2") { place(.splitBelow, target: target) }
                        .disabled(layoutInScope?.canSplit != true || selectedTab == nil || selecting)
                    Button("New Agent", systemImage: "plus") { launchTarget = target }
                } header: { Text("Workspace actions") }
            }
            Section {
                if isDisplayingAgent, model.selectedPermission == .control, model.conversation == nil {
                    let token = model.screenToken
                    Toggle("Raw typing", systemImage: "keyboard", isOn: Binding(
                        get: { model.rawTyping },
                        set: { model.setRawTyping($0, screen: token) }))
                    .disabled(!model.controlEnabled)
                }
                if canManage, isDisplayingAgent, let entry, entry.agent.projectRoot != nil {
                    Button("Rename…", systemImage: "pencil") { renaming = entry }
                }
                Button("Refresh", systemImage: "arrow.clockwise") {
                    Task {
                        if isDisplayingAgent { model.conversation?.refresh() }
                        await model.refresh()
                        if let load = layoutLoad { await reloadLayout(load) }
                    }
                }
                if canManage, isDisplayingAgent, let entry, entry.agent.projectRoot != nil {
                    Button("Remove agent…", systemImage: "trash", role: .destructive) { stopping = entry }
                }
            } header: { Text("Agent actions") }
        } label: { headerGlyph("ellipsis") }
        .menuOrder(.fixed)
        .accessibilityLabel("More").accessibilityIdentifier("managed-chat-more")
        .frame(width: 44, height: contextRowHeight)
    }

    /// The chat's own ⋯ items (CLI parity round 1), gated like the larger screens' header menu.
    @ViewBuilder
    private func chatActions(_ snapshot: ConversationSnapshot, conversation: PhoneConversation) -> some View {
        let items = AgentChatMoreItem.items(
            capabilities: snapshot.capabilities, canAct: conversation.canAct, canOpenAgent: true, canReview: true)
        if !items.isEmpty {
            Section {
                ForEach(items) { item in
                    if let reason = item.disabledReason(running: snapshot.isRunning) {
                        // Codex refuses /review during a task: the item says when it can run.
                        Button {} label: { Text(item.title); Text(reason) }
                            .disabled(true)
                            .accessibilityLabel("\(item.title) \(reason)")
                    } else {
                        Button(item.title) {
                            if let panel = item.panel {
                                chatPanel = panel
                            } else if item == .fork {
                                AgentChatMorePanelView.fork(
                                    title: chatTitle(snapshot), perform: { await conversation.perform($0) },
                                    open: openSpawnedAgent)
                            }
                        }
                    }
                }
            } header: { Text("Chat") }
        }
    }

    private func chatTitle(_ snapshot: ConversationSnapshot) -> String {
        AgentChatHeaderText.title(
            sessionTitle: snapshot.session.title, agentName: chatAgentName, isEmpty: snapshot.items.isEmpty,
            fallbackTitle: model.agent?.displayName)
    }

    private var chatAgentName: String {
        guard let agent = model.agent else { return "Agent" }
        return KnownAgent.name(agent.agentType, fallback: agent.displayName)
    }

    /// Sessions… Open and Fork: the daemon started a chat in this worktree; show it once the
    /// machine lists it.
    private func openSpawnedAgent(_ agentId: String) {
        guard let machineId = machine?.id else { return }
        Task {
            for _ in 0..<5 {
                if let machine = model.machines.first(where: { $0.id == machineId }),
                   let agent = machine.agents.first(where: { $0.id == agentId }) {
                    open(machine, agent)
                    return
                }
                await model.refresh()
                try? await Task.sleep(for: .milliseconds(400))
            }
        }
    }

    private func workspaceTabActions(_ tabs: [WorkspaceTab]) -> some View {
        ForEach(tabs) { tab in
            Button { selectTab(tab.id) } label: {
                if tab.id == displayedSelection { Label(tab.fullLabel, systemImage: "checkmark") }
                else { Text(tab.fullLabel) }
            }
        }
    }

    @ViewBuilder private var principal: some View {
        if let context = model.destinationContext {
            VStack(spacing: 1) {
                HStack(spacing: 6) {
                    if let agent = model.agent { WorkspaceAgentStatus(agent: agent, available: model.connected) }
                    Text(context.agentName).font(.headline).lineLimit(1)
                }
                Text([context.machineName, context.projectLabel, context.worktreeLabel == "Project root" ? "root" : context.worktreeLabel].joined(separator: " · "))
                    .font(.system(size: 10.5, design: .monospaced)).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.middle)
            }.frame(maxWidth: 250).accessibilityElement(children: .combine)
        }
    }

    private var options: some View {
        let token = model.screenToken
        return Menu {
            if let context = model.destinationContext {
                Section("\(context.projectLabel) · \(context.worktreeLabel)") {
                    Text(context.status)
                    if model.conversation == nil {
                        Text(model.hasSize ? "Terminal \(model.cols) × \(model.rows)" : "Agent size unavailable")
                    }
                }
            }
            if model.selectedPermission == .control && model.conversation == nil {
                Toggle(isOn: Binding(get: { model.rawTyping }, set: { model.setRawTyping($0, screen: token) })) {
                    Label("Raw typing", systemImage: "keyboard")
                }.disabled(!model.controlEnabled)
            }
            Button("Rename…", systemImage: "pencil") { renaming = entry }.disabled(!canManage || entry?.agent.projectRoot == nil)
            Button("Refresh", systemImage: "arrow.clockwise") { Task { await model.refresh() } }
            Section {
                Button("Remove agent…", systemImage: "trash", role: .destructive) { stopping = entry }.disabled(!canManage || entry?.agent.projectRoot == nil)
            }
        } label: { Image(systemName: "ellipsis").frame(width: 32, height: 32) }
        .accessibilityLabel("Agent options")
    }

    private var tabStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(siblings) { agent in
                    let selected = agent.id == model.selected?.agent
                    Button {
                        if !selected, let machine { open(machine, agent) }
                    } label: {
                        HStack(spacing: 6) {
                            Image(systemName: agent.agentType == "terminal" ? "terminal" : "sparkle").font(.caption2)
                                .foregroundStyle(agent.tone(available: model.connected))
                            Text(agent.displayName).font(.caption.weight(selected ? .semibold : .regular)).lineLimit(1)
                        }
                        .foregroundStyle(WorkspaceSidebarPalette.text)
                        .padding(.horizontal, 12).frame(height: 34)
                        .contentShape(Rectangle())
                    }.buttonStyle(WorkspaceSidebarButtonStyle(selected: selected))
                        .accessibilityAddTraits(selected ? .isSelected : [])
                }
                if let target {
                    Button { launchTarget = target } label: {
                        Image(systemName: "plus").font(.footnote.weight(.semibold)).foregroundStyle(Theme.muted).frame(width: 40, height: 34)
                    }.buttonStyle(.plain).disabled(!canManage).accessibilityLabel("New in this worktree")
                }
            }
        }
        .frame(height: 34).background(Theme.chrome)
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.line).frame(height: 1) }
    }
}
