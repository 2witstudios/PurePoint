#if os(iOS)
import Foundation
import Observation

#if DEBUG
/// Launch arguments that let scripts reach a screen in a simulator without touching the UI
/// (`docs/product/ipad-app.md`, Debug launch arguments). Each drives the same code the
/// UI does. Debug builds only.
///
/// - `-PUDebugSelectAgent <agent id>` selects the workspace holding that agent, as if the
///   user clicked its sidebar row.
/// - `-PUDebugOpen <route>` opens a screen through the navigation the UI uses (`DebugOpenRoute`).
struct DebugLaunchArguments {
    var selectAgent: String?
    var open: DebugOpenRoute?

    static let current = DebugLaunchArguments(defaults: .standard)

    init(defaults: UserDefaults) {
        if let value = defaults.string(forKey: "PUDebugSelectAgent"), !value.isEmpty {
            selectAgent = value
        }
        if let value = defaults.string(forKey: "PUDebugOpen"), !value.isEmpty {
            open = DebugOpenRoute(value)
            if open == nil { print("[Debug] -PUDebugOpen: unknown route \(value)") }
        }
    }

    /// Opens the `-PUDebugOpen` route once the machine's projects it names have loaded, the way
    /// the UI would: by setting the sidebar selection, or the flag the button sets. Gives up
    /// after a minute.
    @MainActor
    func runOpen(appState: AppState, select: (SidebarSelection) -> Void) async {
        guard let open else { return }
        for _ in 0..<120 {
            if let action = open.resolve(appState: appState) {
                switch action {
                case .select(let selection): select(selection)
                case .run(let body): body()
                }
                return
            }
            do { try await Task.sleep(for: .milliseconds(500)) } catch { return }
        }
        print("[Debug] -PUDebugOpen: \(open) never resolved")
    }

    /// The workspace holding the `-PUDebugSelectAgent` agent, once a machine's layout lists it.
    /// Gives up after a minute.
    @MainActor
    func selectAgentWorkspace(registry: WorkspaceRegistry) async -> SidebarSelection? {
        guard let selectAgent else { return nil }
        for _ in 0..<120 {
            if let id = registry.workspaceId(forAgent: selectAgent) { return .workspace(id) }
            do { try await Task.sleep(for: .milliseconds(500)) } catch { return nil }
        }
        print("[Debug] -PUDebugSelectAgent: no workspace holds \(selectAgent)")
        return nil
    }
}

/// A screen `-PUDebugOpen` can open:
///
/// | Route | Opens |
/// |---|---|
/// | `settings[/<section>]` | Settings, at a `SettingsSection` by its raw value (`agents`, `hotkeys`, …) |
/// | `project/<name>` | the project's detail (first project with that name) |
///
/// No route selects a workspace: that attaches its terminals, which claims their size for
/// whoever else is watching. `-PUDebugSelectAgent` names the agent explicitly instead.
/// | `worktree/<project>/<branch>` | the worktree's detail |
/// | `add-machine` | the Add machine sheet, which joins a mesh |
/// | `open-project` | the Open Project remote folder picker |
enum DebugOpenRoute: Equatable, CustomStringConvertible {
    case settings(SettingsSection?)
    case project(String)
    case worktree(project: String, branch: String)
    case addMachine
    case openProject

    enum Action {
        case select(SidebarSelection)
        case run(() -> Void)
    }

    init?(_ value: String) {
        let parts = value.split(separator: "/", maxSplits: 2).map(String.init)
        switch (parts.first, parts.count) {
        case ("settings", 1): self = .settings(nil)
        case ("settings", 2):
            guard let section = SettingsSection(rawValue: parts[1]) else { return nil }
            self = .settings(section)
        case ("project", 2): self = .project(parts[1])
        case ("worktree", 3): self = .worktree(project: parts[1], branch: parts[2])
        case ("add-machine", 1): self = .addMachine
        case ("open-project", 1): self = .openProject
        default: return nil
        }
    }

    var description: String { "\(self)" }

    /// The settings section to show first, when this route opens Settings at one.
    var settingsSection: SettingsSection? {
        if case .settings(let section) = self { return section }
        return nil
    }

    /// What opening the route does now, or nil while what it names has not loaded.
    @MainActor
    func resolve(appState: AppState) -> Action? {
        func project(_ name: String) -> ProjectState? {
            appState.remoteProjects.first { $0.projectName == name }
        }
        switch self {
        case .settings:
            return .run { appState.showSettings = true }
        case .project(let name):
            return project(name).map { .select(.project($0.projectId)) }
        case .worktree(let name, let branch):
            guard let worktree = project(name)?.worktrees.first(where: { $0.branch == branch || $0.name == branch })
            else { return nil }
            return .select(.worktree(worktree.id))
        case .addMachine:
            return .run { DebugAddMachinePresenter.shared.show = true }
        case .openProject:
            guard let open = AppLifecycleHooks.openProject, !appState.machines.isEmpty else { return nil }
            return .run { open() }
        }
    }
}

/// Asks the sidebar footer to show its Add machine sheet, as its button does.
@Observable
@MainActor
final class DebugAddMachinePresenter {
    static let shared = DebugAddMachinePresenter()
    var show = false
}
#endif
#endif
