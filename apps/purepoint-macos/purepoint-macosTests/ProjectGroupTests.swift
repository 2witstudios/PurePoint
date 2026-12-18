import Foundation
import Testing

@testable import PurePoint

// Projects keyed by project ID (MESH-PROJ.2), the project-first tree (MESH-TREE.1) and the
// Computers section with its location filter (MESH-TREE.2). Pure model: runs in both targets.

private struct GroupTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private let repo = ProjectIdentity(
    projectId: "p-purepointabcdefgh", remoteKey: "github.com/2witstudios/purepoint",
    remoteURL: "https://github.com/2witstudios/purepoint.git", defaultBranch: "main", currentBranch: "main",
    head: "0123456789abcdef0123456789abcdef01234567")

@MainActor
private func checkout(
    _ root: String, machine: UUID? = nil, identity: ProjectIdentity? = repo, worktrees: [(String, String)] = []
) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: GroupTestWorkspaceService(), registry: nil,
        endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    project.applyIdentity(identity)
    project.worktrees = worktrees.map { id, branch in
        WorktreeModel(id: id, name: id, path: "/elsewhere/\(id)", branch: branch, status: "active", agents: [])
    }
    return project
}

/// A computer seeded from its last snapshot, as at launch before it answers.
@MainActor
private func snapshotMachine(_ name: String) throws -> MachineState {
    let store = MachineCheckoutSnapshotStore(defaults: nil)
    let id = UUID()
    store.save(MachineCheckoutSnapshot(checkouts: [.init(root: "/srv/pp", identity: repo, worktrees: [])]), for: id)
    return MachineState(machine: Machine(id: id, name: name, sshHost: name), appState: nil, registry: nil, snapshots: store)
}

@MainActor
private func machine(_ name: String, state: MachineConnectionState = .connected(.running), projects: [ProjectState])
    -> MachineState
{
    let machine = MachineState(
        machine: Machine(name: name, sshHost: name), appState: nil, registry: nil,
        snapshots: MachineCheckoutSnapshotStore(defaults: nil))
    machine.replaceProjectsForTesting(projects)
    machine.setStateForTesting(state)
    return machine
}

@Suite(.serialized)
@MainActor
struct ProjectGroupTests {

    // MARK: - Identity

    @Test func givenAnInventoryWithIdentityShouldDecodeEveryField() throws {
        let json = """
            {"type":"inventory","observed_at":"2026-12-09T00:00:00Z","project_root":null,"complete":true,
             "projects":[{"project_root":"/src/pp","name":"pp","available":true,"error":null,
               "counts":{"projects":1,"worktrees":0,"agents":0,"running":0,"suspended":0,"broken":0,"unknown":0,
                         "running_ai_agents":0,"running_terminals":0},
               "project_id":"p-purepointabcdefgh","remote_key":"github.com/2witstudios/purepoint",
               "remote_url":"https://github.com/2witstudios/purepoint.git","default_branch":"main",
               "current_branch":"feature/acp","head":"abc"}],
             "agents":[],"worktrees":[]}
            """
        guard case .inventory(let report) = DaemonClient.parse(Data(json.utf8)) else {
            Issue.record("expected an inventory")
            return
        }
        let identity = try #require(report.identitiesByRoot["/src/pp"])
        #expect(identity.projectId == "p-purepointabcdefgh")
        #expect(identity.remoteKey == "github.com/2witstudios/purepoint")
        #expect(identity.currentBranch == "feature/acp")
        #expect(identity.repositoryName == "purepoint")
        #expect(identity.branchTitle == "feature/acp")
    }

    @Test func givenARepoNameShouldTitleTheProjectInItsOriginalCase() throws {
        // C1 Rev 2.1.2: `repo_name` keeps the remote path's case; `remote_key` is lowercased.
        guard case .projectsChanged(_, let identities?) = DaemonClient.parse(Data(
            #"{"type":"projects_changed","projects":["/src/pp"],"identities":[{"project_root":"/src/pp","project_id":"p-purepointabcdefgh","remote_key":"github.com/2witstudios/purepoint","repo_name":"PurePoint","current_branch":"main"}]}"#
                .utf8))
        else {
            Issue.record("projects_changed did not decode")
            return
        }
        let identity = try #require(identities["/src/pp"])
        #expect(identity.repoName == "PurePoint")
        #expect(identity.repositoryName == "PurePoint")
        let nodes = SidebarTree.build(
            projects: [checkout("/src/pp", identity: identity)], machines: [], workspacesByProject: [:])
        #expect(try #require(nodes.projectRows.first).presentation(isExpanded: true).title == "PurePoint")
        // An older daemon sends no repo_name: the remote key's tail, as before.
        #expect(ProjectIdentity(remoteKey: "github.com/2witstudios/purepoint").repositoryName == "purepoint")
        #expect(ProjectIdentity(remoteKey: "github.com/o/r", repoName: "").repositoryName == "r")
        // A computer's snapshot keeps it, so a seeded row is titled the same.
        let seeded = MachineCheckoutSnapshot.Checkout(root: "/srv/pp", identity: identity, worktrees: [])
        let decoded = try JSONDecoder().decode(
            MachineCheckoutSnapshot.Checkout.self, from: JSONEncoder().encode(seeded))
        #expect(decoded.identity?.repositoryName == "PurePoint")
    }

    @Test func givenAnOlderDaemonWithoutIdentityShouldDecodeNoneAndKeepTheLegacyKey() {
        let json = """
            {"type":"inventory","project_root":null,"complete":true,
             "projects":[{"project_root":"/src/pp","name":"pp","available":true,"error":null}]}
            """
        guard case .inventory(let report) = DaemonClient.parse(Data(json.utf8)) else {
            Issue.record("expected an inventory")
            return
        }
        #expect(report.identitiesByRoot["/src/pp"]?.isReported == false)
        let project = checkout("/src/pp", identity: report.identitiesByRoot["/src/pp"])
        #expect(project.identity == nil)
        #expect(project.groupKey == project.projectId)
    }

    @Test func givenADetachedHeadShouldTitleTheCheckoutByItsShortHead() {
        let identity = ProjectIdentity(projectId: "p-x", head: "0123456789abcdef")
        #expect(identity.branchTitle == "detached at 0123456")
    }

    // MARK: - Grouping (MESH-PROJ.2)

    @Test func givenOneRepositoryOnTwoComputersShouldMergeIntoOneProjectWithTwoCheckouts() {
        let studioId = UUID()
        let local = checkout("/Users/me/pp")
        let remote = checkout("/srv/pp", machine: studioId)
        let groups = ProjectGrouping.groups([
            ProjectCheckout(project: remote, location: CheckoutLocation(machineId: studioId, name: "studio")),
            ProjectCheckout(project: local, location: .local(name: "Mac")),
        ])

        #expect(groups.count == 1)
        #expect(groups[0].id == "p-purepointabcdefgh")
        #expect(groups[0].name == "purepoint")
        // Local first, whatever order the inventories arrived in (D-H19).
        #expect(groups[0].checkouts.map(\.project.projectId) == [local.projectId, remote.projectId])
        #expect(groups[0].primary === local)
        #expect(groups[0].legacyKeys == [local.projectId, remote.projectId])
    }

    @Test func givenDaemonsWithoutIdentityShouldKeepEachCheckoutItsOwnProject() {
        let a = checkout("/src/pp", identity: nil)
        let b = checkout("/srv/pp", machine: UUID(), identity: nil)
        let groups = ProjectGrouping.groups([
            ProjectCheckout(project: a, location: .local(name: "Mac")),
            ProjectCheckout(project: b, location: CheckoutLocation(machineId: UUID(), name: "studio")),
        ])
        // Never merged by folder name (D-H16).
        #expect(groups.map(\.id) == [a.projectId, b.projectId])
        #expect(groups.map(\.name) == ["pp", "pp"])
    }

    @Test func givenAChangedOriginShouldMoveTheCheckoutToItsNewProjectKeepingItsRowKey() {
        let project = checkout("/src/pp")
        let keyBefore = SidebarNode.checkoutRowKey(project)
        project.applyIdentity(ProjectIdentity(projectId: "p-forkforkforkfork", remoteKey: "github.com/me/purepoint"))
        let groups = ProjectGrouping.groups([ProjectCheckout(project: project, location: .local(name: "Mac"))])

        #expect(groups.map(\.id) == ["p-forkforkforkfork"])
        // Checkout-level state is keyed by the checkout, so it follows it (D-H17).
        #expect(SidebarNode.checkoutRowKey(project) == keyBefore)
    }

    @Test func givenAComputerGoingOfflineShouldKeepItsCheckoutsInTheProjectGreyed() throws {
        let remote = checkout("/srv/pp", machine: UUID(), worktrees: [("wt-1", "feature/ios")])
        let studio = machine("studio", state: .offline("Connection refused"), projects: [remote])
        let nodes = SidebarTree.build(
            projects: [checkout("/Users/me/pp")], machines: [studio], workspacesByProject: [:], localName: "Mac")

        let project = try #require(nodes.projectRows.first)
        #expect(project.children.map(\.id) == ["wt-1"])
        let offline = project.children[0].presentation(isExpanded: true)
        #expect(offline.isDimmed)
        #expect(offline.badge?.name == "studio")
        #expect(offline.accessibilityLabel.contains("studio is offline: Connection refused"))
        #expect(!project.children[0].canAdd)
        #expect(!project.presentation(isExpanded: true).isDimmed)
        #expect(project.canAdd)
        // The project row speaks for the reachable checkout.
        #expect(nodes.projectRows.first.flatMap { node -> ProjectState? in
            if case .projectGroup(let group) = node.kind { group.primary } else { nil }
        }?.projectRoot == "/Users/me/pp")
    }

    @Test func givenEveryCheckoutUnreachableShouldGreyTheProjectRowAndSayWhy() throws {
        let remote = checkout("/srv/pp", machine: UUID())
        let studio = machine("studio", state: .offline("Connection refused"), projects: [remote])
        let nodes = SidebarTree.build(projects: [], machines: [studio], workspacesByProject: [:], localName: "Mac")
        let row = try #require(nodes.last).presentation(isExpanded: true)
        #expect(row.isDimmed)
        #expect(row.tooltip?.contains("studio is offline: Connection refused") == true)
        #expect(row.accessibilityLabel.contains("studio is offline"))
        // Its computer's row is greyed with the reason too.
        let computer = nodes[1].presentation(isExpanded: true)
        #expect(computer.title == "studio" && computer.isDimmed)
        #expect(computer.accessibilityLabel.contains("studio is offline"))
    }

    @Test func givenADaemonReportingNoIdentityShouldNotClaimTheProjectHasNoRemote() throws {
        let legacy = checkout("/src/app", identity: nil)
        let nodes = SidebarTree.build(projects: [legacy], machines: [], workspacesByProject: [:])
        let row = try #require(nodes.first).presentation(isExpanded: true)
        #expect(row.tooltip != "No remote")
        #expect(!row.notes.contains(.init(text: "No remote", tone: .quiet)))
    }

    @Test func givenARepositoryWithNoRemoteShouldShowItOnceWithANoRemoteNote() throws {
        let local = checkout("/src/scratch", identity: ProjectIdentity(projectId: "l-scratchscratchsc", currentBranch: "main"))
        let nodes = SidebarTree.build(projects: [local], machines: [], workspacesByProject: [:])
        let row = try #require(nodes.first).presentation(isExpanded: true)
        #expect(row.title == "scratch")
        #expect(row.notes.contains(.init(text: "No remote", tone: .quiet)))
    }

    @Test func givenAnIdentityOnlyPushShouldRegroupTheSameRootsWithoutAnInventoryRead() throws {
        // The daemon pushes projects_changed when only an identity changed; the roots are the same.
        let project = checkout("/srv/pp", machine: UUID(), identity: nil)
        let studio = machine("studio", projects: [project])
        let legacy = project.groupKey
        studio.applyIdentities(["/srv/pp": repo])
        #expect(project.groupKey == repo.projectId && project.groupKey != legacy)
        // A later push with a new branch, same roots, updates the row's branch.
        studio.applyIdentities(["/srv/pp": ProjectIdentity(
            projectId: repo.projectId, remoteKey: repo.remoteKey, currentBranch: "feature/next")])
        #expect(project.identity?.branchTitle == "feature/next")
        // Roots the push leaves out keep what they had.
        studio.applyIdentities([:])
        #expect(project.groupKey == repo.projectId)
    }

    @Test func givenALocationFilterShouldMoveUpAndDownPastTheShownNeighbourOnly() {
        // Full order a, hidden, b, c; the filter shows a, b, c.
        let all = ["p-a", "p-hidden", "p-b", "p-c"]
        let shown = ["p-a", "p-b", "p-c"]
        typealias P = ProjectGrouping.Placement
        #expect(ProjectGrouping.stepTarget("p-b", step: -1, shown: shown, all: all) == P(before: "p-a"))
        #expect(ProjectGrouping.stepTarget("p-a", step: 1, shown: shown, all: all) == P(before: "p-c"))
        #expect(ProjectGrouping.stepTarget("p-b", step: 1, shown: shown, all: all) == P(before: nil))
        #expect(ProjectGrouping.stepTarget("p-a", step: -1, shown: shown, all: all) == nil)
        #expect(ProjectGrouping.stepTarget("p-c", step: 1, shown: shown, all: all) == nil)
    }

    @Test func givenAReportWithoutAProjectIDShouldKeepTheCheckoutInItsProject() {
        let project = checkout("/srv/pp", machine: UUID())
        #expect(project.groupKey == repo.projectId)
        // A transient git error, then an entry with no identity fields at all.
        project.applyIdentity(ProjectIdentity(gitIdentityError: "index.lock exists"))
        #expect(project.groupKey == repo.projectId)
        project.applyIdentity(nil)
        #expect(project.groupKey == repo.projectId)
        // A different ID still moves it (origin changed).
        project.applyIdentity(ProjectIdentity(projectId: "p-forkforkforkfork", remoteKey: "github.com/me/fork"))
        #expect(project.groupKey == "p-forkforkforkfork")
    }

    @Test func givenAMoveWhileAComputerIsOfflineShouldKeepItsProjectsInPlace() {
        // Saved: a, offline, b, c. Shown (offline hidden): a, b, c. Move c to the top.
        let groups = ProjectGrouping.groups([
            ProjectCheckout(project: checkout("/a", identity: ProjectIdentity(projectId: "p-a")), location: .local(name: "Mac")),
            ProjectCheckout(project: checkout("/b", identity: ProjectIdentity(projectId: "p-b")), location: .local(name: "Mac")),
            ProjectCheckout(project: checkout("/c", identity: ProjectIdentity(projectId: "p-c")), location: .local(name: "Mac")),
        ], order: ["p-a", "p-offline", "p-b", "p-c"])
        #expect(ProjectGroupOrder.merged(["p-c", "p-a", "p-b"], into: ["p-a", "p-offline", "p-b", "p-c"], groups: groups)
            == ["p-c", "p-offline", "p-a", "p-b"])
        // A project saved under a legacy key takes that slot; one never saved goes last.
        #expect(ProjectGroupOrder.merged(["p-b", "p-a", "p-new"], into: ["/a", "p-offline", "p-b"], groups: groups)
            == ["p-b", "p-offline", "p-a", "p-new"])
    }

    // MARK: - Offline is never hidden (MESH-TREE.1, #449 ruling)

    @Test func givenAStoppedOrOutdatedDaemonShouldKeepItsCheckoutsGreyedWithTheReason() throws {
        for (state, reason) in [
            (MachineConnectionState.connected(.stopped), "Daemon stopped"),
            (.connected(.incompatible(1)), "Needs update"),
        ] {
            let remote = checkout("/srv/pp", machine: UUID())
            let studio = machine("studio", projects: [remote])
            studio.applyForTesting(state)
            #expect(studio.projects.map(\.projectRoot) == ["/srv/pp"])
            #expect(remote.isUnavailable)
            let nodes = SidebarTree.build(
                projects: [checkout("/Users/me/pp")], machines: [studio], workspacesByProject: [:], localName: "Mac")
            // The project stays, reachable on this Mac, and says why studio's checkout is not.
            let project = try #require(nodes.last).presentation(isExpanded: true)
            #expect(!project.isDimmed)
            #expect(project.accessibilityLabel.contains("studio: \(reason)"))
            let computer = nodes[1].presentation(isExpanded: true)
            #expect(computer.isDimmed)
            #expect(computer.accessibilityLabel.contains("studio: \(reason)"))
        }
    }

    @Test func givenAComputerTheUserDisconnectedShouldKeepItsCheckoutsGreyedWithAConnectAction() throws {
        let remote = checkout("/srv/pp", machine: UUID())
        let studio = machine("studio", projects: [remote])
        studio.applyForTesting(.disconnected)
        #expect(studio.projects.map(\.projectRoot) == ["/srv/pp"])
        let nodes = SidebarTree.build(projects: [], machines: [studio], workspacesByProject: [:], localName: "Mac")
        let row = try #require(nodes.last)
        let shown = row.presentation(isExpanded: true)
        #expect(shown.isDimmed)
        #expect(shown.accessibilityLabel.contains("studio: Disconnected"))
        // The project's actions there say why they are off; its computer's row connects it again.
        let menu = SidebarMenus.contextMenu(for: row)
        #expect(menu.first == .action("studio: Disconnected", .showConnectionLog, isEnabled: false))
        #expect(SidebarMenus.contextMenu(for: nodes[1]) == [.action("Connect studio", .connectMachine)])
    }

    @Test func givenAComputerUnreachableAtLaunchShouldSeedItsLastSnapshotGreyed() throws {
        let suite = "pp-machine-snapshot-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = MachineCheckoutSnapshotStore(defaults: defaults)
        let studioId = UUID()
        store.save(MachineCheckoutSnapshot(checkouts: [
            .init(root: "/srv/pp", identity: repo, worktrees: [
                .init(id: "wt-1", branch: "feature/ios", parentWorktreeId: nil, path: "/srv/pp/.wt/wt-1"),
            ]),
        ]), for: studioId)

        let studio = MachineState(
            machine: Machine(id: studioId, name: "studio", sshHost: "s"), appState: nil, registry: nil, snapshots: store)
        studio.setStateForTesting(.offline("Connection refused"))
        #expect(studio.showsSnapshot)
        #expect(studio.projects.map(\.projectRoot) == ["/srv/pp"])
        #expect(studio.projects.first?.isUnavailable == true)
        // It joins the local checkout's project, greyed, with its worktree; no agents are kept.
        let nodes = SidebarTree.build(
            projects: [checkout("/Users/me/pp")], machines: [studio], workspacesByProject: [:], localName: "Mac")
        #expect(nodes.projectRows.count == 1)
        let project = try #require(nodes.projectRows.first)
        #expect(project.children.map(\.id) == ["wt-1"])
        let row = project.children[0].presentation(isExpanded: true)
        #expect(row.isDimmed)
        #expect(row.accessibilityLabel.contains("studio: Not connected yet"))
    }

    @Test func givenARelaunchShouldShowWhatTheComputerLastReportedAndForgetItOnRemove() throws {
        let suite = "pp-machine-relaunch-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let studioId = UUID()
        let first = MachineState(
            machine: Machine(id: studioId, name: "studio", sshHost: "s"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: defaults))
        let live = checkout("/srv/pp", machine: studioId, worktrees: [("wt-1", "feature/ios")])
        first.replaceProjectsForTesting([live])
        first.saveCheckoutSnapshot()

        // Relaunch: a new store reads what was written.
        let relaunchedStore = MachineCheckoutSnapshotStore(defaults: defaults)
        let relaunched = MachineState(
            machine: Machine(id: studioId, name: "studio", sshHost: "s"), appState: nil, registry: nil,
            snapshots: relaunchedStore)
        #expect(relaunched.projects.map(\.projectRoot) == ["/srv/pp"])
        // Only what the rows need is kept: never the remote URL.
        #expect(relaunched.projects.first?.identity == ProjectIdentity(
            projectId: repo.projectId, remoteKey: repo.remoteKey, currentBranch: repo.currentBranch, head: repo.head))
        #expect(relaunched.projects.first?.worktrees.map(\.branch) == ["feature/ios"])
        #expect(relaunched.projects.first?.worktrees.first?.agents.isEmpty == true)
        // Remove Computer forgets it.
        relaunchedStore.remove(studioId)
        #expect(MachineCheckoutSnapshotStore(defaults: defaults).snapshot(for: studioId) == nil)
    }

    @Test func givenAStoredSnapshotShouldReadItsVersionAndIgnoreOneItDoesNotKnow() throws {
        let snapshot = MachineCheckoutSnapshot(checkouts: [.init(root: "/srv/pp", identity: nil, worktrees: [])])
        let current = MachineCheckoutSnapshotStore.Envelope(version: 1, machines: ["m": snapshot])
        #expect(MachineCheckoutSnapshotStore.migrate(try JSONEncoder().encode(current)) == current)
        // A newer build's format, a missing entry and unreadable data all read as nothing.
        let newer = MachineCheckoutSnapshotStore.Envelope(version: 2, machines: ["m": snapshot])
        #expect(MachineCheckoutSnapshotStore.migrate(try JSONEncoder().encode(newer)) == nil)
        #expect(MachineCheckoutSnapshotStore.migrate(nil) == nil)
        #expect(MachineCheckoutSnapshotStore.migrate(Data("not json".utf8)) == nil)
        // The stored worktree keys are the daemon's.
        let worktree = MachineCheckoutSnapshot.Worktree(id: "wt-1", branch: "b", parentWorktreeId: "wt-0", path: "/p")
        let json = try #require(String(data: try JSONEncoder().encode(worktree), encoding: .utf8))
        #expect(json.contains("\"parent_worktree_id\":\"wt-0\""))
    }

    // MARK: - Architecture review fixes (#449)

    @Test func givenEachConnectionStateShouldGiveItsOwnReasonWithAndWithoutASnapshot() throws {
        let states: [(MachineConnectionState, live: String?, seeded: String)] = [
            (.connecting, "studio is connecting", "studio: Not connected yet"),
            (.waitingForNetwork, "studio is connecting", "studio: Not connected yet"),
            (.offline("Connection refused"), "studio is offline: Connection refused", "studio: Not connected yet"),
            (.connected(.running), nil, "studio: Not connected yet"),
            (.connected(.stopped), "studio: Daemon stopped", "studio: Daemon stopped"),
            (.connected(.incompatible(1)), "studio: Needs update", "studio: Needs update"),
            (.disconnected, "studio: Disconnected", "studio: Disconnected"),
        ]
        for (state, live, seeded) in states {
            let liveMachine = machine("studio", state: state, projects: [checkout("/srv/pp", machine: UUID())])
            #expect(CheckoutLocation.machine(liveMachine).unreachableReason == live, "live \(state)")
            let seededMachine = try snapshotMachine("studio")
            seededMachine.setStateForTesting(state)
            #expect(seededMachine.showsSnapshot)
            #expect(CheckoutLocation.machine(seededMachine).unreachableReason == seeded, "seeded \(state)")
        }
    }

    @Test func givenAProjectRowSelectionShouldKeepItsCheckoutThroughOfflineAndRegroupOnIPad() throws {
        // No Local (the iPad): alpha sorts first, so it is the primary when the row is selected.
        let app = AppState(service: GroupTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        let alphaId = UUID()
        let zetaId = UUID()
        let alphaCheckout = checkout("/srv/pp", machine: alphaId)
        let zetaCheckout = checkout("/home/pp", machine: zetaId)
        let alpha = MachineState(
            machine: Machine(id: alphaId, name: "alpha", sshHost: "a"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        alpha.replaceProjectsForTesting([alphaCheckout])
        alpha.setStateForTesting(.connected(.running))
        let zeta = MachineState(
            machine: Machine(id: zetaId, name: "zeta", sshHost: "z"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        zeta.replaceProjectsForTesting([zetaCheckout])
        zeta.setStateForTesting(.connected(.running))
        app.machines = [alpha, zeta]

        let nodes = SidebarTree.build(projects: [], machines: app.machines, workspacesByProject: [:])
        let first = try #require(nodes.projectRows.first)
        let selection = try #require(SidebarTree.selection(for: first))
        #expect(selection == .projectGroup(repo.projectId!, checkout: alphaCheckout.projectId))
        app.updateActiveProject(for: selection)
        #expect(app.activeProjectRoot == alphaCheckout.projectId)
        #expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId) == nil)

        // alpha goes offline: the project's primary moves to zeta, the selection does not, and
        // the action says why it cannot run.
        alpha.setStateForTesting(.offline("Connection refused"))
        #expect(app.projectGroup(id: repo.projectId!)?.primary === zetaCheckout)
        #expect(app.projectState(forId: alphaCheckout.projectId) === alphaCheckout)
        #expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId) == "alpha is offline: Connection refused")

        // alpha comes back with a new origin, so its checkout leaves the project: still the target.
        alpha.setStateForTesting(.connected(.running))
        alphaCheckout.applyIdentity(ProjectIdentity(projectId: "p-forkforkforkfork", remoteKey: "github.com/me/fork"))
        #expect(app.projectState(forId: alphaCheckout.projectId) === alphaCheckout)
        #expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId) == nil)

        // The checkout is gone: the action is disabled with the reason, never retargeted.
        alpha.replaceProjectsForTesting([])
        #expect(app.projectState(forId: alphaCheckout.projectId) == nil)
        #expect(app.pinnedCheckoutUnavailableReason(alphaCheckout.projectId)?.contains("gone") == true)
    }

    @Test func givenTheLocalDaemonLostMidSessionShouldGreyTheLocalCheckoutsAndRecover() throws {
        let app = AppState(service: GroupTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        // applyLocalProjects opens only a folder that exists, so the checkout is a real one.
        let made = FileManager.default.temporaryDirectory.appendingPathComponent("pp-local-\(UUID().uuidString)").path
        try FileManager.default.createDirectory(atPath: made, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(atPath: made) }
        let root = AppState.canonicalPath(made)
        let local = checkout(root)
        // This Mac's computer row, and the project row whose one checkout is here.
        func localRow() throws -> SidebarRowPresentation {
            let nodes = SidebarTree.build(
                projects: [local], machines: [], workspacesByProject: [:], localName: "Mac",
                localHealth: app.localDaemonHealth)
            return try #require(nodes.projectRows.first).presentation(isExpanded: true)
        }
        app.applyLocalProjects([local.projectId])
        app.noteLocalDaemonConnection(true)
        #expect(try !localRow().isDimmed)
        #expect(app.pinnedCheckoutUnavailableReason(local.projectId) == nil)

        // The daemon stops or restarts mid-session: the subscription loses its connection.
        app.noteLocalDaemonConnection(false)
        #expect(app.localDaemonHealth == .unavailable("Daemon stopped"))
        let lost = try localRow()
        #expect(lost.isDimmed)
        #expect(lost.accessibilityLabel.contains("Mac: Daemon stopped"))
        #expect(app.pinnedCheckoutUnavailableReason(local.projectId)?.hasSuffix(": Daemon stopped") == true)

        // It comes back: the subscription is up again.
        app.noteLocalDaemonConnection(true)
        #expect(app.localDaemonHealth == .online)
        #expect(try !localRow().isDimmed)
        #expect(app.pinnedCheckoutUnavailableReason(local.projectId) == nil)
    }

    @Test func givenAHugeReportShouldKeepABoundedSnapshotWithoutTheRemoteURL() throws {
        let worktrees = (0..<250).map {
            MachineCheckoutSnapshot.Worktree(id: "wt-\($0)", branch: "b\($0)", parentWorktreeId: nil, path: "/w/\($0)")
        }
        let checkouts = (0..<600).map { MachineCheckoutSnapshot.Checkout(root: "/r/\($0)", identity: repo, worktrees: worktrees) }
        let snapshot = MachineCheckoutSnapshot(checkouts: checkouts)
        #expect(snapshot.checkouts.count == MachineCheckoutSnapshot.maxCheckouts)
        #expect(snapshot.checkouts.first?.root == "/r/0")
        #expect(snapshot.checkouts.last?.root == "/r/499")
        #expect(snapshot.checkouts.allSatisfy { $0.worktrees.count == MachineCheckoutSnapshot.maxWorktrees })
        let json = try #require(String(data: try JSONEncoder().encode(snapshot.checkouts[0]), encoding: .utf8))
        #expect(!json.contains("remote_url") && !json.contains("https://"))
        #expect(!json.contains("default_branch") && !json.contains("git_identity_error"))
        #expect(json.contains("\"project_id\""))
    }

    @Test func givenANewerStoredSnapshotShouldReadItAsAbsentAndNeverOverwriteIt() throws {
        let suite = "pp-machine-downgrade-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let newer = Data(#"{"version":2,"machines":{"x":{"checkouts":[],"future":true}}}"#.utf8)
        defaults.set(newer, forKey: MachineCheckoutSnapshotStore.storageKey)
        let store = MachineCheckoutSnapshotStore(defaults: defaults)
        let id = UUID()
        #expect(store.snapshot(for: id) == nil)
        store.save(MachineCheckoutSnapshot(checkouts: [.init(root: "/a", identity: nil, worktrees: [])]), for: id)
        store.remove(id)
        #expect(defaults.data(forKey: MachineCheckoutSnapshotStore.storageKey) == newer)
    }

    @Test func givenComputersNoLongerRegisteredShouldForgetTheirSnapshots() {
        let store = MachineCheckoutSnapshotStore(defaults: nil)
        let kept = UUID()
        let gone = UUID()
        let snapshot = MachineCheckoutSnapshot(checkouts: [.init(root: "/a", identity: nil, worktrees: [])])
        store.save(snapshot, for: kept)
        store.save(snapshot, for: gone)
        store.retain(machineIds: [kept])
        #expect(store.snapshot(for: kept) == snapshot)
        #expect(store.snapshot(for: gone) == nil)
    }

    @Test func givenTheRosterNotReadYetShouldKeepMeshComputersSnapshots() {
        let store = MachineCheckoutSnapshotStore(defaults: nil)
        let ssh = UUID()
        let mesh = MeshMachines.uuid(memberId: "m-studio")
        let snapshot = MachineCheckoutSnapshot(checkouts: [.init(root: "/a", identity: nil, worktrees: [])])
        store.save(snapshot, for: ssh)
        store.save(snapshot, for: mesh)
        // Launch: machines.json lists no mesh computer, and the roster hasn't answered.
        store.retain(machineIds: [], keepingMesh: true)
        #expect(store.snapshot(for: mesh) == snapshot)
        #expect(store.snapshot(for: ssh) == nil)
        // The roster answered without it: it left, so its snapshot goes.
        store.retain(machineIds: [], keepingMesh: false)
        #expect(store.snapshot(for: mesh) == nil)
    }

    // MARK: - Tree (MESH-TREE.1)

    @Test func givenTheMockShouldShowComputersThenProjectsWithEveryRowNamingItsComputer() throws {
        let studioId = UUID()
        let local = checkout("/Users/me/pp", worktrees: [("wt-acp", "feature/acp")])
        let remote = checkout("/srv/pp", machine: studioId, worktrees: [("wt-ios", "feature/ios")])
        let localAgent = Workspace.adopting(agentId: "here", container: .projectRoot)
        let remoteAgent = Workspace.adopting(agentId: "there", container: .projectRoot)
        let studio = MachineState(machine: Machine(id: studioId, name: "Remote Mac", sshHost: "rm"), appState: nil, registry: nil)
        studio.replaceProjectsForTesting([remote])
        studio.setStateForTesting(.connected(.running))
        let nodes = SidebarTree.build(
            projects: [local], machines: [studio],
            workspacesByProject: [local.projectId: [localAgent], remote.projectId: [remoteAgent]], localName: "Mac")

        // Computers by name, then the project: no main row, no Computers section.
        #expect(nodes.map(\.id) == [
            SidebarNode.computerID(nil), SidebarNode.computerID(studioId), SidebarNode.projectGroupID(repo.projectId!),
        ])
        #expect(nodes.computerRows.map { $0.presentation(isExpanded: true).title } == ["Mac", "Remote Mac"])
        let project = try #require(nodes.projectRows.first)
        let shown = project.presentation(isExpanded: true)
        #expect(shown.title == "purepoint")
        #expect(shown.glyph == .project)
        // The project is universal: its row names no computer.
        #expect(shown.badge == nil)
        // The main checkouts' sessions, then the worktrees; those on another computer name it.
        #expect(project.children.map(\.id) == [localAgent.id, remoteAgent.id, "wt-acp", "wt-ios"])
        let rows = project.children.map { $0.presentation(isExpanded: true) }
        #expect(rows.map { $0.badge?.name } == [nil, "Remote Mac", nil, "Remote Mac"])
        #expect(rows.suffix(2).map(\.title) == ["feature/acp", "feature/ios"])
    }

    @Test func givenNestedWorktreesShouldKeepThemNestedUnderTheirParent() throws {
        let project = checkout("/src/pp", worktrees: [("wt-a", "a"), ("wt-b", "b")])
        project.worktrees[1].parentWorktreeId = "wt-a"
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:])
        let group = try #require(nodes.projectRows.first)
        #expect(group.children.map(\.id) == ["wt-a"])
        #expect(group.children[0].children.map(\.id) == ["wt-b"])
        // On this computer nothing is marked; elsewhere only a top-level worktree names its computer.
        #expect(group.children[0].presentation(isExpanded: true).badge == nil)
        #expect(group.children[0].children[0].presentation(isExpanded: true).badge == nil)
    }

    @Test func givenRootAgentsShouldSitDirectlyUnderTheProjectBeforeItsWorktrees() throws {
        let project = checkout("/src/pp", worktrees: [("wt-a", "a")])
        let root = Workspace.adopting(agentId: "root-agent", container: .projectRoot)
        let nodes = SidebarTree.build(
            projects: [project], machines: [], workspacesByProject: [project.projectId: [root]])
        let group = try #require(nodes.projectRows.first)
        #expect(group.children.map(\.id) == [root.id, "wt-a"])
        #expect(SidebarTree.selection(for: group.children[0]) == .workspace(root.id))
    }

    @Test func givenTheExpansionKeysOfTheMachineFirstTreeShouldCarryThemToTheNewRows() throws {
        let project = checkout("/src/pp", worktrees: [("wt-a", "a")])
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:], localName: "Mac")
        let rows = SidebarTree.migrationRows(nodes)
        let oldProject = SidebarNode.rowKey("project", project.projectId, under: SidebarNode.rowKey("machine", "local"))
        #expect(rows == [
            .init(rowKey: SidebarNode.projectGroupRowKey(repo.projectId!), legacyRowKeys: [oldProject]),
            .init(
                rowKey: SidebarNode.rowKey("worktree", "wt-a", under: SidebarNode.checkoutRowKey(project)),
                legacyRowKeys: [SidebarNode.rowKey("worktree", "wt-a", under: oldProject)]),
        ])
    }

    // MARK: - Order

    @Test func givenAnOrderSavedBeforeProjectsHadIDsShouldStillPlaceTheProject() {
        let a = checkout("/src/a", identity: ProjectIdentity(projectId: "p-a", remoteKey: "h/a"))
        let b = checkout("/src/b", identity: ProjectIdentity(projectId: "p-b", remoteKey: "h/b"))
        let c = checkout("/src/c", identity: nil)
        let local = CheckoutLocation.local(name: "Mac")
        let checkouts = [a, b, c].map { ProjectCheckout(project: $0, location: local) }

        // b's legacy key, then c's, then a by its project ID.
        #expect(ProjectGrouping.groups(checkouts, order: ["/src/b", "/src/c", "p-a"]).map(\.id) == ["p-b", "/src/c", "p-a"])
        // Unlisted projects keep the order their checkouts were given in.
        #expect(ProjectGrouping.groups(checkouts, order: ["p-b"]).map(\.id) == ["p-b", "p-a", "/src/c"])
    }

    @Test func givenAMoveShouldWriteTheOrderByProjectIDAndKeepHiddenProjectsInPlace() {
        // The saved order (the hub's project settings, MESH-PROJ.6) holds a hidden project and a's legacy key.
        let saved = ["p-hidden", "/src/a"]
        let a = checkout("/src/a", identity: ProjectIdentity(projectId: "p-a", remoteKey: "h/a"))
        let b = checkout("/src/b", identity: ProjectIdentity(projectId: "p-b", remoteKey: "h/b"))
        let local = CheckoutLocation.local(name: "Mac")
        let groups = ProjectGrouping.groups([a, b].map { ProjectCheckout(project: $0, location: local) }, order: saved)

        // The hidden project keeps its saved slot; the shown ones fill theirs in the new order.
        let moved = ProjectGroupOrder.moving("p-b", to: 0, in: groups, saved: saved)
        #expect(moved == ["p-hidden", "p-b", "p-a"])
        let after = ProjectGrouping.groups([a, b].map { ProjectCheckout(project: $0, location: local) }, order: moved ?? [])
        #expect(ProjectGroupOrder.moving("p-b", to: 0, in: after, saved: moved ?? []) == nil)
    }

    // MARK: - Same branch twice (D-H19)

    @Test func givenTheSameBranchAtTwoLocationsShouldShowTwoRowsLocalFirstThenByName() throws {
        let zeta = UUID()
        let alpha = UUID()
        let local = checkout("/Users/me/pp", worktrees: [("wt-1", "feature/x")])
        let onZeta = checkout("/srv/pp", machine: zeta, worktrees: [("wt-2", "feature/x")])
        let onAlpha = checkout("/home/pp", machine: alpha, worktrees: [("wt-3", "feature/x")])
        let machines = [
            machine("zeta", projects: [onZeta]),
            machine("alpha", projects: [onAlpha]),
        ]
        let nodes = SidebarTree.build(projects: [local], machines: machines, workspacesByProject: [:], localName: "Mac")
        #expect(nodes.computerRows.map { $0.presentation(isExpanded: true).title } == ["Mac", "alpha", "zeta"])
        let rows = try #require(nodes.projectRows.first).children.map { $0.presentation(isExpanded: true) }
        #expect(rows.map(\.title) == ["feature/x", "feature/x", "feature/x"])
        #expect(rows.map { $0.badge?.name } == [nil, "alpha", "zeta"])
    }

    // MARK: - No Computers section (MESH-ONE); the location filter (MESH-TREE.2)

    @Test func givenComputersShouldListEachAboveTheProjectsEvenWithNothingOnThem() {
        let machines = [machine("zeta", projects: []), machine("alpha", state: .disconnected, projects: [])]
        let nodes = SidebarTree.build(
            projects: [checkout("/src/pp")], machines: machines, workspacesByProject: [:], localName: "Mac")
        #expect(nodes.map(\.id) == [
            SidebarNode.computerID(nil), SidebarNode.computerID(machines[1].id), SidebarNode.computerID(machines[0].id),
            SidebarNode.projectGroupID(repo.projectId!),
        ])
        // A disconnected computer stays, greyed, and connects from its menu.
        #expect(nodes[1].presentation(isExpanded: true).isDimmed)
        #expect(SidebarMenus.contextMenu(for: nodes[1]) == [.action("Connect alpha", .connectMachine)])
    }

    @Test func givenNoProjectsShouldShowTheComputerAndAddProject() {
        let nodes = SidebarTree.build(projects: [], machines: [], workspacesByProject: [:], localName: "Mac")
        #expect(nodes.map(\.id) == [SidebarNode.computerID(nil), "add-project"])
    }

    @Test func givenAnOfflineComputerShouldKeepItsWorktreesGreyedNamingIt() throws {
        let studioId = UUID()
        let local = checkout("/Users/me/pp", worktrees: [("wt-1", "feature/x")])
        let remote = checkout("/srv/pp", machine: studioId, worktrees: [("wt-2", "feature/y")])
        let studio = MachineState(machine: Machine(id: studioId, name: "studio", sshHost: "s"), appState: nil, registry: nil)
        studio.replaceProjectsForTesting([remote])
        studio.setStateForTesting(.offline(""))
        let nodes = SidebarTree.build(projects: [local], machines: [studio], workspacesByProject: [:], localName: "Mac")
        let rows = try #require(nodes.projectRows.first).children.map { $0.presentation(isExpanded: true) }
        #expect(rows.map(\.title) == ["feature/x", "feature/y"])
        #expect(rows.map { $0.badge?.name } == [nil, "studio"])
        // The remote row's icon is named on hover and by VoiceOver; the local row says nothing.
        #expect(rows[1].tooltip?.contains("On studio") == true)
        #expect(rows[1].accessibilityLabel.contains("on studio"))
        #expect(!rows[0].accessibilityLabel.contains("Mac"))
        #expect(!rows[0].isDimmed && rows[1].isDimmed)
        // Its icon is in its computer's color, the same as the computer's own row: Mac, then studio.
        #expect(rows[1].badge?.tone == .computer(1))
        let glyphs = nodes.computerRows.map { $0.presentation(isExpanded: true).glyph }
        #expect(glyphs == [.computer(hue: 0), .computer(hue: 1)])
    }

    @Test func givenComputerNamesShouldGiveEachItsPlaceAmongThemCaseIgnored() {
        #expect(CheckoutLocation.hues(names: ["Studio", "2014mini", "desktop", "studio"])
            == ["2014mini": 0, "desktop": 1, "studio": 2])
    }

    @Test func givenALocationFilterShouldShowOnlyCheckoutsThereAndHideEmptyProjects() throws {
        let studioId = UUID()
        let shared = checkout("/Users/me/pp", worktrees: [("wt-here", "a")])
        let sharedRemote = checkout("/srv/pp", machine: studioId, worktrees: [("wt-there", "b")])
        let localOnly = checkout("/Users/me/notes", identity: ProjectIdentity(projectId: "p-notes", remoteKey: "h/notes"))
        let studio = MachineState(machine: Machine(id: studioId, name: "studio", sshHost: "s"), appState: nil, registry: nil)
        studio.replaceProjectsForTesting([sharedRemote])
        studio.setStateForTesting(.offline(""))
        let build = { (filter: SidebarLocationFilter) in
            SidebarTree.build(
                projects: [shared, localOnly], machines: [studio], workspacesByProject: [:], localName: "Mac",
                filter: filter)
        }

        let onStudio = build(.machine(studioId))
        #expect(onStudio.computerRows.map(\.id) == [SidebarNode.computerID(studioId)])
        #expect(onStudio.projectRows.first?.children.map(\.id) == ["wt-there"])
        // Offline inside the filter: kept, greyed, naming studio.
        #expect(onStudio.projectRows.first?.children.first?.presentation(isExpanded: true).isDimmed == true)
        #expect(onStudio.projectRows.first?.children.first?.presentation(isExpanded: true).badge?.name == "studio")
        #expect(!onStudio.contains { $0.id == SidebarNode.projectGroupID("p-notes") })

        let local = build(.local)
        #expect(local.map(\.id) == [
            SidebarNode.computerID(nil), SidebarNode.projectGroupID(repo.projectId!), SidebarNode.projectGroupID("p-notes"),
        ])
        #expect(local.projectRows.first?.children.map(\.id) == ["wt-here"])

        // A filter naming a computer that was removed shows everything.
        #expect(build(.machine(UUID())).projectRows.first?.children.count == 2)
        #expect(SidebarLocationFilter(rawValue: SidebarLocationFilter.machine(studioId).rawValue) == .machine(studioId))
        #expect(SidebarLocationFilter(rawValue: "garbage") == .all)
    }

    // MARK: - Expansion migration

    @Test func givenLegacyClosedRowsShouldCloseTheirNewRowsOnceAndThenLeaveTheChoiceToTheUser() throws {
        let rows: [SidebarExpansionMigration.Row] = [
            .init(rowKey: "project:p-a", legacyRowKeys: ["machine:local/project:%2Fa", "machine:x/project:%2Fa"]),
            .init(rowKey: "project:p-b", legacyRowKeys: ["machine:local/project:%2Fb"]),
            .init(rowKey: "checkout:%2Fa", legacyRowKeys: []),
        ]
        let first = SidebarExpansionMigration.migrate(
            rows: rows, legacyClosed: ["machine:x/project:%2Fa"], alreadyMigrated: [])
        #expect(first.closed == ["project:p-a"])
        // Only closed legacy keys are tracked: open rows (p-b) and rows without legacy keys add nothing.
        #expect(first.migrated == [SidebarExpansionMigration.applied("project:p-a", "machine:x/project:%2Fa")])
        let again = SidebarExpansionMigration.migrate(
            rows: rows, legacyClosed: ["machine:x/project:%2Fa"], alreadyMigrated: first.migrated)
        #expect(again.closed.isEmpty)
        #expect(again.migrated.isEmpty)
    }

    @Test func givenACheckoutJoiningItsProjectLaterShouldStillApplyItsClosedLegacyState() throws {
        // The local checkout of /a (open before) loads first; computer M's (closed before) joins later.
        let local = "machine:local/project:%2Fa"
        let remote = "machine:m/project:%2Fa"
        let first = SidebarExpansionMigration.migrate(
            rows: [.init(rowKey: "project:p-a", legacyRowKeys: [local])], legacyClosed: [remote], alreadyMigrated: [])
        #expect(first.closed.isEmpty && first.migrated.isEmpty)
        let joined = SidebarExpansionMigration.migrate(
            rows: [.init(rowKey: "project:p-a", legacyRowKeys: [local, remote])], legacyClosed: [remote],
            alreadyMigrated: first.migrated)
        #expect(joined.closed == ["project:p-a"])
    }

    @Test func givenAStoreFromTheMachineFirstTreeShouldKeepTheOldKeysReadableAndMigrateIdempotently() throws {
        let suite = "pp-sidebar-migrate-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let legacy = "machine:local/project:%2Fsrc%2Fpp"
        defaults.set([legacy], forKey: SidebarExpansionStore.storageKey)
        let row = SidebarExpansionMigration.Row(rowKey: "project:p-pp", legacyRowKeys: [legacy])

        let store = SidebarExpansionStore(defaults: defaults)
        store.migrate([row])
        #expect(store.closedRowKeys.contains("project:p-pp"))
        // The user opens it; the tree prunes the old key; a relaunch must not close it again.
        store.setExpanded("project:p-pp", isExpanded: true)
        store.record([])
        let relaunched = SidebarExpansionStore(defaults: defaults)
        relaunched.migrate([row])
        #expect(relaunched.closedRowKeys.isEmpty)
        #expect(relaunched.legacyClosedRowKeys == [legacy])
    }
}
