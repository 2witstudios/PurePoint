import Foundation
import Testing

@testable import PurePoint

// The sidebar's shared menus and confirmations, which both the Mac outline and its iPad twin
// offer. Runs in both test targets.

private struct ModelTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

@MainActor
private func makeAgent(_ id: String, status: AgentStatus = .running) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: status, prompt: "", startedAt: "")
}

/// The machine every test project lives on, so a root names the same project each time.
private let testMachineId = UUID()

@MainActor
private func makeProject(root: String, worktreeCount: Int, status: AgentStatus = .running) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: ModelTestWorkspaceService(), registry: nil, endpoint: .machine(testMachineId),
        host: UnavailableProjectHost())
    project.worktrees = (0..<worktreeCount).map { index in
        WorktreeModel(
            id: "wt-\(index)", name: "wt-\(index)", path: "/tmp/wt-\(index)", branch: "branch-\(index)",
            status: "active", agents: [makeAgent("agent-\(index)", status: status)])
    }
    return project
}

/// A machine's project offers hiding on this device and removing from the machine.
#if os(macOS)
private let hideTitle = "Hide on This Mac\u{2026}"
#else
private let hideTitle = "Hide on This iPad\u{2026}"
#endif
private let remoteProjectActions = [hideTitle, "Remove from Machine\u{2026}"]

@Suite(.serialized)
@MainActor
struct SidebarMenuModelTests {

    private func titles(_ entries: [SidebarMenuEntry]) -> [String] {
        entries.map {
            switch $0 {
            case .action(let title, _, _, _): title
            case .separator: "-"
            }
        }
    }

    // MARK: - Menus

    @Test func givenEachRowTypeShouldOfferTheMacContextMenu() throws {
        let project = makeProject(root: "/tmp/menus", worktreeCount: 1)
        let single = Workspace.adopting(agentId: "agent-0", container: .worktree("wt-0"))
        let machine = MachineState(machine: Machine(name: "m", meshMemberId: "m-m"), appState: nil, registry: nil)
        machine.setStateForTesting(.connected(.running))
        let nodes = SidebarTree.build(
            projects: [project], machines: [machine], workspacesByProject: [project.projectId: [single]])

        // The project row is its main checkout: it holds the checkout's actions, and a lone
        // project has nowhere to move.
        let group = try #require(nodes.projectRows.first)
        #expect(titles(SidebarMenus.contextMenu(for: group)) == ["Kill All Agents (1)", "-"] + remoteProjectActions)
        #expect(SidebarMenus.contextMenu(for: group).contains(
            .action("Kill All Agents (1)", .killAllProjectAgents(checkout: project.projectId))))
        #expect(
            titles(SidebarMenus.contextMenu(for: group.children[0]))
                == ["Kill All Agents (1)", "-", "Remove Locally Only\u{2026}", "Remove Locally and From GitHub\u{2026}"])
        #expect(titles(SidebarMenus.contextMenu(for: group.children[0].children[0])) == ["Rename\u{2026}", "-", "Kill Agent"])
        // A connected machine's row has no menu without a mesh this device can change.
        #expect(SidebarMenus.contextMenu(for: try #require(nodes.computerRows.first)).isEmpty)
    }

    /// The menu of studio's row, or this machine's, for a mesh of both.
    private func machineMenu(
        _ state: MachineConnectionState = .connected(.running), ofThisMachine: Bool = false, admin: Bool = true,
        inMesh: Bool = true, revoked: Set<String> = [], busy: Bool = false
    ) throws -> [SidebarMenuEntry] {
        let studio = MachineState(
            machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        studio.setStateForTesting(state)
        let rows = SidebarTree.build(
            projects: [], machines: [studio], workspacesByProject: [:], localName: "zeta"
        ).computerRows
        try #require(rows.count == 2)
        let roster = MeshRoster(
            thisMember: "m-me",
            members: [
                .init(id: "m-me", kind: "computer", name: "zeta", admin: admin),
                .init(id: "m-studio", kind: "computer", name: "studio", admin: false),
            ],
            revoked: revoked)
        return SidebarMenus.contextMenu(
            for: rows[ofThisMachine ? 0 : 1], roster: inMesh ? roster : .none, meshBusy: busy)
    }

    @Test func givenAnAdminShouldRenameAndRemoveAnotherMachineWhateverItsState() throws {
        let entries: [SidebarMenuEntry] = [
            .action("Rename\u{2026}", .renameMachine(member: "m-studio")), .separator,
            .action("Remove from mesh\u{2026}", .removeMachine(member: "m-studio")),
        ]
        #expect(try machineMenu() == entries)
        #expect(try machineMenu(.offline("Connection refused")) == entries)
        #expect(try machineMenu(.connecting) == entries)
        // One the user disconnected keeps Connect, first.
        #expect(try machineMenu(.disconnected) == [.action("Connect studio", .connectMachine)] + entries)
    }

    @Test func givenThisMachineShouldOfferOnlyItsRename() throws {
        #expect(try machineMenu(ofThisMachine: true) == [.action("Rename\u{2026}", .renameMachine(member: "m-me"))])
    }

    @Test func givenAMemberThatIsNoAdminShouldDisableBothAndSayWhy() throws {
        let why =
            "Only a mesh admin can rename or remove machines. You can make this Mac an admin in Settings › Machines & devices."
        let entries: [SidebarMenuEntry] = [
            .action("Rename\u{2026}", .renameMachine(member: "m-studio"), isEnabled: false, help: why), .separator,
            .action("Remove from mesh\u{2026}", .removeMachine(member: "m-studio"), isEnabled: false, help: why),
        ]
        #expect(try machineMenu(admin: false) == entries)
        #expect(try machineMenu(ofThisMachine: true, admin: false)
            == [.action("Rename\u{2026}", .renameMachine(member: "m-me"), isEnabled: false, help: why)])
        // Connecting is this device's own business.
        #expect(try machineMenu(.disconnected, admin: false).first == .action("Connect studio", .connectMachine))
    }

    @Test func givenNoMeshOrAMachineNoLongerInItShouldOfferNeither() throws {
        #expect(try machineMenu(inMesh: false).isEmpty)
        #expect(try machineMenu(ofThisMachine: true, inMesh: false).isEmpty)
        #expect(try machineMenu(.disconnected, inMesh: false) == [.action("Connect studio", .connectMachine)])
        #expect(try machineMenu(revoked: ["m-studio"]).isEmpty)
    }

    @Test func givenAChangeOnItsWayShouldDisableBothUntilItIsDone() throws {
        let entries: [SidebarMenuEntry] = [
            .action("Rename\u{2026}", .renameMachine(member: "m-studio"), isEnabled: false), .separator,
            .action("Remove from mesh\u{2026}", .removeMachine(member: "m-studio"), isEnabled: false),
        ]
        #expect(try machineMenu(busy: true) == entries)
    }

    @Test func givenDeadAgentsShouldOfferOnlyTheDestructiveRowActions() {
        let project = makeProject(root: "/tmp/dead", worktreeCount: 1, status: .broken)
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:])
        #expect(titles(SidebarMenus.contextMenu(for: nodes[0])) == remoteProjectActions)
        #expect(titles(SidebarMenus.contextMenu(for: nodes[0].children[0])) == ["Remove Locally Only\u{2026}", "Remove Locally and From GitHub\u{2026}"])
    }

    @Test func givenAnOfflineComputerShouldDisableItsCheckoutsDaemonActionsAndSayWhy() throws {
        let project = makeProject(root: "/tmp/offline-menu", worktreeCount: 1)
        let machine = MachineState(machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil)
        machine.replaceProjectsForTesting([project])
        machine.setStateForTesting(.offline("Connection refused"))
        let nodes = SidebarTree.build(projects: [], machines: [machine], workspacesByProject: [:])
        let worktree = try #require(nodes.projectRows.first?.children.last)

        let entries = SidebarMenus.contextMenu(for: worktree)
        #expect(entries.first == .action("studio is offline: Connection refused", .showConnectionLog, isEnabled: false))
        #expect(entries.contains(.action("Remove Locally Only\u{2026}", .deleteWorktree(localOnly: true), isEnabled: false)))
        #expect(!worktree.canAdd)
    }

    @Test func givenAProjectDropShouldMoveTheWholeProjectByIDAmongTheProjects() {
        let a = makeProject(root: "/tmp/a", worktreeCount: 0)
        let b = makeProject(root: "/tmp/b", worktreeCount: 0)
        let c = makeProject(root: "/tmp/c", worktreeCount: 0)
        let machine = MachineState(machine: Machine(name: "m", meshMemberId: "m-m"), appState: nil, registry: nil)
        let roots = SidebarTree.build(projects: [a, b, c], machines: [machine], workspacesByProject: [:])
        let drop = { (id: String, parent: SidebarNode?, index: Int) in
            SidebarTree.projectDrop(groupId: id, parent: parent, childIndex: index, roots: roots)
                .map { "\($0.groupId)<\($0.before ?? "end")" }
        }

        // The computer row leads; dropping before the first project moves to the top, past the
        // last moves to the end.
        #expect(drop(c.groupKey, nil, 1) == "\(c.groupKey)<\(a.groupKey)")
        #expect(drop(a.groupKey, nil, 4) == "\(a.groupKey)<end")
        #expect(drop(a.groupKey, nil, 3) == "\(a.groupKey)<\(c.groupKey)")
        // Among the computers, its own place, past the end, or inside a project row: no move.
        #expect(drop(c.groupKey, nil, 0) == nil)
        #expect(drop(a.groupKey, nil, 1) == nil)
        #expect(drop(a.groupKey, nil, 2) == nil)
        #expect(drop(a.groupKey, nil, 5) == nil)
        #expect(drop(a.groupKey, roots[1], 0) == nil)
    }

    // MARK: - Confirmations

    @Test func givenDestructiveActionsShouldAskWithTheMacWording() {
        let project = makeProject(root: "/tmp/confirm", worktreeCount: 1)
        let worktree = project.worktrees[0]

        #expect(
            SidebarConfirmation.deleteWorktree(worktree, localOnly: true)
                == SidebarConfirmation(
                    title: "Remove branch-0 locally only?",
                    message:
                        "This will stop 1 running agent. The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. The GitHub branch will be kept.",
                    confirmTitle: "Remove Locally Only"))
        #expect(SidebarConfirmation.deleteWorktree(worktree, localOnly: false).confirmTitle == "Remove Locally and From GitHub")
        #expect(SidebarConfirmation.killWorktreeAgents(worktree).confirmTitle == "Kill All")
        #expect(SidebarConfirmation.closeWorkspace(agentCount: 3).message == "This will kill 3 agents across its panes.")
        // Hiding changes nothing on the machine.
        #expect(
            SidebarConfirmation.hideProject(project).message.hasSuffix(
                "Nothing on the remote machine is changed."))
        // Removing does, for every device, but keeps the files and suspends running agents.
        #expect(
            SidebarConfirmation.removeProject(project)
                == SidebarConfirmation(
                    title: "Remove confirm from Machine?",
                    message: "It disappears from PurePoint on Machine and every device connected to it."
                        + " Its 1 running agent is suspended and can be resumed once the project is added again."
                        + " Sessions that cannot be resumed are stopped. The checkout, Git data and .pu/ are kept.",
                    confirmTitle: "Remove"))
    }
}
