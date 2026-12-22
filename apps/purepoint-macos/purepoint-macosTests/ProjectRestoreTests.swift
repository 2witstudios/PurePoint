import Foundation
import Testing
@testable import PurePoint

private struct ProjectRestoreService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

/// What a launch reopens: the projects this app or the daemon lists, and the last selection.
@MainActor @Suite(.serialized) struct ProjectRestoreTests {
    private func withState(_ body: (AppState, WorkspaceRegistry, String) throws -> Void) rethrows {
        let root = NSTemporaryDirectory() + "project-restore-" + UUID().uuidString
        let defaults = UserDefaults.standard
        let keys = ["PurePointOpenProjects"]
        let saved = keys.map { defaults.object(forKey: $0) }
        let registry = WorkspaceRegistry()
        let state = AppState(service: ProjectRestoreService(), startProject: { _ in }, followsLocalDaemon: false)
        state.registry = registry
        defer {
            for (key, value) in zip(keys, saved) { defaults.set(value, forKey: key) }
            for path in [root, root + "-project", root + "-next"] { registry.forgetProject(path) }
            for path in [root, root + "-project", root + "-next"] {
                try? FileManager.default.removeItem(atPath: path)
            }
        }
        try body(state, registry, root)
    }

    @Test func argumentLaunchOpensOnlyThatProject() throws {
        try withState { state, _, root in
            UserDefaults.standard.set([root + "-next"], forKey: "PurePointOpenProjects")
            state.restoreProjects(projectRoot: root + "-project")
            #expect(state.projects.map(\.projectRoot) == [root + "-project"])
            #expect(state.projectState(forRoot: root + "-next") == nil)
        }
    }

    @Test func givenASavedWorktreeShouldWaitForItsExactAvailableProject() throws {
        let suite = "worktree-restore-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let service = ProjectRestoreService()
        let selected = AppState(service: service)
        let scope = SidebarSelection.worktree("wt-shared", projectId: "/expected")
        selected.updateActiveProject(for: scope)
        selected.persistSidebarSelection(defaults: defaults)

        let restored = AppState(service: service)
        let other = ProjectState(projectRoot: "/other", service: service, registry: nil)
        let target = ProjectState(projectRoot: "/expected", service: service, registry: nil)
        let worktree = WorktreeModel(
            id: "wt-shared", name: "slice", path: "/tmp/slice", branch: "pu/slice", status: "active", agents: [])
        other.worktrees = [worktree]
        restored.projects = [other]
        restored.restoreSidebarSelection(defaults: defaults)
        #expect(restored.worktreeSelectionToRestore == nil)

        target.worktrees = [worktree]
        target.isUnavailable = true
        restored.projects.append(target)
        #expect(restored.worktreeSelectionToRestore == nil)
        target.isUnavailable = false
        #expect(restored.worktreeSelectionToRestore == scope)

        restored.updateActiveProject(for: scope)
        #expect(restored.activeProjectRoot == target.projectId)
        #expect(restored.worktreeSelectionToRestore == nil)
    }

    @Test func givenNavigationWhileWaitingShouldNotRestoreTheWorktreeLater() throws {
        let suite = "worktree-restore-navigation-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let service = ProjectRestoreService()
        let selected = AppState(service: service)
        selected.updateActiveProject(for: .worktree("wt-slice", projectId: "/expected"))
        selected.persistSidebarSelection(defaults: defaults)

        let restored = AppState(service: service)
        restored.restoreSidebarSelection(defaults: defaults)
        restored.updateActiveProject(for: .project("/other"))
        let target = ProjectState(projectRoot: "/expected", service: service, registry: nil)
        target.worktrees = [
            WorktreeModel(
                id: "wt-slice", name: "slice", path: "/tmp/slice", branch: "pu/slice", status: "active", agents: [])
        ]
        restored.projects = [target]

        #expect(restored.worktreeSelectionToRestore == nil)
        #expect(restored.activeProjectRoot == "/other")
    }

    // MARK: - The local daemon's projects decide the sidebar

    @Test func registeredProjectsOpenAndOnesRemovedElsewhereClose() throws {
        try withState { state, _, root in
            for path in [root + "-project", root + "-next"] {
                try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
            }
            // The daemon reports canonical roots (`/private/var/...` for a temporary folder).
            let project = AppState.canonicalPath(root + "-project"), next = AppState.canonicalPath(root + "-next")
            state.applyLocalProjects([next, project])
            #expect(Set(state.projects.map(\.projectRoot)) == [project, next])
            // Removed on another device, or with `pu projects remove`.
            state.applyLocalProjects([project])
            #expect(state.projects.map(\.projectRoot) == [project])
        }
    }

    @Test func projectOpenedBeforeTheDaemonListsItStaysOpen() throws {
        try withState { state, _, root in
            try FileManager.default.createDirectory(atPath: root + "-project", withIntermediateDirectories: true)
            // Its `init` has not reached the daemon yet: absent from a list it was never in.
            state.openProject(root + "-project")
            state.applyLocalProjects([])
            #expect(state.projects.map(\.projectRoot) == [root + "-project"])
            // Opened by another path, it is the same project once the daemon lists it.
            state.applyLocalProjects([AppState.canonicalPath(root + "-project")])
            #expect(state.projects.map(\.projectRoot) == [root + "-project"])
        }
    }

    @Test func legacySidebarListIsImportedOnceThenDeleted() throws {
        try withState { state, _, root in
            try FileManager.default.createDirectory(atPath: root + "-project", withIntermediateDirectories: true)
            UserDefaults.standard.set([root + "-project"], forKey: "PurePointOpenProjects")
            state.restoreProjects()
            #expect(state.projects.map(\.projectRoot) == [root + "-project"])
            #expect(UserDefaults.standard.stringArray(forKey: "PurePointOpenProjects") == nil)
        }
    }

    @Test func projectsJoiningAfterLaunchKeepTheirSuspendedAgentsPaused() throws {
        try withState { state, _, root in
            for path in [root + "-project", root + "-next"] {
                try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
            }
            UserDefaults.standard.removeObject(forKey: "PurePointOpenProjects")
            state.restoreProjects()
            // Last session's sidebar: this app suspended its agents on quit and resumes them.
            let project = AppState.canonicalPath(root + "-project"), next = AppState.canonicalPath(root + "-next")
            state.applyLocalProjects([project])
            #expect(state.projectState(forRoot: project)?.keepsSuspendedAgentsOnNextOpen == false)
            // Added later, by another device or the CLI.
            state.applyLocalProjects([next, project])
            #expect(state.projectState(forRoot: next)?.keepsSuspendedAgentsOnNextOpen == true)
        }
    }

    @Test func legacyEntryOnAnUnmountedVolumeStillResumesLastSession() throws {
        try withState { state, _, root in
            try FileManager.default.createDirectory(atPath: root + "-project", withIntermediateDirectories: true)
            UserDefaults.standard.set([root + "-unmounted"], forKey: "PurePointOpenProjects")
            state.restoreProjects()
            #expect(UserDefaults.standard.stringArray(forKey: "PurePointOpenProjects") == [root + "-unmounted"])
            let project = AppState.canonicalPath(root + "-project")
            state.applyLocalProjects([project])
            #expect(state.projectState(forRoot: project)?.keepsSuspendedAgentsOnNextOpen == false)
        }
    }
}
