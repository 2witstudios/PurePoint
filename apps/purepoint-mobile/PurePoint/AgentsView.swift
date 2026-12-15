import SwiftUI
import UIKit
import PhotosUI
import UniformTypeIdentifiers

// MARK: - Theme

/// Dark workspace palette shared with the desktop Point Guard surfaces.
enum Theme {
    static let ground = Color(hex: 0x18181B)
    static let chrome = Color(hex: 0x121214)
    static let surface = Color(hex: 0x222226)
    static let cardBackground = surface
    static let raised = Color(hex: 0x2A2A2F)
    static let bubble = Color(hex: 0x26262B)
    static let ink = Color(hex: 0xECECEE)
    static let muted = Color(hex: 0xA1A1AA)
    static let faint = Color(hex: 0x7C7C85)
    static let line = Color.white.opacity(0.06)
    static let accent = Color(hex: 0xFF7A1A)
    static let accentText = Color(hex: 0xFF8A3D)
    static let online = Color(hex: 0x30D158)
    static let offline = Color(hex: 0xFF453A)
    static let warning = Color(hex: 0xFFB340)
    static let danger = Color(hex: 0xFF7A70)
    static let mono = Font.system(.caption, design: .monospaced)
    static let terminalBackground = UIColor(red: 0x18 / 255, green: 0x18 / 255, blue: 0x1B / 255, alpha: 1)
}

extension Color {
    init(hex: UInt32) {
        self.init(.sRGB, red: Double((hex >> 16) & 0xFF) / 255, green: Double((hex >> 8) & 0xFF) / 255, blue: Double(hex & 0xFF) / 255, opacity: 1)
    }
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
    var displayName: String { name.isEmpty ? id : name }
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

/// One-line notice used instead of free-floating paragraphs of status text.
struct NoticeBanner: View {
    let text: String
    var systemImage = "exclamationmark.triangle.fill"
    var tint: Color = Theme.warning
    var actionTitle: String? = nil
    var action: (() -> Void)? = nil
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: systemImage).font(.footnote).foregroundStyle(tint).accessibilityHidden(true)
            Text(text).font(.footnote).foregroundStyle(Theme.ink).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let actionTitle, let action {
                Button(actionTitle, action: action).font(.footnote.weight(.semibold)).foregroundStyle(Theme.accentText).buttonStyle(.borderless)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 9)
        .background(tint.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .accessibilityElement(children: .combine)
    }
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
        guard model.canManage, model.bridgeIdentity == launch.host else {
            failure = "Managing workspaces needs Full access for this phone, set on the computer you paired with."; return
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

    /// The explicit "Use local <base> at <sha>" choice after a failed fetch: a new request.
    func useLocalBase(_ retry: FetchRetry, model: AgentControlModel, open: @escaping (AgentMachine, ControlledAgent) -> Void) {
        fetchRetry = nil
        run(retry.launch.usingLocalBase(id: UUID().uuidString), model: model, open: open)
    }

    /// Refreshes the authoritative workspace; only a complete read of the project lets the person clear the request.
    /// Status and inventory come from the connected bridge, so they only describe a request made through it.
    static let otherHostMessage = "This request was made through another paired computer. Select it in Devices to review it."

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
            if launch.kind == "removeProject", status.state == "succeeded" {
                await model.refresh()
            }
            var updated = launch; updated.state = status.state; updated.message = status.message
            update(updated); if review?.id == launch.id { review = updated }
        } catch { failure = error.localizedDescription }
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
            .confirmationDialog(stopping.map { "Stop \($0.agent.displayName)?" } ?? "", isPresented: Binding(get: { stopping != nil }, set: { if !$0 { stopping = nil } }), titleVisibility: .visible) {
                Button("Stop agent", role: .destructive) {
                    if let entry = stopping, let launch = Self.request("stop", entry, model: model) { actions.run(launch, model: model, open: open) }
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
                                Text(checkout.isReachable ? checkout.location.badge : "\(checkout.location.badge) (offline)")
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
        AgentManagement.validName(name) && model.canManage && (!picksLocation || chosen?.isReachable == true)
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
                        NoticeBanner(text: "Launching needs Full access for this phone, set on the computer you paired with.", systemImage: "lock.fill", tint: Theme.muted).padding(.horizontal, 12).padding(.top, 10)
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
                Section { } footer: { Text("Nothing is resent after reconnecting. An unknown status doesn't mean it failed: check status or refresh the workspace before clearing it, so a launch that did commit isn't started twice.") }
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
    let pointGuardStatus: String
    let pointGuardTone: Color
    let openPointGuard: () -> Void
    let openAgent: (AgentMachine, ControlledAgent) -> Void
    var openBrowser: (PhoneBrowserRoute) -> Void = { _ in }
    let openConnections: () -> Void
    /// Replaces the Point Guard row: a mesh device session has no Point Guard chat.
    var header: AnyView? = nil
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
                if let header { header } else { pointGuardRow }
                notices
                if model.permission != .off {
                    // Project-first (MESH-TREE.3): project → checkout (branch, computer badge) →
                    // agents, then the Computers section with Home agents and connection state.
                    let groups = PhoneProjectGrouping.groups(model.machines, connected: model.connected)
                    if !groups.isEmpty {
                        sectionHeader("PROJECTS")
                        ForEach(groups) { group in projectGroupTree(group) }
                    }
                    if !model.machines.isEmpty {
                        sectionHeader("COMPUTERS")
                        ForEach(PhoneProjectGrouping.computers(model.machines)) { machine in machineTree(machine) }
                    }
                    if model.machines.isEmpty && !model.loading && model.connected {
                        Text("No machines. Pull to refresh, or register a project with pu on your computer.").font(.footnote).foregroundStyle(Theme.muted).padding(.horizontal, 12).padding(.vertical, 10)
                    }
                    if model.loading && model.machines.isEmpty { ProgressView().frame(maxWidth: .infinity).padding(.top, 30) }
                }
                ForEach(actions.unresolved.filter { $0.host == model.bridgeIdentity }) { launch in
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
                         newWorktree: target.isMachineHome ? nil : { creatingWorktree = target })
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
        .onAppear { collapsed = (try? JSONDecoder().decode(Set<String>.self, from: collapsedRows)) ?? [] }
        .onChange(of: collapsed) { _, rows in
            if let data = try? JSONEncoder().encode(rows) { collapsedRows = data }
        }
        .onChange(of: model.bridgeIdentity) { _, _ in
            launchTarget = nil; creatingWorktree = nil; renaming = nil; stopping = nil; removing = nil; removingWorktree = nil; reordering = nil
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
    @ViewBuilder private var notices: some View {
        if !model.connected {
            NoticeBanner(text: "Bridge disconnected. Agents below are cached and can't be opened.", systemImage: "wifi.slash").padding(.horizontal, 4).padding(.top, 6)
        }
        if model.permission == .off {
            VStack(spacing: 10) {
                Image(systemName: "lock").font(.title2).foregroundStyle(Theme.muted)
                    .frame(width: 56, height: 56).background(Color(hex: 0x1F1F23), in: Circle())
                Text("Terminal access is off. Enable it on the computer you paired with (Devices on a Mac, pu phone on Linux).")
                    .font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
            }.frame(maxWidth: .infinity).padding(.horizontal, 32).padding(.top, 48).accessibilityElement(children: .combine)
        }
        if let error = model.error { NoticeBanner(text: error).padding(.horizontal, 4).padding(.top, 6) }
        if let failure = actions.failure {
            NoticeBanner(text: failure, actionTitle: "OK") { actions.failure = nil }.padding(.horizontal, 4).padding(.top, 6)
        }
    }
    private func sectionHeader(_ title: String) -> some View {
        Text(title).font(.system(size: 11, weight: .semibold)).tracking(0.4).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
            .padding(.horizontal, 12).padding(.top, 16).padding(.bottom, 4).accessibilityAddTraits(.isHeader)
    }
    private func key(_ parts: String...) -> String { WorkspaceLocation.key([model.bridgeIdentity] + parts) }
    private func toggle(_ key: String) { withAnimation(.easeOut(duration: 0.15)) { if collapsed.contains(key) { collapsed.remove(key) } else { collapsed.insert(key) } } }
    private func disclosure(_ key: String, label: String) -> some View {
        Button { toggle(key) } label: {
            Image(systemName: "chevron.down").font(.system(size: 10, weight: .bold)).foregroundStyle(Theme.faint)
                .rotationEffect(.degrees(collapsed.contains(key) ? -90 : 0)).frame(width: 26, height: 40).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(label).accessibilityValue(collapsed.contains(key) ? "Collapsed" : "Expanded")
    }
    private func plusButton(_ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: "plus").font(.footnote.weight(.semibold)).foregroundStyle(Theme.muted).frame(width: 40, height: 40).contentShape(Rectangle())
        }.buttonStyle(.plain).disabled(!model.canManage).accessibilityLabel(label)
    }

    @ViewBuilder private func machineTree(_ machine: AgentMachine) -> some View {
        let machineKey = key(machine.id)
        let online = machine.online && model.connected
        HStack(spacing: 8) {
            disclosure(machineKey, label: machine.name)
            StatusDot(color: !model.connected ? WorkspaceSidebarPalette.icon : machine.online ? Theme.online : Theme.offline)
            Image(systemName: "desktopcomputer").font(.footnote).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(machine.name).font(.subheadline.weight(.semibold)).lineLimit(1)
            Spacer()
            Text(!model.connected ? "Unavailable" : machine.online ? "Online" : "Offline").font(.caption).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
            if let home = machine.machineHome {
                plusButton("New in Home on \(machine.name)") {
                    launchTarget = WorkspaceTarget(
                        host: model.bridgeIdentity, machine: machine.id, machineName: machine.name,
                        project: home.id, projectName: "Home", isMachineHome: true)
                }.disabled(!online || !home.available)
            }
        }.padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(machineKey) }
        .contextMenu {
            Button("Reorder Projects…", systemImage: "arrow.up.arrow.down") { reordering = machine }
                .disabled(!online || !model.canReorderProjects || (machine.protocolVersion ?? 0) < 14
                    || (machine.registeredProjects?.count ?? 0) < 2)
        }
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        if !collapsed.contains(machineKey) {
            if !machine.online, let error = machine.error {
                Text(error).font(.footnote).foregroundStyle(Theme.muted).padding(.leading, 34).padding(.trailing, 12).padding(.bottom, 6)
            }
            if machine.metadataStatus != nil && machine.metadataStatus != "complete" {
                NoticeBanner(text: machine.metadataError ?? "Project metadata incomplete. Refresh to retry.").padding(.leading, 28).padding(.bottom, 4)
            }
            if let home = machine.machineHome {
                ForEach(machine.agents.filter { $0.projectRoot == home.id }) { agent in
                    agentRow(machine, agent, indent: 42)
                }
                startingRows(machine: machine.id, project: home.id, worktree: nil, indent: 42)
            }
            if machine.registeredProjects == nil {
                // Older bridges report agents without project metadata: group them by project root.
                ForEach(machine.projects) { group in
                    Text(group.name).font(.subheadline.weight(.semibold)).padding(.leading, 42).frame(minHeight: 40)
                    ForEach(group.agents) { agent in agentRow(machine, agent, indent: 58) }
                }
            }
        }
    }

    /// One project: every checkout of it, each main checkout by its branch, then each
    /// checkout's worktrees, every row with its computer's badge (D-H12, D-H19).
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
            if let target { plusButton("New in \(group.name)") { launchTarget = target }.disabled(!available || !model.canManage) }
        }.padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(groupKey) }
        .contextMenu {
            if let target {
                Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !model.canManage)
                Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !model.canManage)
            }
        }
        .accessibilityElement(children: .combine).accessibilityAddTraits(.isButton)
        if !collapsed.contains(groupKey) {
            ForEach(group.checkouts) { checkout in checkoutTree(checkout, upstream: group.upstreamNote(for: checkout)) }
            ForEach(group.checkouts) { checkout in checkoutWorktrees(checkout) }
        }
    }

    private func checkoutTarget(_ checkout: PhoneProjectCheckout) -> WorkspaceTarget {
        WorkspaceTarget(host: model.bridgeIdentity, machine: checkout.machine.id, machineName: checkout.machine.name,
                        project: checkout.project.id, projectName: checkout.project.name)
    }

    /// The computer's name on every checkout row: a phone has no Local (D-H12).
    private func locationBadge(_ location: PhoneCheckoutLocation) -> some View {
        Text(location.badge).font(.caption2.weight(.medium)).lineLimit(1)
            .foregroundStyle(WorkspaceSidebarPalette.secondaryText)
            .padding(.horizontal, 6).padding(.vertical, 2)
            .background(Color.white.opacity(0.08), in: Capsule())
            .accessibilityLabel("on \(location.badge)")
    }

    /// A checkout's main row (its branch, or its name from a daemon below 23) and its root agents.
    /// An unreachable computer's checkouts stay, greyed, with its last-known state (D-H23).
    @ViewBuilder private func checkoutTree(_ checkout: PhoneProjectCheckout, upstream: (note: String, status: PhoneUpstreamStatus)?) -> some View {
        let machine = checkout.machine, project = checkout.project
        let checkoutKey = key(machine.id, project.id)
        let available = checkout.isReachable
        let online = checkout.location.isReachable
        let target = checkoutTarget(checkout)
        HStack(spacing: 8) {
            disclosure(checkoutKey, label: "\(checkout.title) on \(checkout.location.badge)")
            Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(checkout.title).font(.subheadline).lineLimit(1).truncationMode(.middle)
            locationBadge(checkout.location)
            if let upstream {
                // C16: ahead/behind against the upstream, as of the computer's last fetch, in the
                // quiet tone on every client (Rev 2.3.1).
                Text(upstream.note).font(.caption2.monospacedDigit()).lineLimit(1)
                    .foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                    .accessibilityLabel(upstream.status.summary())
            }
            if !available { Text(online ? "Unavailable" : "Offline").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer()
            plusButton("New in \(checkout.title) on \(machine.name)") { launchTarget = target }.disabled(!available || !model.canManage)
        }.padding(.leading, 16).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(checkoutKey) }
        .opacity(online ? 1 : 0.55)
        .contextMenu {
            Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !model.canManage)
            Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !model.canManage)
            Divider()
            // Removes it on the machine for every device; older daemons cannot.
            Button("Remove from \(machine.name)…", systemImage: "trash", role: .destructive) { removing = target }
                .disabled(!online || !model.canManage || (machine.protocolVersion ?? 0) < 13)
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
                startingRows(machine: machine.id, project: project.id, worktree: nil, indent: 58)
                let orphans = rows.filter { key, _ in key != nil && !checkout.worktrees.contains { $0.id == key } }
                    .sorted { ($0.key ?? "") < ($1.key ?? "") }.flatMap(\.value)
                if !orphans.isEmpty {
                    Label("Worktree unavailable", systemImage: "questionmark.folder").font(.footnote).foregroundStyle(Theme.muted).padding(.leading, 58).frame(minHeight: 32)
                    ForEach(orphans) { row in sidebarRow(machine, project, row, indent: 74) }
                }
            }.opacity(online ? 1 : 0.55)
        }
    }

    /// A checkout's worktrees, nested under their parents, each with the checkout's badge.
    @ViewBuilder private func checkoutWorktrees(_ checkout: PhoneProjectCheckout) -> some View {
        let machine = checkout.machine, project = checkout.project
        let rows = WorkspaceSidebarRow.rows(saved: project.workspaces, agents: machine.agents.filter { $0.projectRoot == project.id })
        ForEach(WorkspaceWorktreeRow.hierarchy(checkout.worktrees)) { row in
            if !row.ancestors.contains(where: { collapsed.contains(key(machine.id, project.id, $0)) }) {
                worktreeTree(machine, project, row.worktree, rows: rows[row.worktree.id] ?? [], available: checkout.isReachable,
                             location: checkout.location, indent: 16 + CGFloat(row.ancestors.count) * 16)
            }
        }
    }

    @ViewBuilder private func worktreeTree(_ machine: AgentMachine, _ project: WorkspaceProject, _ worktree: WorkspaceWorktree, rows: [WorkspaceSidebarRow], available: Bool, location: PhoneCheckoutLocation, indent: CGFloat) -> some View {
        let worktreeKey = key(machine.id, project.id, worktree.id)
        let agents = machine.agents.filter { $0.projectRoot == project.id && $0.worktreeId == worktree.id }
        let active = worktree.status.isEmpty || worktree.status.lowercased() == "active"
        let target = WorkspaceTarget(host: model.bridgeIdentity, machine: machine.id, machineName: machine.name, project: project.id, projectName: project.name, worktree: worktree.id, branch: worktree.branch)
        HStack(spacing: 8) {
            disclosure(worktreeKey, label: worktree.branch)
            Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon)
            Text(worktree.branch.isEmpty ? worktree.name : worktree.branch).font(.subheadline).lineLimit(1).truncationMode(.middle)
            locationBadge(location)
            if !active { Text(worktree.status.capitalized).font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText) }
            Spacer(minLength: 4)
            if !agents.isEmpty {
                Text("\(agents.count)").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(Color(hex: 0xB4B4BC))
                    .frame(minWidth: 18, minHeight: 18).padding(.horizontal, 3).background(Color.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
                    .accessibilityLabel("\(agents.count) agents")
            }
            plusButton("New in \(worktree.branch) on \(machine.name)") { launchTarget = target }.disabled(!available || !active || !model.canManage)
        }.padding(.leading, indent).frame(minHeight: 40).contentShape(Rectangle()).onTapGesture { toggle(worktreeKey) }
        .opacity(location.isReachable ? 1 : 0.55)
        .contextMenu {
            Button("New…", systemImage: "plus") { launchTarget = target }.disabled(!available || !active || !model.canManage)
            Button("New worktree…", systemImage: "arrow.triangle.branch") { creatingWorktree = target }.disabled(!available || !active || !model.canManage)
            if model.localWorktreeRemovalSupported {
                Button("Remove locally only…", systemImage: "trash", role: .destructive) { removingWorktree = target }
                    .disabled(!available || !model.canManage
                        || (!model.scopedWorkspaceInventorySupported && machine.metadataStatus != "complete"))
            }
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

    @ViewBuilder private func sidebarRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        if row.isBrowserOnly {
            browserRow(machine, project, row, indent: indent)
        } else {
            agentRow(machine, row, indent: indent)
        }
    }

    /// A saved workspace showing only browser tabs: opens the browser, not an agent (PHBR-12).
    private func browserRow(_ machine: AgentMachine, _ project: WorkspaceProject, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        let available = model.connected && machine.online && machine.metadataStatus != "error"
            && model.browserSupported && model.permission != .off
        let route = PhoneBrowserRoute(machine: machine.id, project: project.id, workspaceId: row.id, browserTabs: row.browserTabs)
        return Button { if available { openBrowser(route) } } label: {
            HStack(spacing: 9) {
                Image(systemName: "globe").font(.caption).foregroundStyle(WorkspaceSidebarPalette.icon).frame(width: 14)
                Text("Browser").font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
                WorkspaceCounts(panes: row.panes, tabs: row.tabs)
                if !available {
                    Text(model.browserSupported ? "Unavailable" : "Update needed").font(.caption2).foregroundStyle(WorkspaceSidebarPalette.secondaryText)
                }
                Spacer()
            }.padding(.leading, indent).padding(.trailing, 12).frame(minHeight: 40).contentShape(Rectangle())
        }
        .buttonStyle(WorkspaceSidebarButtonStyle(selected: false)).disabled(!available)
        .accessibilityLabel((["Browser", machine.name] + WorkspaceCounts.descriptions(panes: row.panes, tabs: row.tabs)).joined(separator: ", "))
    }

    private func agentRow(_ machine: AgentMachine, _ row: WorkspaceSidebarRow, indent: CGFloat) -> some View {
        let agent = row.primary
        let available = model.connected && machine.online && machine.metadataStatus != "error"
        let entry = AgentShortcut(scope: AgentScope(host: model.bridgeIdentity, machine: machine.id, agent: agent.id), machine: machine, agent: agent)
        let selected = available && model.selected == entry.scope
        let target = WorkspaceTarget.forAgent(agent, machine: machine, host: model.bridgeIdentity)
        return HStack(spacing: 0) {
            Button { if available { openAgent(machine, agent) } } label: {
                HStack(spacing: 9) {
                    WorkspaceAgentStatus(agent: row.statusAgent(available: available), available: available)
                    Text(agent.displayName).font(.subheadline).foregroundStyle(WorkspaceSidebarPalette.text).lineLimit(1)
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
                Button("Rename…", systemImage: "pencil") { renaming = entry }.disabled(!model.canManage || agent.projectRoot == nil)
                Button("Stop agent…", systemImage: "stop.circle", role: .destructive) { stopping = entry }.disabled(!model.canManage || agent.projectRoot == nil)
            }
            if let target {
                plusButton("New in \(target.branch ?? target.projectName)") { launchTarget = target }
                    .disabled(!available || !model.canManage)
            }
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
            }.buttonStyle(.plain).disabled(!model.connected || model.permission == .off).accessibilityLabel("Refresh")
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
            open(machine, agent)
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
                    }.buttonStyle(.plain).disabled(!model.canManage).accessibilityLabel("New in this worktree")
                }
            }
        }
        .frame(height: 34).background(Theme.chrome)
        .overlay(alignment: .bottom) { Rectangle().fill(Theme.line).frame(height: 1) }
    }
}

struct AgentControlView: View {
    @ObservedObject var model: AgentControlModel
    let screen: Int
    var body: some View {
        VStack(spacing: 0) {
            if let notice {
                NoticeBanner(text: notice).padding(.horizontal, 8).padding(.vertical, 6).background(Theme.ground)
            }
            AgentTerminalView(model: model).frame(maxWidth: .infinity, maxHeight: .infinity)
                .overlay(alignment: .topTrailing) {
                    if model.hasSize {
                        Text("\(model.cols)×\(model.rows)").font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(Color.white.opacity(0.6))
                            .padding(.horizontal, 7).padding(.vertical, 2)
                            .background(Color.white.opacity(0.08), in: Capsule())
                            .padding(8).allowsHitTesting(false)
                            .accessibilityLabel("Agent terminal \(model.cols) columns by \(model.rows) rows")
                    }
                }
        }
        .background(Theme.ground)
        .safeAreaInset(edge: .bottom, spacing: 0) { AgentControlBar(model: model) }
    }
    // Only one banner at a time: errors win over display-accuracy warnings.
    private var notice: String? {
        if let error = model.error { return error }
        if model.screenMayBeInexact { return "Legacy daemon: replay may be incomplete and the screen size may be inexact." }
        if !model.hasSize && model.streamId != nil { return "Waiting for agent size. Display may be inexact until it arrives." }
        return nil
    }
}

/// Everything below the terminal: quick keys, delivery status and the prompt.
/// Kept to two compact rows so the terminal keeps most of the screen, even with the keyboard up.
private struct AgentControlBar: View {
    @ObservedObject var model: AgentControlModel
    @State private var showRecoveries = false
    @State private var confirmResend = false
    @State private var showPhotos = false
    @State private var showFiles = false
    @State private var photoItems: [PhotosPickerItem] = []
    /// Reading picked photos or files, before the upload starts.
    @State private var preparing = false
    private enum Field: Hashable { case prompt, raw }
    @FocusState private var field: Field?
    private var focused: Bool { field != nil }
    var body: some View {
        let token = model.screenToken
        VStack(alignment: .leading, spacing: 6) {
            // Saved recoveries stay reachable even when control is lost: copy, restore or dismiss.
            if !model.recoveries.isEmpty {
                Button { showRecoveries = true } label: {
                    Label("\(model.recoveries.count) saved prompt\(model.recoveries.count == 1 ? "" : "s")", systemImage: "tray.full")
                        .font(.caption.weight(.semibold)).foregroundStyle(Theme.accentText).frame(minHeight: 32)
                }.buttonStyle(.borderless).padding(.horizontal, 8)
            }
            if model.permission == .control {
                AgentQuickKeys(model: model)
                if let status { Text(status.text).font(.caption).foregroundStyle(status.warning ? Theme.warning : Theme.muted).lineLimit(2).textSelection(.enabled).padding(.horizontal, 8) }
                composerRow(token)
                if model.rawTyping && model.controlEnabled { rawRow(token) }
            } else {
                Label(model.sendExplanation ?? "Terminal access is view only. Enable control on the computer you paired with.", systemImage: "eye")
                    .font(.footnote).foregroundStyle(Theme.muted).frame(maxWidth: .infinity, minHeight: 40, alignment: .leading)
                    .padding(.horizontal, 12).background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
            }
        }
        .padding(.horizontal, 8).padding(.top, 6).padding(.bottom, 8)
        .background(Theme.chrome)
        .overlay(alignment: .top) { Rectangle().fill(Theme.line).frame(height: 1) }
        .sheet(isPresented: $showRecoveries) { AgentPromptRecoveries(model: model, screen: token) }
        .photosPicker(isPresented: $showPhotos, selection: $photoItems, maxSelectionCount: 10, matching: .images)
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            photoItems = []
            attach(screen: token) {
                var files: [AgentAttachment] = []
                let date = Date()
                for (index, item) in items.enumerated() {
                    guard let data = try await item.loadTransferable(type: Data.self) else { throw ComposerError("This photo could not be opened.") }
                    let name = AgentAttachmentImport.photoName(at: date, index: items.count > 1 ? index + 1 : nil)
                    files.append(try await Task.detached(priority: .userInitiated) { try AgentAttachmentImport.photo(data, name: name) }.value)
                }
                return files
            }
        }
        .fileImporter(isPresented: $showFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            attach(screen: token) {
                let urls = try result.get()
                return try await Task.detached(priority: .userInitiated) { try urls.map(AgentAttachmentImport.file) }.value
            }
        }
    }
    /// Reads the picked items, then hands them to the model to upload. A cancelled picker is not an error.
    private func attach(screen token: Int, _ read: @escaping @MainActor () async throws -> [AgentAttachment]) {
        Task {
            preparing = true
            defer { preparing = false }
            do {
                let files = try await read()
                guard !files.isEmpty else { return }
                model.attach(files, screen: token)
            } catch {
                let failure = error as NSError
                if failure.domain != NSCocoaErrorDomain || failure.code != NSUserCancelledError { model.error = error.localizedDescription }
            }
        }
    }
    private var attaching: Bool {
        if preparing { return true }
        if case .uploading = model.attachState { return true }
        return false
    }
    private var status: (text: String, warning: Bool)? {
        switch model.attachState {
        case .uploading(let text): return (text, false)
        case .failed(let text): return ("Attachment failed · " + text, true)
        case .idle: break
        }
        if let outcome = model.composer.outcome {
            let text = (model.composer.deliveryUncertain ? "Delivery uncertain" : outcome.label) + (model.composer.reason.map { " · " + $0 } ?? "")
            return (text, outcome == .failed || outcome == .blocked || model.composer.deliveryUncertain)
        }
        if model.composer.pending != nil { return ("Sending…", false) }
        // Routine agent readiness (busy, dialog) is explained once there is a draft to send;
        // storage, connection and permission problems are always shown.
        if let explanation = model.sendExplanation, !model.draft.isEmpty || explanation != model.agent?.promptBlockReason {
            return (explanation, false)
        }
        return nil
    }
    private func composerRow(_ token: Int) -> some View {
        HStack(alignment: .bottom, spacing: 6) {
            if focused {
                Button { field = nil } label: {
                    Image(systemName: "keyboard.chevron.compact.down").font(.body)
                        .foregroundStyle(Theme.muted).frame(width: 36, height: 40).contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityLabel("Hide keyboard")
            }
            Menu {
                Button("Photos", systemImage: "photo") { field = nil; model.dismissAttachError(); showPhotos = true }
                Button("Files", systemImage: "doc") { field = nil; model.dismissAttachError(); showFiles = true }
            } label: {
                Group { if attaching { ProgressView() } else { Image(systemName: "plus").font(.body.weight(.medium)) } }
                    .foregroundStyle(Theme.muted).frame(width: 36, height: 40).contentShape(Rectangle())
            }.disabled(attaching || !model.controlEnabled).accessibilityLabel("Attach photos or files")
            TextField(
                "Message \(model.agent?.displayName ?? "agent")", text: Binding(get: { model.draft }, set: { model.editDraft($0, screen: token) }),
                axis: .vertical
            )
            .lineLimit(1...4).autocorrectionDisabled(false).focused($field, equals: .prompt)
            .padding(.horizontal, 14).padding(.vertical, 9)
            .background(Theme.surface, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(Color.white.opacity(0.07)))
            .accessibilityLabel("Agent prompt. Return inserts a new line.")
            Button {
                // A failed send may still have reached the agent; never repeat it on one tap.
                if model.resendNeedsConfirmation { confirmResend = true } else { model.sendPrompt(screen: token) }
            } label: {
                Image(systemName: "arrow.up").font(.body.weight(.semibold))
                    .foregroundStyle(model.canSend ? Theme.ground : Color(hex: 0x85858D))
                    .frame(width: 38, height: 38)
                    .background(model.canSend ? Theme.accent : Color(hex: 0x303034), in: Circle())
                    .frame(width: 44, height: 44).contentShape(Rectangle())
            }.disabled(!model.canSend).accessibilityLabel("Send prompt")
        }
        .confirmationDialog("Send this prompt again?", isPresented: $confirmResend, titleVisibility: .visible) {
            Button("Send again") { model.sendPrompt(screen: token) }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The last send of this text may have reached the agent anyway. Check its terminal first so the same turn isn't submitted twice.")
        }
    }
    private func rawRow(_ token: Int) -> some View {
        HStack(spacing: 6) {
            TextField(
                "Raw text · typed without Enter",
                text: Binding(get: { model.rawText }, set: { model.editRawText($0, screen: token) }),
                axis: .vertical
            ).lineLimit(1...3).font(.system(.callout, design: .monospaced)).focused($field, equals: .raw)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .accessibilityHint("Raw text goes directly to the terminal without submitting. Use the Enter key to submit.")
            Button("Type") { model.sendRaw(screen: token) }.font(.subheadline.weight(.semibold)).foregroundStyle(Theme.ink)
                .padding(.horizontal, 14).frame(minHeight: 40).background(Theme.raised, in: RoundedRectangle(cornerRadius: 10))
                .disabled(model.rawText.isEmpty || model.rawText.utf8.count > 65536)
        }
    }
}

/// Answering keys come first: prompts in the terminal are answered with Enter, arrows, y and n.
private struct AgentQuickKeys: View {
    @ObservedObject var model: AgentControlModel
    private static let order: [AgentQuickKey] = [.enter, .up, .down, .yes, .no, .escape, .interrupt, .tab, .left, .right]
    var body: some View {
        let token = model.screenToken
        HStack(spacing: 5) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(Self.order) { key in
                        Button {
                            model.sendKey(key, screen: token)
                        } label: {
                            Self.keyFace(Text(Self.face(key)))
                        }.buttonStyle(.plain).accessibilityLabel(key.rawValue)
                    }
                }
            }
            // Editing keys stay pinned outside the scroller so a swipe never starts a delete.
            Button { model.sendEditKey(.clearLine, screen: token) } label: { Self.keyFace(Text("clear")) }
                .buttonStyle(.plain).accessibilityLabel(AgentEditKey.clearLine.rawValue)
                .accessibilityHint("Deletes the agent's current input line.")
            RepeatingKey(enabled: model.controlEnabled) { model.sendEditKey(.backspace, screen: token) } label: {
                Self.keyFace(Image(systemName: "delete.left"))
            }
            .accessibilityLabel(AgentEditKey.backspace.rawValue)
            .accessibilityHint("Deletes one character in the agent's input. Hold to keep deleting.")
        }.disabled(!model.controlEnabled).opacity(model.controlEnabled ? 1 : 0.4)
    }
    private static func keyFace(_ face: some View) -> some View {
        face.font(.system(.footnote, design: .monospaced).weight(.medium))
            .foregroundStyle(Theme.ink)
            .frame(minWidth: 38, minHeight: 34).padding(.horizontal, 2)
            .background(Color(hex: 0x26262A), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            // Compact key face, full 44-point hit area.
            .frame(minHeight: 44).contentShape(Rectangle())
    }
    private static func face(_ key: AgentQuickKey) -> String {
        switch key {
        case .enter: return "⏎"
        case .escape: return "esc"
        case .interrupt: return "^C"
        case .tab: return "tab"
        default: return key.label
        }
    }
}

/// Fires on touch-down, then repeats while held, like the keyboard's delete key.
private struct RepeatingKey<Label: View>: View {
    let enabled: Bool
    let action: () -> Void
    @ViewBuilder let label: () -> Label
    @State private var repeater: Task<Void, Never>?
    var body: some View {
        label()
            .onLongPressGesture(minimumDuration: 3600, maximumDistance: 30, perform: {}, onPressingChanged: { pressing in
                repeater?.cancel(); repeater = nil
                guard pressing, enabled else { return }
                action()
                repeater = Task { @MainActor in
                    try? await Task.sleep(nanoseconds: 450_000_000)
                    // Bounded so a stuck touch cannot erase an unbounded amount.
                    for count in 0..<400 {
                        guard !Task.isCancelled else { return }
                        action()
                        try? await Task.sleep(nanoseconds: count < 12 ? 90_000_000 : 40_000_000)
                    }
                }
            })
            .onDisappear { repeater?.cancel(); repeater = nil }
            .accessibilityElement(children: .ignore)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { if enabled { action() } }
    }
}

private struct AgentPromptRecoveries: View {
    @ObservedObject var model: AgentControlModel
    let screen: Int
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            List {
                ForEach(model.recoveries) { item in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(item.status).font(.caption.weight(.semibold)).foregroundStyle(item.status.contains("uncertain") ? Theme.warning : Theme.muted)
                        Text(item.text).font(.callout).lineLimit(4).textSelection(.enabled)
                        if let reason = item.reason { Text(reason).font(.caption).foregroundStyle(Theme.muted) }
                        HStack(spacing: 20) {
                            Button("Recover") { model.restoreRecovery(item.id, screen: screen); dismiss() }
                                .foregroundStyle(Theme.accentText)
                                .accessibilityHint("Append saved text below your current draft. Does not send.")
                            Button("Copy") {
                                guard model.screenToken == screen else { return }
                                UIPasteboard.general.string = item.text
                            }.foregroundStyle(Theme.ink)
                            Spacer()
                            Button("Dismiss", role: .destructive) { model.dismissRecovery(item.id, screen: screen) }
                                .foregroundStyle(Theme.danger)
                                .disabled(model.composer.pending?.id == item.id)
                        }.font(.callout.weight(.semibold)).buttonStyle(.borderless).frame(minHeight: 44)
                    }.padding(.vertical, 4).listRowBackground(Theme.surface)
                }
                Section { } footer: { Text("Recover adds the text below your current draft. Nothing is sent.") }
            }
            .scrollContentBackground(.hidden).background(Theme.ground)
            .overlay { if model.recoveries.isEmpty { ContentUnavailableView("No saved prompts", systemImage: "tray") } }
            .navigationTitle("Saved prompts").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Done") { dismiss() } } }
        }.presentationDetents([.medium, .large])
    }
}
