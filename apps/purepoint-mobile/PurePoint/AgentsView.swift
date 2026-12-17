import SwiftUI
import UIKit
import PhotosUI
import UniformTypeIdentifiers

// MARK: - Theme

/// Dark workspace palette shared with the desktop Point Guard surfaces.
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
}

/// Colors for one agent signal: the row dot and the pill beside the name.
struct SignalStyle {
    let dot: Color
    let pillText: Color
    static func of(_ label: String) -> SignalStyle {
        let color: Color
        switch label {
        case "Permission", "Question", "Dialog", "Working": color = Theme.accent
        case "Finished", "Running": color = WorkspaceSidebarPalette.success
        case "Error": color = WorkspaceSidebarPalette.error
        default:
            return SignalStyle(dot: WorkspaceSidebarPalette.icon, pillText: WorkspaceSidebarPalette.secondaryText)
        }
        return SignalStyle(dot: color, pillText: color)
    }
}

extension ControlledAgent {
    var phaseLabel: String? { phase?.replacingOccurrences(of: "_", with: " ") }
    var shortIdleLabel: String? { idleSeconds == nil ? nil : idleLabel }
    func tone(available: Bool) -> Color {
        SignalStyle.of(sidebarStatus(available: available).label).dot
    }
}

private struct WorkspaceAgentStatus: View {
    let agent: ControlledAgent
    let available: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let status = agent.sidebarStatus(available: available, now: context.date).label
            let color = SignalStyle.of(status).dot
            Group {
                switch status {
                case "Working":
                    TimelineView(.animation(paused: reduceMotion)) { frame in
                        Circle().trim(from: 0, to: 0.75)
                            .stroke(color, style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
                            .rotationEffect(.degrees(reduceMotion ? 0 : frame.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1.1) * 360 / 1.1))
                    }
                    .frame(width: 9, height: 9)
                case "Finished": glyph("checkmark", color: color)
                case "Error": glyph("xmark", color: color)
                case "Idle": glyph("circle", color: color)
                case "Suspended": glyph("pause.fill", color: color)
                case "Stopped": glyph("square", color: color)
                default: StatusDot(color: color)
                }
            }
            .frame(width: 7)
        }
        .accessibilityHidden(true)
    }

    private func glyph(_ symbol: String, color: Color) -> some View {
        Image(systemName: symbol).font(.system(size: 8, weight: .medium)).foregroundStyle(color)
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

/// The ringed PurePoint mark used on the Point Guard and Devices heroes.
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

struct AgentStatePill: View {
    let agent: ControlledAgent
    let available: Bool
    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let state = agent.signalPresentation(available: available, now: context.date)
            if state.label != AgentSignalPresentation.unknown.label {
                let style = SignalStyle.of(state.label)
                Text(state.label)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(style.pillText)
                    .padding(.horizontal, 5).padding(.vertical, 1)
                    .fixedSize(horizontal: true, vertical: false)
                    .accessibilityLabel("Agent state: \(state.accessibilityDescription)")
            }
        }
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
        case "stop": return "Stopping \(label)"
        case "removeProject", "removeWorktreeLocal": return "Removing \(label)"
        case "migrateWorktrees": return "Converting \(label)"
        default: return label
        }
    }
    var fields: [String: Any] {
        var fields: [String: Any] = ["operationId": id, "machine": machine, "projectId": project]
        if opensAgent {
            fields["target"] = worktree == nil ? "root" : "worktree"
            if let worktree { fields["worktreeId"] = worktree }
            if let placement {
                fields["workspaceId"] = placement.workspaceId
                fields["anchorAgentId"] = placement.anchorAgentId
                fields["leafId"] = placement.leafId
                fields["placementAction"] = placement.action.rawValue
            }
        }
        if kind == "spawn" {
            fields["agentType"] = agentType ?? ""; fields["prompt"] = ""; fields["planMode"] = false
            if let presetId { fields["presetId"] = presetId }
        }
        if let name, kind == "createWorktree" || kind == "rename" { fields["name"] = name }
        if kind == "createWorktree", let worktree { fields["parentWorktreeId"] = worktree }
        // Nested worktrees never fetch (C6 Rev 2.1); the local-base choice never fetches either.
        if kind == "createWorktree", worktree == nil {
            if allowLocalBase == true { fields["fetchBase"] = false; fields["allowLocalBase"] = true }
            else if fetchBase == true { fields["fetchBase"] = true }
        }
        if let agentId { fields["agentId"] = agentId }
        if kind == "removeWorktreeLocal", let worktree { fields["worktreeId"] = worktree }
        if kind == "stop" || kind == "removeProject" || kind == "removeWorktreeLocal" { fields["confirm"] = true }
        if kind == "migrateWorktrees" {
            fields["apply"] = apply == true
            if apply == true { fields["confirm"] = true }
        }
        return fields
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
        if let data = defaults.data(forKey: Self.key), let saved = try? JSONDecoder().decode([QuickLaunch].self, from: data) {
            // A launch still pending at relaunch was never confirmed.
            launches = saved.map { var launch = $0; if launch.state == "pending" { launch.state = "uncertain"; launch.message = "PurePoint closed before the computer confirmed." }; return launch }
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
    func starting(host: String, machine: String, project: String, worktree: String?) -> [QuickLaunch] {
        launches.filter { $0.state == "pending" && $0.opensAgent && $0.host == host && $0.machine == machine && $0.project == project && $0.worktree == worktree }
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
        guard model.canManage, model.bridgeIdentity == launch.host else {
            failure = "Managing workspaces needs Full access for this phone, set in Devices on a computer in your mesh."; return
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
                let receipt = try await model.workspaceRequest("workspace." + launch.kind, fields: launch.fields)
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
                       let agent = machine.agents.first(where: { $0.id == agentId }) { open(machine.on(model.bridgeIdentity), agent) }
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
                if error.localizedDescription.contains("workspace_duplicate"), model.bridgeIdentity == launch.host,
                   let status = try? await model.operationStatus(
                    launch.id, projectRemoval: launch.kind == "removeProject" ? (launch.machine, launch.project) : nil) {
                    result.state = status.state; result.message = status.message
                }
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

    /// Refreshes the authoritative workspace; only a complete read of the project lets the person clear the request.
    /// Status and inventory come from the connected bridge, so they only describe a request made through it.
    static let otherHostMessage = "This request was made through another computer. Open it in Devices to review it."

    func reviewWorkspace(_ launch: QuickLaunch, model: AgentControlModel) async {
        guard model.bridgeIdentity == launch.host else { failure = Self.otherHostMessage; return }
        guard await model.refreshWorkspaceForReview(machine: launch.machine, project: launch.project),
              model.bridgeIdentity == launch.host else {
            failure = "A complete, current workspace could not be loaded. Reconnect or retry before launching here again."; return
        }
        var updated = launch; updated.reviewed = true
        update(updated); if review?.id == launch.id { review = updated }
    }

    func checkStatus(_ launch: QuickLaunch, model: AgentControlModel) async {
        guard model.bridgeIdentity == launch.host else { failure = Self.otherHostMessage; return }
        do {
            let status = try await model.operationStatus(
                launch.id, projectRemoval: launch.kind == "removeProject" ? (launch.machine, launch.project) : nil)
            guard model.bridgeIdentity == launch.host else { failure = Self.otherHostMessage; return }
            if ["removeProject", "migrateWorktrees"].contains(launch.kind), status.state == "succeeded" {
                await model.refresh()
            }
            var updated = launch; updated.state = status.state; updated.message = status.message
            update(updated); if review?.id == launch.id { review = updated }
        } catch { failure = error.localizedDescription }
    }
}

/// The agent models a screen's rows act through, one per computer: each row's action goes to the
/// model of the computer that owns it (MESH-ONE).
@MainActor struct AgentModels {
    let all: [AgentControlModel]
    init(_ all: [AgentControlModel]) { self.all = all }

    func model(for host: String) -> AgentControlModel? { all.first { $0.bridgeIdentity == host } }
    /// Every model's machines, each tagged with its host.
    var machines: [AgentMachine] { all.flatMap { model in model.machines.map { $0.on(model.bridgeIdentity) } } }
    func connected(_ machine: AgentMachine) -> Bool { model(for: machine.host)?.connected ?? false }
}

/// Text-field alerts and the stop confirmation shared by the sidebar and the agent screen.
struct AgentManagement: ViewModifier {
    let models: AgentModels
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
                    if let entry = renaming, let model = models.model(for: entry.scope.host),
                       let launch = Self.request("rename", entry, model: model, name: name) { actions.run(launch, model: model, open: open) }
                    renaming = nil
                }.disabled(!Self.validName(name))
            } message: { Text(renaming.map { "\($0.agent.displayName) on \($0.machine.name)" } ?? "") }
            .sheet(item: $creatingWorktree) { target in
                if let model = models.model(for: target.host) {
                    NewWorktreeSheet(model: model, models: models, actions: actions, target: target, open: open) { creatingWorktree = nil }
                }
            }
            .confirmationDialog(
                actions.fetchRetry.map { "Couldn't fetch \($0.failure.base) on \($0.launch.machineName)" } ?? "",
                isPresented: Binding(get: { actions.fetchRetry != nil }, set: { if !$0 { actions.fetchRetry = nil } }),
                titleVisibility: .visible
            ) {
                if let retry = actions.fetchRetry, let title = PhoneWorktreeLocations.useLocalTitle(retry.failure),
                   let model = models.model(for: retry.launch.host) {
                    Button(title) { actions.useLocalBase(retry, model: model, open: open) }
                }
                Button("Cancel", role: .cancel) { actions.fetchRetry = nil }
            } message: {
                Text(actions.fetchRetry.map { "\($0.failure.reason)\n\nNothing was created. The local branch may be behind the remote." } ?? "")
            }
            .confirmationDialog(stopping.map { "Stop \($0.agent.displayName)?" } ?? "", isPresented: Binding(get: { stopping != nil }, set: { if !$0 { stopping = nil } }), titleVisibility: .visible) {
                Button("Stop agent", role: .destructive) {
                    if let entry = stopping, let model = models.model(for: entry.scope.host),
                       let launch = Self.request("stop", entry, model: model) { actions.run(launch, model: model, open: open) }
                    stopping = nil
                }
            } message: {
                Text(stopping.map { "On \($0.machine.name) in \(Self.projectName($0)). Other agents keep running." } ?? "")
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
        return QuickLaunch(id: UUID().uuidString, host: entry.scope.host, machine: entry.machine.id, machineName: entry.machine.name, project: project, projectName: projectName, worktree: entry.agent.worktreeId, branch: branch, kind: kind, label: entry.agent.displayName, name: name?.trimmingCharacters(in: .whitespacesAndNewlines), agentId: entry.agent.id)
    }
}

// MARK: - New worktree

/// Names a new worktree and picks where it runs (MESH-PROJ.5): any computer with a checkout of
/// the project, defaulting to the last one chosen for it. A child worktree runs beside its parent.
struct NewWorktreeSheet: View {
    /// The model of the row that opened the sheet.
    @ObservedObject var model: AgentControlModel
    /// Every computer's: the worktree is created through the model of the computer chosen.
    let models: AgentModels
    @ObservedObject var actions: WorkspaceActions
    let target: WorkspaceTarget
    let open: (AgentMachine, ControlledAgent) -> Void
    let close: () -> Void
    var defaults: UserDefaults = .standard
    @State private var name = ""
    @State private var machine = ""

    private var group: PhoneProjectGroup? {
        PhoneWorktreeLocations.group(
            machine: target.machine, project: target.project, host: target.host,
            in: PhoneProjectGrouping.groups(models.machines, connected: models.connected))
    }
    /// A child worktree stays at its parent's computer; otherwise the person picks.
    private var picksLocation: Bool { target.worktree == nil && group != nil }
    private var chosen: PhoneProjectCheckout? {
        guard let group else { return nil }
        return group.checkouts.first { $0.machine.key == machine }
            ?? group.checkouts.first { $0.machine.id == target.machine && $0.machine.host == target.host }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section { TextField("Worktree name", text: $name).textInputAutocapitalization(.never).autocorrectionDisabled() }
                if picksLocation, let group {
                    Section {
                        Picker("Location", selection: $machine) {
                            ForEach(PhoneWorktreeLocations.choices(group)) { checkout in
                                Text(checkout.isReachable ? checkout.location.badge : "\(checkout.location.badge) (offline)")
                                    .tag(checkout.machine.key)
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
            machine = AgentMachine.key(host: target.host, id: target.machine)
        }
    }

    private var canCreate: Bool {
        AgentManagement.validName(name) && (chosenModel?.canManage ?? model.canManage) && (!picksLocation || chosen?.isReachable == true)
    }

    private var baseNote: String {
        guard let checkout = chosen else { return "" }
        if checkout.project.identity?.remoteKey == nil {
            return "No remote: the worktree starts from \(checkout.location.badge)'s local base branch."
        }
        if PhoneWorktreeLocations.fetchesBase(checkout) {
            return "\(checkout.location.badge) fetches the base branch from the remote first."
        }
        return "\(checkout.location.badge) can't fetch first until its PurePoint is updated, so the worktree starts from its local base branch."
    }

    /// The chosen computer's model, which the request goes through.
    private var chosenModel: AgentControlModel? { chosen.flatMap { models.model(for: $0.machine.host) } }

    private func create() {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if picksLocation, let group, let checkout = chosen, let owner = chosenModel {
            PhoneWorktreeLocations.remember(checkout, in: group, defaults: defaults)
            actions.run(QuickLaunch(
                id: UUID().uuidString, host: checkout.machine.host, machine: checkout.machine.id, machineName: checkout.machine.name,
                project: checkout.project.id, projectName: checkout.project.name, worktree: nil, branch: nil,
                kind: "createWorktree", label: "Worktree", name: trimmed,
                fetchBase: PhoneWorktreeLocations.fetchesBase(checkout) ? true : nil), model: owner, open: open)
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

/// One tap launches: the place is already known from the row that opened it.
struct LaunchDialog: View {
    @ObservedObject var model: AgentControlModel
    @ObservedObject var actions: WorkspaceActions
    let target: WorkspaceTarget
    let open: (AgentMachine, ControlledAgent) -> Void
    var newWorktree: (() -> Void)? = nil
    var workspaceHeader = false
    @Environment(\.dismiss) private var dismiss
    @State private var catalog: WorkspaceCatalog?
    @State private var error: String?
    @State private var loading = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(launchTitle).font(.headline)
                    Text(target.path).font(Theme.mono).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                Button { dismiss() } label: {
                    Image(systemName: "xmark").font(.footnote.weight(.bold)).foregroundStyle(Theme.muted)
                        .frame(width: 30, height: 30).background(Theme.raised, in: Circle()).frame(width: 44, height: 44)
                }.accessibilityLabel("Close")
            }.padding(.leading, 16).padding(.trailing, 6).padding(.top, 14)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let error { NoticeBanner(text: error, actionTitle: "Retry") { Task { await load() } }.padding(.horizontal, 12).padding(.top, 10) }
                    if let blocker = actions.blocking(target) {
                        NoticeBanner(text: blocker.state == "pending" ? "\(blocker.title) is still in progress here." : "\(blocker.title) here couldn't be confirmed. Review it before launching here again.", systemImage: "questionmark.circle.fill", actionTitle: blocker.state == "pending" ? nil : "Review") {
                            dismiss(); actions.presentReview(blocker)
                        }.padding(.horizontal, 12).padding(.top, 10)
                    }
                    if !model.canManage {
                        NoticeBanner(text: "Launching needs Full access for this phone, set in Devices on a computer in your mesh.", systemImage: "lock.fill", tint: Theme.muted).padding(.horizontal, 12).padding(.top, 10)
                    }
                    if loading && catalog == nil { ProgressView().frame(maxWidth: .infinity).padding(.top, 30) }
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
                                if let newWorktree { option("New worktree…", systemImage: "arrow.triangle.branch") { dismiss(); newWorktree() } }
                            }
                        }
                    }
                }.padding(.bottom, 24)
            }
        }
        .background(Theme.ground)
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .task { await load() }
    }

    private var launchTitle: String {
        guard workspaceHeader else { return "New" }
        switch target.placement?.action {
        case .tab: return "New Tab"
        case .splitBelow: return "Split Below"
        case nil: return "New Agent"
        }
    }

    private func load() async {
        loading = true; defer { loading = false }
        do { catalog = try await model.catalog(machine: target.machine, project: target.project); error = nil }
        catch { self.error = error.localizedDescription }
    }
    private func launch(_ kind: String, label: String, agentType: String? = nil, preset: String? = nil) {
        actions.run(QuickLaunch(id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName, project: target.project, projectName: target.projectName, worktree: target.worktree, branch: target.branch, kind: kind, label: label, agentType: agentType, presetId: preset, placement: target.placement), model: model, open: open)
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
        .buttonStyle(.plain).disabled(!model.canManage || actions.blocking(target) != nil)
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
                    if model.bridgeIdentity != launch.host {
                        Text(WorkspaceActions.otherHostMessage).font(.subheadline).foregroundStyle(Theme.warning)
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        Label(launch.state.capitalized, systemImage: launch.state == "succeeded" ? "checkmark.circle" : "exclamationmark.circle")
                            .font(.subheadline.weight(.semibold)).foregroundStyle(launch.state == "succeeded" ? Theme.online : Theme.warning)
                        Text(launch.message ?? "The computer hasn't confirmed this yet. Check status and refresh the workspace before starting anything else.").font(.subheadline).textSelection(.enabled)
                        Text("Operation \(launch.id)").font(Theme.mono).foregroundStyle(Theme.muted).textSelection(.enabled)
                    }.padding(.vertical, 4)
                    Button("Check operation status") { busy = true; Task { await actions.checkStatus(launch, model: model); busy = false } }.disabled(busy || model.bridgeIdentity != launch.host)
                    Button(launch.reviewed ? "Workspace refreshed" : "Refresh workspace") { busy = true; Task { await actions.reviewWorkspace(launch, model: model); busy = false } }
                        .disabled(busy || launch.reviewed || model.bridgeIdentity != launch.host)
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

/// Every mesh computer's projects in one tree (MESH-ONE). Each row acts through the agent model of
/// the computer that owns it.
struct HomeView: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var actions: WorkspaceActions
    let pointGuardStatus: String
    let pointGuardTone: Color
    let openPointGuard: () -> Void
    let openAgent: (AgentMachine, ControlledAgent) -> Void
    var openBrowser: (PhoneBrowserRoute) -> Void = { _ in }
    let openConnections: () -> Void
    /// Whether the Point Guard session's computer serves it (`DeviceFeature.pointGuard`).
    var showsPointGuard = true
    /// A connection problem with the device sessions, shown with the other notices.
    var connectionNotice: AnyView? = nil
    /// A computer whose Home to launch in, set from Devices' Home (MESH-ONE).
    var homeLaunch: Binding<AgentMachine?> = .constant(nil)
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
                if showsPointGuard { pointGuardRow }
                if let connectionNotice { connectionNotice }
                notices
                // Project-first (MESH-TREE.3) over every computer (MESH-ONE): project → checkout
                // (branch) → agents. A computer's name shows only where the same branch is checked
                // out on two computers; an unreachable computer's rows stay, greyed.
                let machines = mesh.machines
                let groups = PhoneProjectGrouping.groups(machines, connected: mesh.connected)
                if !groups.isEmpty {
                    sectionHeader("PROJECTS")
                    ForEach(groups) { group in projectGroupTree(group) }
                }
                if let home = PhoneHomeGroup.make(machines, connected: mesh.connected, preferred: mesh.spawnHost) { homeTree(home, machines: machines) }
                if machines.isEmpty && !loading && mesh.agentModels.contains(where: { $0.connected && $0.permission != .off }) {
                    Text("No projects yet.").font(.footnote).foregroundStyle(Theme.muted).padding(.horizontal, 12).padding(.vertical, 10)
                }
                if loading && machines.isEmpty { ProgressView().frame(maxWidth: .infinity).padding(.top, 30) }
                ForEach(actions.unresolved.filter { mesh.model(for: $0.host) != nil }) { launch in
                    NoticeBanner(text: "\(launch.title) couldn't be confirmed.", systemImage: "questionmark.circle.fill", actionTitle: "Review") { actions.review = launch }.padding(.horizontal, 4).padding(.top, 8)
                }
            }.padding(.horizontal, 8).padding(.bottom, 16)
        }
        .background(WorkspaceSidebarPalette.background)
        .foregroundStyle(WorkspaceSidebarPalette.text)
        .refreshable { await mesh.refresh() }
        .safeAreaInset(edge: .bottom, spacing: 0) { footer }
        .toolbar(.hidden, for: .navigationBar)
        .sheet(item: $launchTarget) { target in
            if let owner = owner(target.host) {
                LaunchDialog(model: owner, actions: actions, target: target, open: openAgent,
                             newWorktree: target.isMachineHome ? nil : { creatingWorktree = target })
            }
        }
        .modifier(AgentManagement(models: AgentModels(mesh.agentModels), actions: actions, renaming: $renaming, stopping: $stopping, creatingWorktree: $creatingWorktree, open: openAgent))
        .sheet(item: $reordering) { machine in
            if let owner = owner(machine.host) { ProjectOrderSheet(model: owner, actions: actions, machine: machine) }
        }
        .confirmationDialog(removing.map { "Remove \($0.projectName) from \($0.machineName)?" } ?? "", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }), titleVisibility: .visible) {
            Button("Remove from \(removing?.machineName ?? "machine")", role: .destructive) {
                if let target = removing, let owner = owner(target.host) {
                    actions.run(QuickLaunch(id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName, project: target.project, projectName: target.projectName, worktree: nil, branch: nil, kind: "removeProject", label: target.projectName), model: owner, open: openAgent)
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
                guard let target = removingWorktree, let worktree = target.worktree, let owner = owner(target.host) else { return }
                actions.run(
                    QuickLaunch(
                        id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName,
                        project: target.project, projectName: target.projectName, worktree: worktree, branch: target.branch,
                        kind: "removeWorktreeLocal", label: target.branch ?? "worktree"),
                    model: owner, open: openAgent)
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
                if let conversion = actions.conversion, let owner = owner(conversion.launch.host) {
                    actions.convert(conversion, model: owner, open: openAgent)
                }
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
        .onChange(of: homeLaunch.wrappedValue?.id) { _, id in
            guard id != nil, let machine = homeLaunch.wrappedValue, let home = machine.machineHome else { return }
            homeLaunch.wrappedValue = nil
            launchTarget = WorkspaceTarget(
                host: machine.host, machine: machine.id, machineName: machine.name,
                project: home.id, projectName: "Home", isMachineHome: true)
        }
        .onAppear { collapsed = (try? JSONDecoder().decode(Set<String>.self, from: collapsedRows)) ?? [] }
        .onChange(of: collapsed) { _, rows in
            if let data = try? JSONEncoder().encode(rows) { collapsedRows = data }
        }
    }

    // MARK: Rows

    private var pointGuardRow: some View {
        Button(action: openPointGuard) {
            HStack(spacing: 10) {
                Image("PurePointLogo").resizable().scaledToFit().frame(width: 22, height: 22).accessibilityHidden(true)
                Text("Point Guard").font(.system(size: 16, weight: .semibold))
                Spacer()
                HStack(spacing: 5) { StatusDot(color: pointGuardTone, size: 6); Text(pointGuardStatus) }
                    .font(.caption).foregroundStyle(Theme.muted)
                Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.faint)
            }.padding(.horizontal, 10).frame(minHeight: 46).contentShape(Rectangle())
        }.buttonStyle(WorkspaceSidebarButtonStyle()).accessibilityHint("Open Point Guard chat")
    }
    /// The computer that owns a row: its agent model.
    private func owner(_ host: String) -> AgentControlModel? { mesh.model(for: host) }
    private func canManage(_ host: String) -> Bool { owner(host)?.canManage ?? false }
    private var loading: Bool { mesh.agentModels.contains(where: \.loading) }

    @ViewBuilder private var notices: some View {
        let connected = mesh.agentModels.filter(\.connected)
        if connected.isEmpty {
            NoticeBanner(text: "Not connected to a computer. Agents below are cached and can't be opened.", systemImage: "wifi.slash").padding(.horizontal, 4).padding(.top, 6)
        } else if connected.contains(where: { !$0.served(DeviceFeature.terminals) }) {
            NoticeBanner(text: "This computer's PurePoint doesn't serve agents to devices yet. Update it.", systemImage: "arrow.down.circle").padding(.horizontal, 4).padding(.top, 6)
        }
        if !connected.isEmpty, connected.allSatisfy({ $0.permission == .off }), connected.contains(where: { $0.served(DeviceFeature.terminals) }) {
            VStack(spacing: 10) {
                Image(systemName: "lock").font(.title2).foregroundStyle(Theme.muted)
                    .frame(width: 56, height: 56).background(Color(hex: 0x1F1F23), in: Circle())
                Text("No terminal access.")
                    .font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            }.frame(maxWidth: .infinity).padding(.horizontal, 32).padding(.top, 48).accessibilityElement(children: .combine)
        }
        ForEach(errors, id: \.self) { error in NoticeBanner(text: error).padding(.horizontal, 4).padding(.top, 6) }
        if let failure = actions.failure {
            NoticeBanner(text: failure, actionTitle: "OK") { actions.failure = nil }.padding(.horizontal, 4).padding(.top, 6)
        }
    }
    /// Each computer's error, once.
    private var errors: [String] {
        var seen = Set<String>()
        return mesh.agentModels.compactMap(\.error).filter { seen.insert($0).inserted }
    }
    private func sectionHeader(_ title: String) -> some View {
        Text(title).font(.system(size: 11, weight: .semibold)).tracking(0.4).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
            .padding(.horizontal, 12).padding(.top, 16).padding(.bottom, 4).accessibilityAddTraits(.isHeader)
    }
    private func key(_ parts: String...) -> String { WorkspaceLocation.key(parts) }
    private func toggle(_ key: String) { withAnimation(.easeOut(duration: 0.15)) { if collapsed.contains(key) { collapsed.remove(key) } else { collapsed.insert(key) } } }
    private func disclosure(_ key: String, label: String) -> some View {
        Button { toggle(key) } label: {
            Image(systemName: "chevron.down").font(.system(size: 10, weight: .bold)).foregroundStyle(Theme.faint)
                .rotationEffect(.degrees(collapsed.contains(key) ? -90 : 0)).frame(width: 26, height: 40).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(label).accessibilityValue(collapsed.contains(key) ? "Collapsed" : "Expanded")
    }
    private func plusButton(_ label: String, host: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: "plus").font(.footnote.weight(.semibold)).foregroundStyle(Theme.muted).frame(width: 40, height: 40).contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(!canManage(host)).accessibilityLabel(label)
    }

    /// The Home group (MESH-ONE), drawn as a project row: every computer's running Home
    /// sessions one level in. Its + starts a Home session.
    @ViewBuilder private func homeTree(_ home: PhoneHomeGroup, machines: [AgentMachine]) -> some View {
        let homeKey = key("home")
        HStack(spacing: 8) {
            disclosure(homeKey, label: "Home")
            Image(systemName: "folder").font(.footnote).foregroundStyle(WorkspaceSidebarPalette.projectIcon)
            Text("Home").font(.subheadline.weight(.semibold)).lineLimit(1)
            Spacer()
            if let machine = home.launchMachine, let project = machine.machineHome {
                plusButton("New in Home on \(machine.name)", host: machine.host) {
                    launchTarget = WorkspaceTarget(
                        host: machine.host, machine: machine.id, machineName: machine.name,
                        project: project.id, projectName: "Home", isMachineHome: true)
                }
            }
        }.padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(homeKey) }
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        if !collapsed.contains(homeKey) {
            ForEach(home.sessions) { session in
                agentRow(session.machine, session.agent, indent: 50,
                         computer: session.namesComputer ? session.machine.name : nil)
            }
            ForEach(machines, id: \.key) { machine in
                if let project = machine.machineHome {
                    startingRows(machine, project: project.id, worktree: nil, indent: 50)
                }
            }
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
            if let target { plusButton("New in \(group.name)", host: target.host) { launchTarget = target }.disabled(!available || !canManage(target.host)) }
        }.padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(groupKey) }
        .contextMenu {
            if let target {
                Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !canManage(target.host))
                Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !canManage(target.host))
            }
        }
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        if !collapsed.contains(groupKey) {
            let named = group.branchesOnSeveralComputers
            ForEach(group.checkouts) { checkout in
                checkoutTree(checkout, upstream: group.upstreamNote(for: checkout),
                             namesComputer: checkout.project.identity?.currentBranch.map(named.contains) ?? false)
            }
            ForEach(group.checkouts) { checkout in checkoutWorktrees(checkout, named: named) }
        }
    }

    private func checkoutTarget(_ checkout: PhoneProjectCheckout) -> WorkspaceTarget {
        WorkspaceTarget(host: checkout.machine.host, machine: checkout.machine.id, machineName: checkout.machine.name,
                        project: checkout.project.id, projectName: checkout.project.name)
    }

    /// The computer's name, only on a row whose branch is checked out on two computers.
    private func locationBadge(_ location: PhoneCheckoutLocation) -> some View { locationBadge(location.badge) }

    private func locationBadge(_ name: String) -> some View {
        Text(name).font(.caption2.weight(.medium)).lineLimit(1)
            .foregroundStyle(WorkspaceSidebarPalette.secondaryText)
            .padding(.horizontal, 6).padding(.vertical, 2)
            .background(Color.white.opacity(0.08), in: Capsule())
            .accessibilityLabel("on \(name)")
    }

    /// A checkout's main row (its branch, or its name from a daemon below 23) and its root agents.
    /// An unreachable computer's checkouts stay, greyed, with its last-known state (D-H23).
    @ViewBuilder private func checkoutTree(_ checkout: PhoneProjectCheckout, upstream: (note: String, status: PhoneUpstreamStatus)?, namesComputer: Bool) -> some View {
        let machine = checkout.machine, project = checkout.project
        let checkoutKey = key(machine.key, project.id)
        let owner = owner(machine.host)
        let manages = owner?.canManage ?? false
        let available = checkout.isReachable
        let online = checkout.location.isReachable
        let target = checkoutTarget(checkout)
        HStack(spacing: 8) {
            disclosure(checkoutKey, label: "\(checkout.title) on \(checkout.location.badge)")
            Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(checkout.title).font(.subheadline).lineLimit(1).truncationMode(.middle)
            if namesComputer { locationBadge(checkout.location) }
            if let upstream {
                // C16: ahead/behind against the upstream, as of the computer's last fetch, in the
                // quiet tone on every client (Rev 2.3.1).
                Text(upstream.note).font(.caption2.monospacedDigit()).lineLimit(1)
                    .foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                    .accessibilityLabel(upstream.status.summary())
            }
            if !available { Text(online ? "Unavailable" : "Offline").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer()
            plusButton("New in \(checkout.title) on \(machine.name)", host: machine.host) { launchTarget = target }.disabled(!available || !manages)
        }.padding(.leading, 16).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(checkoutKey) }
        .opacity(online ? 1 : 0.55)
        .contextMenu {
            Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !manages)
            Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !manages)
            Button("Reorder Projects…", systemImage: "arrow.up.arrow.down") { reordering = machine }
                .disabled(!online || !(owner?.canReorderProjects ?? false) || (machine.protocolVersion ?? 0) < 14
                    || (machine.registeredProjects?.count ?? 0) < 2)
            Divider()
            // An old worktree manifest makes the project unavailable until it is converted.
            if project.needsWorktreeMigration {
                Button("Convert…", systemImage: "arrow.triangle.2.circlepath") {
                    guard let owner else { return }
                    actions.run(QuickLaunch(id: UUID().uuidString, host: target.host, machine: target.machine, machineName: target.machineName, project: target.project, projectName: target.projectName, worktree: nil, branch: nil, kind: "migrateWorktrees", label: target.projectName), model: owner, open: openAgent)
                }.disabled(!online || !manages)
            }
            // Removes it on the machine for every device; older daemons cannot.
            Button("Remove from \(machine.name)…", systemImage: "trash", role: .destructive) { removing = target }
                .disabled(!online || !manages || (machine.protocolVersion ?? 0) < 13)
        }
        if let reason = checkout.location.unreachableReason {
            Text(reason).font(.caption).foregroundStyle(Theme.muted).padding(.leading, 58).padding(.trailing, 12).padding(.bottom, 4)
        }
        if let error = project.error ?? project.identity?.gitIdentityError {
            Text(error).font(.caption).foregroundStyle(Theme.warning).padding(.leading, 58).padding(.bottom, 4)
        }
        if !collapsed.contains(checkoutKey) {
            let rows = WorkspaceSidebarRow.rows(saved: project.workspaces, agents: machine.agents.filter { $0.projectRoot == project.id })
            Group {
                ForEach(rows[nil] ?? []) { row in sidebarRow(machine, project, row, indent: 58) }
                startingRows(machine, project: project.id, worktree: nil, indent: 58)
                let orphans = rows.filter { key, _ in key != nil && !checkout.worktrees.contains { $0.id == key } }
                    .sorted { ($0.key ?? "") < ($1.key ?? "") }.flatMap(\.value)
                if !orphans.isEmpty {
                    Label("Worktree unavailable", systemImage: "questionmark.folder").font(.footnote).foregroundStyle(Theme.muted).padding(.leading, 58).frame(minHeight: 32)
                    ForEach(orphans) { row in sidebarRow(machine, project, row, indent: 74) }
                }
            }.opacity(online ? 1 : 0.55)
        }
    }

    /// A checkout's worktrees, nested under their parents; `named` are the branches checked out
    /// on two computers, whose rows show the computer's name.
    @ViewBuilder private func checkoutWorktrees(_ checkout: PhoneProjectCheckout, named: Set<String>) -> some View {
        let machine = checkout.machine, project = checkout.project
        let rows = WorkspaceSidebarRow.rows(saved: project.workspaces, agents: machine.agents.filter { $0.projectRoot == project.id })
        ForEach(WorkspaceWorktreeRow.hierarchy(checkout.worktrees)) { row in
            if !row.ancestors.contains(where: { collapsed.contains(key(machine.key, project.id, $0)) }) {
                worktreeTree(machine, project, row.worktree, rows: rows[row.worktree.id] ?? [], available: checkout.isReachable,
                             location: checkout.location, namesComputer: named.contains(row.worktree.branch),
                             indent: 16 + CGFloat(row.ancestors.count) * 16)
            }
        }
    }

    @ViewBuilder private func worktreeTree(_ machine: AgentMachine, _ project: WorkspaceProject, _ worktree: WorkspaceWorktree, rows: [WorkspaceSidebarRow], available: Bool, location: PhoneCheckoutLocation, namesComputer: Bool, indent: CGFloat) -> some View {
        let worktreeKey = key(machine.key, project.id, worktree.id)
        let owner = owner(machine.host)
        let manages = owner?.canManage ?? false
        let agents = machine.agents.filter { $0.projectRoot == project.id && $0.worktreeId == worktree.id }
        let active = worktree.status.isEmpty || worktree.status.lowercased() == "active"
        let target = WorkspaceTarget(host: machine.host, machine: machine.id, machineName: machine.name, project: project.id, projectName: project.name, worktree: worktree.id, branch: worktree.branch)
        HStack(spacing: 8) {
            disclosure(worktreeKey, label: worktree.branch)
            Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(worktree.branch.isEmpty ? worktree.name : worktree.branch).font(.subheadline).lineLimit(1).truncationMode(.middle)
            if namesComputer { locationBadge(location) }
            if !active { Text(worktree.status.capitalized).font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer(minLength: 4)
            if !agents.isEmpty {
                Text("\(agents.count)").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(Color(hex: 0xB4B4BC))
                    .frame(minWidth: 18, minHeight: 18).padding(.horizontal, 3).background(Color.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
                    .accessibilityLabel("\(agents.count) agents")
            }
            plusButton("New in \(worktree.branch) on \(machine.name)", host: machine.host) { launchTarget = target }.disabled(!available || !active || !manages)
        }.padding(.leading, indent).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(worktreeKey) }
        .opacity(location.isReachable ? 1 : 0.55)
        .contextMenu {
            Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !active || !manages)
            Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !active || !manages)
            if owner?.localWorktreeRemovalSupported == true {
                Button("Remove locally only…", systemImage: "trash", role: .destructive) { removingWorktree = target }
                    .disabled(!available || !manages
                        || (owner?.scopedWorkspaceInventorySupported != true && machine.metadataStatus != "complete"))
            }
        }
        if !collapsed.contains(worktreeKey) {
            Group {
                ForEach(rows) { row in sidebarRow(machine, project, row, indent: indent + 42) }
                startingRows(machine, project: project.id, worktree: worktree.id, indent: indent + 42)
            }.opacity(location.isReachable ? 1 : 0.55)
        }
    }

    private func startingRows(_ machine: AgentMachine, project: String, worktree: String?, indent: CGFloat) -> some View {
        ForEach(actions.starting(host: machine.host, machine: machine.id, project: project, worktree: worktree)) { launch in
            HStack(spacing: 9) {
                ProgressView().controlSize(.mini).tint(Theme.accentText)
                Text("Starting \(launch.label)…").font(.subheadline).foregroundStyle(Theme.muted)
                Spacer()
            }.padding(.leading, indent).frame(minHeight: 40).background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 8))
        }
    }

    private func agentRow(_ machine: AgentMachine, _ agent: ControlledAgent, indent: CGFloat, computer: String? = nil) -> some View {
        agentRow(machine, WorkspaceSidebarRow(id: agent.id, agents: [agent], panes: 1, tabs: 1), indent: indent, computer: computer)
    }

    @ViewBuilder private func sidebarRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        if row.isBrowserOnly {
            browserRow(machine, project, row, indent: indent)
        } else {
            agentRow(machine, row, indent: indent)
        }
    }

    /// A saved workspace showing only browser tabs: opens the browser, not an agent (PHBR-12).
    private func browserRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        let owner = owner(machine.host)
        let browserSupported = owner?.browserSupported ?? false
        let available = (owner?.connected ?? false) && machine.online && machine.metadataStatus != "error"
            && browserSupported && owner?.permission != .off
        let route = PhoneBrowserRoute(host: machine.host, machine: machine.id, project: project.id, workspaceId: row.id, browserTabs: row.browserTabs)
        return Button { if available { openBrowser(route) } } label: {
            HStack(spacing: 9) {
                Image(systemName: "globe").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon).frame(width: 14)
                Text("Browser").font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
                WorkspaceCounts(panes: row.panes, tabs: row.tabs)
                if !available {
                    Text(browserSupported ? "Unavailable" : "Update needed").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                }
                Spacer()
            }.padding(.leading, indent).padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle())
        }
        .buttonStyle(WorkspaceSidebarButtonStyle(selected: false)).disabled(!available)
        .accessibilityLabel((["Browser", machine.name] + WorkspaceCounts.descriptions(panes: row.panes, tabs: row.tabs)).joined(separator: ", "))
    }

    /// `computer` names the row's computer: a Home session while two computers run some.
    private func agentRow(_ machine: AgentMachine, _ row: WorkspaceSidebarRow, indent: CGFloat, computer: String? = nil) -> some View {
        let agent = row.primary
        let owner = owner(machine.host)
        let manages = owner?.canManage ?? false
        let available = (owner?.connected ?? false) && machine.online && machine.metadataStatus != "error"
        let entry = AgentShortcut(scope: AgentScope(host: machine.host, machine: machine.id, agent: agent.id), machine: machine, agent: agent)
        let selected = available && owner?.selected == entry.scope
        let target = WorkspaceTarget.forAgent(agent, machine: machine, host: machine.host)
        return HStack(spacing: 0) {
            Button { if available { openAgent(machine, agent) } } label: {
                HStack(spacing: 9) {
                    WorkspaceAgentStatus(agent: row.statusAgent(available: available), available: available)
                    Text(agent.displayName).font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
                    if let computer { locationBadge(computer) }
                    WorkspaceCounts(panes: row.panes, tabs: row.tabs)
                    if available {
                        AgentStatePill(agent: row.statusAgent(available: available), available: available)
                    } else {
                        Text("Unavailable").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                    }
                    Spacer()
                }.padding(.leading, indent).padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle())
            }
            .buttonStyle(WorkspaceSidebarButtonStyle(selected: selected)).disabled(!available)
            .accessibilityAddTraits(selected ? .isSelected : [])
            .accessibilityLabel(([agent.displayName, machine.name, agent.agentType, row.statusAgent(available: available).sidebarStatus(available: available).accessibilityDescription] + WorkspaceCounts.descriptions(panes: row.panes, tabs: row.tabs)).joined(separator: ", "))
            .contextMenu {
                Button("Rename…", systemImage: "pencil") { renaming = entry }.disabled(!manages || agent.projectRoot == nil)
                Button("Stop agent…", systemImage: "stop.circle", role: .destructive) { stopping = entry }.disabled(!manages || agent.projectRoot == nil)
            }
            if let target {
                plusButton("New in \(target.branch ?? target.projectName)", host: target.host) { launchTarget = target }
                    .disabled(!available || !manages)
            }
        }
    }

    private var footer: some View {
        HStack {
            Button(action: openConnections) {
                Label("Devices", systemImage: "point.3.connected.trianglepath.dotted").font(.subheadline.weight(.medium)).foregroundStyle(Theme.ink).frame(minHeight: 44)
            }.buttonStyle(.plain).accessibilityIdentifier("open-devices")
            Spacer()
            Button { Task { await mesh.refresh() } } label: {
                Group { if loading { ProgressView() } else { Image(systemName: "arrow.clockwise") } }.foregroundStyle(Theme.muted).frame(width: 44, height: 44)
            }.buttonStyle(.plain).disabled(!mesh.agentModels.contains { $0.connected && $0.permission != .off }).accessibilityLabel("Refresh")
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
    /// A chat panel from More (Sessions…, Rename…, Stats, Saved permissions), as a sheet.
    @State private var chatPanel: AgentChatMorePanel?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @ScaledMetric(relativeTo: .caption) private var contextRowHeight: CGFloat = 36
    @ScaledMetric(relativeTo: .caption) private var tabRowHeight: CGFloat = 34

    private var machine: AgentMachine? { model.machines.first { $0.id == model.selected?.machine } }
    private var entry: AgentShortcut? {
        guard let selected = model.selected, let machine, let agent = model.agent else { return nil }
        return AgentShortcut(scope: selected, machine: machine, agent: agent)
    }
    private var siblings: [ControlledAgent] {
        guard let machine, let agent = model.agent else { return [] }
        return machine.agents.filter { $0.projectRoot == agent.projectRoot && $0.worktreeId == agent.worktreeId }
    }
    private func agentNames(for conversation: PhoneConversation) -> [String: String] {
        guard model.selected == conversation.scope, model.bridgeIdentity == conversation.scope.host,
              let machine, machine.online,
              let root = model.agent?.projectRoot else { return [:] }
        let peers = machine.agents.filter { $0.projectRoot == root }
        return Dictionary(peers.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    private var target: WorkspaceTarget? {
        guard let machine, let agent = model.agent else { return nil }
        return WorkspaceTarget.forAgent(agent, machine: machine, host: model.bridgeIdentity)
    }

    private var layoutInScope: AgentWorkspaceLayout? {
        guard layoutTarget == target?.id, let layout, let scope = model.selected,
              layoutAnchor == scope || layout.location(ofAgent: scope.agent) != nil else { return nil }
        return layout
    }
    private var compact: Bool {
        guard UIDevice.current.userInterfaceIdiom == .phone, let target, !target.isMachineHome,
              let agent = model.agent else { return false }
        return agent.isChat || layoutInScope?.location(ofAgent: agent.id) != nil
    }

    private struct LayoutLoad: Hashable {
        let scope: AgentScope
        let project: String
        let targetId: String
    }

    private var layoutLoad: LayoutLoad? {
        guard compact, scenePhase != .background, model.connected, model.workspaceLayoutSupported,
              model.permission != .off, let scope = model.selected, let target
        else { return nil }
        return LayoutLoad(scope: scope, project: target.project, targetId: target.id)
    }

    var body: some View {
        VStack(spacing: 0) {
            if compact, let target {
                compactHeader(target)
            } else if (UIDevice.current.userInterfaceIdiom != .phone || model.agent?.isChat == false || target?.isMachineHome == true),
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
                if coversChat, let inactiveSurface {
                    if inactiveSurface.kind == "browser", let browserTab = inactiveSurface.browserTab,
                       model.browserSupported, let scope = model.selected, let target {
                        PhoneBrowserView(model: model, machine: scope.machine, project: target.project,
                                         tabId: browserTab, url: inactiveSurface.url)
                            .id(browserTab)
                    } else {
                        VStack(spacing: 6) {
                            Text(tabLabel(inactiveSurface, full: true))
                                .font(.subheadline).foregroundStyle(Theme.muted)
                            if inactiveSurface.kind == "browser" {
                                Text(model.browserSupported ? "This browser has not opened a page yet."
                                     : PhoneBrowserDriver.updateNeeded)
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
                         newWorktree: target.placement == nil && !target.isMachineHome ? { creatingWorktree = target } : nil,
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
        .sheet(isPresented: $planPresented) {
            if let plan = model.conversation?.snapshot.flatMap({ AgentChatPlanProgress(items: $0.items) }) {
                AgentChatPlanPanel(plan: plan, isPopover: true)
                    .modifier(AgentChatSheetChrome(dismiss: { planPresented = false }))
            }
        }
        .modifier(AgentManagement(models: AgentModels([model]), actions: actions, renaming: $renaming, stopping: $stopping, creatingWorktree: $creatingWorktree, open: open))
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
        // Losing the selection (permission off, bridge change, agent stopped) returns to the sidebar.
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
            layoutAnchor = AgentScope(host: model.bridgeIdentity, machine: machine.id, agent: agent.id)
            open(machine.on(model.bridgeIdentity), agent)
        }
    }

    private func selectTab(_ selection: AgentWorkspaceLayout.Selection) {
        guard !selecting, let layout = layoutInScope, let target, let anchor = model.selected,
              let tab = layout.tab(at: selection) else { return }
        let save = model.canManage && model.workspaceLayoutSelectionSupported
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
        case "point_guard": return "Point Guard"
        case "browser":
            guard let url = tab.url, !url.isEmpty else { return "Browser" }
            return full ? url : PhoneBrowserAddress.host(of: url)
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
        // Older or offline bridges can only identify the open chat.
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
        let context = [target.projectName, target.branch ?? "", target.machineName].filter { !$0.isEmpty }.joined(separator: " · ")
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
                .accessibilityLabel(AgentChatHeaderText.placeLabel(
                    project: target.projectName, branch: target.branch, machine: target.machineName))
                .accessibilityHint("Shows usage")
                .accessibilityIdentifier("managed-chat-context")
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
                    .disabled(!model.canManage || layoutInScope == nil || selectedTab == nil || selecting)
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
            if model.canManage {
                Section {
                    Button("Split Below", systemImage: "rectangle.split.1x2") { place(.splitBelow, target: target) }
                        .disabled(layoutInScope?.canSplit != true || selectedTab == nil || selecting)
                    Button("New Agent", systemImage: "plus") { launchTarget = target }
                } header: { Text("Workspace actions") }
            }
            Section {
                if isDisplayingAgent, model.permission == .control, model.conversation == nil {
                    let token = model.screenToken
                    Toggle("Raw typing", systemImage: "keyboard", isOn: Binding(
                        get: { model.rawTyping },
                        set: { model.setRawTyping($0, screen: token) }))
                    .disabled(!model.controlEnabled)
                }
                if model.canManage, isDisplayingAgent, let entry, entry.agent.projectRoot != nil {
                    Button("Rename…", systemImage: "pencil") { renaming = entry }
                }
                Button("Refresh", systemImage: "arrow.clockwise") {
                    Task {
                        if isDisplayingAgent { model.conversation?.refresh() }
                        await model.refresh()
                        if let load = layoutLoad { await reloadLayout(load) }
                    }
                }
                if model.canManage, isDisplayingAgent, let entry, entry.agent.projectRoot != nil {
                    Button("Stop agent…", systemImage: "stop.circle", role: .destructive) { stopping = entry }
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
        switch model.agent?.agentType {
        case "claude": return "Claude"
        case "codex": return "Codex"
        case "opencode": return "OpenCode"
        default: return model.agent?.displayName ?? "Agent"
        }
    }

    /// Sessions… Open and Fork: the daemon started a chat in this worktree; show it once the
    /// machine lists it.
    private func openSpawnedAgent(_ agentId: String) {
        guard let machineId = machine?.id else { return }
        Task {
            for _ in 0..<5 {
                if let machine = model.machines.first(where: { $0.id == machineId }),
                   let agent = machine.agents.first(where: { $0.id == agentId }) {
                    open(machine.on(model.bridgeIdentity), agent)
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
                    StatusDot(color: model.agent?.tone(available: model.connected) ?? Color(hex: 0x6A6A72))
                    Text(context.agentName).font(.headline).lineLimit(1)
                    if let agent = model.agent { AgentStatePill(agent: agent, available: model.connected) }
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
            if model.permission == .control && model.conversation == nil {
                Toggle(isOn: Binding(get: { model.rawTyping }, set: { model.setRawTyping($0, screen: token) })) {
                    Label("Raw typing", systemImage: "keyboard")
                }.disabled(!model.controlEnabled)
            }
            Button("Rename…", systemImage: "pencil") { renaming = entry }.disabled(!model.canManage || entry?.agent.projectRoot == nil)
            Button("Refresh", systemImage: "arrow.clockwise") { Task { await model.refresh() } }
            Section {
                Button("Stop agent…", systemImage: "stop.circle", role: .destructive) { stopping = entry }.disabled(!model.canManage || entry?.agent.projectRoot == nil)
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
                        if !selected, let machine { open(machine.on(model.bridgeIdentity), agent) }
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
                    }.buttonStyle(.plain).disabled(!model.canManage).accessibilityLabel("New in this worktree")
                }
            }
        }
        .frame(height: 34).background(Theme.chrome)
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.line).frame(height: 1) }
    }
}
