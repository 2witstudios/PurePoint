#if os(iOS)
import Foundation
import Testing
import UIKit

@testable import PurePoint

// The iPad sidebar outline: the same tree, expansion and selection behaviour the Mac outline
// tests check, plus the keyboard on the UIKit list.

private struct IOSSidebarTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

@MainActor
private func makeWorktree(_ id: String, branch: String? = nil) -> WorktreeModel {
    WorktreeModel(
        id: id, name: id, path: "/tmp/wt-\(id)", branch: branch ?? "branch-\(id)", status: "active",
        agents: [AgentModel(id: "agent-\(id)", name: "agent-\(id)", agentType: "claude", status: .running, prompt: "", startedAt: "")])
}

/// The machine every test project lives on, so a root names the same project each time.
private let testMachineId = UUID()

@MainActor
private func makeProject(root: String, worktreeCount: Int) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: IOSSidebarTestWorkspaceService(), registry: nil, endpoint: .machine(testMachineId),
        host: UnavailableProjectHost())
    project.worktrees = (0..<worktreeCount).map { makeWorktree("\($0)") }
    return project
}

@Suite(.serialized)
@MainActor
struct SidebarOutlineViewControllerIOSTests {

    /// A controller in a window, its expansion state in a private suite.
    private func makeController(
        store: SidebarExpansionStore? = nil
    ) throws -> (controller: SidebarOutlineViewController, window: UIWindow) {
        let suite = "pp-sidebar-ios-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        let controller = SidebarOutlineViewController(expansionStore: store ?? SidebarExpansionStore(defaults: defaults))
        let scene = try #require(UIApplication.shared.connectedScenes.lazy.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 260, height: 400)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        controller.view.layoutIfNeeded()
        return (controller, window)
    }

    private func visibleIds(_ controller: SidebarOutlineViewController) -> [String] {
        let view = controller.outlineView
        view.layoutIfNeeded()
        return (0..<view.numberOfItems(inSection: 0)).compactMap { item in
            guard let source = view.dataSource as? UICollectionViewDiffableDataSource<Int, String>,
                let key = source.itemIdentifier(for: IndexPath(item: item, section: 0))
            else { return nil }
            return key
        }
    }

    private func key(_ node: SidebarNode) -> String { node.rowKey }

    @Test func givenProjectsShouldListEveryRowOpenByDefault() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-list-\(UUID().uuidString)", worktreeCount: 2)
        let workspace = Workspace.adopting(agentId: "agent-0", container: .worktree("0"))
        controller.workspacesByProject = [project.projectId: [workspace]]
        controller.rebuildNodes(projects: [project])

        let nodes = controller.projectNodes
        #expect(
            visibleIds(controller)
                == [
                    key(nodes[0]), key(nodes[0].children[0]), key(nodes[0].children[1]),
                    key(nodes[0].children[1].children[0]), key(nodes[0].children[2]),
                ])
    }

    @Test func givenRowsShouldPointTheChevronAsTheMacOutlineDoes() throws {
        let (controller, _) = try makeController()
        // Worktree 0 holds a workspace; worktree 1 is empty.
        let project = makeProject(root: "/tmp/ios-chevron-\(UUID().uuidString)", worktreeCount: 2)
        controller.workspacesByProject = [
            project.projectId: [Workspace.adopting(agentId: "agent-chevron", container: .worktree("0"))]
        ]
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutIfNeeded()

        func cell(_ node: SidebarNode) throws -> SidebarRowCell {
            let index = try #require(visibleIds(controller).firstIndex(of: key(node)))
            return try #require(controller.outlineView.cellForItem(at: IndexPath(item: index, section: 0)) as? SidebarRowCell)
        }
        let nodes = controller.projectNodes[0]
        let open = try cell(nodes.children[1])
        let empty = try cell(nodes.children[2])
        let leaf = try cell(nodes.children[1].children[0])

        // Down when open, hidden when there are no children.
        #expect(open.accessibilityValue == "Expanded")
        #expect(open.chevron.transform != .identity)
        #expect(empty.accessibilityValue == nil)
        #expect(empty.chevron.transform == .identity)
        #expect(empty.disclosureButton.isHidden)
        #expect(leaf.disclosureButton.isHidden)

        // Closing the open row turns its chevron right.
        controller.setExpanded(key(nodes.children[1]), false, animated: false)
        controller.outlineView.layoutIfNeeded()
        #expect(try cell(nodes.children[1]).chevron.transform == .identity)
    }

    @Test func givenAttentionShouldUpdateCollapsedProjectAndWorktreeRowsThroughDisclosureAndSignals() throws {
        let (controller, window) = try makeController()
        defer { window.isHidden = true }
        let project = makeProject(root: "/tmp/example-\(UUID().uuidString)", worktreeCount: 1)
        let machine = MachineState(machine: Machine(name: "Lab", sshHost: "lab"), appState: nil, registry: nil)
        machine.replaceProjectsForTesting([project])
        machine.setStateForTesting(.connected(.running))
        controller.workspacesByProject[project.projectId] = [
            Workspace.adopting(agentId: "sample", container: .worktree("0"))
        ]
        func updateSignal(_ state: String) {
            project.worktrees[0].agents = [sidebarSignalAgent("sample", state: state, now: Date())]
            controller.rebuildNodes(projects: [], machines: [machine])
        }
        updateSignal("permission")
        // The machine's checkout sits under its project, not under the machine (D-H18).
        let node = try #require(controller.projectNodes.first)
        let worktree = try #require(node.children.last)

        func cell(_ node: SidebarNode) throws -> SidebarRowCell {
            controller.outlineView.layoutIfNeeded()
            let path = try #require(controller.dataSource.indexPath(for: node.rowKey))
            return try #require(controller.outlineView.cellForItem(at: path) as? SidebarRowCell)
        }

        for row in [worktree, node] {
            let current = try cell(row)
            current.disclosureButton.sendActions(for: .primaryActionTriggered)
            #expect(current.accessibilityLabel?.contains("Needs you") == true)
        }
        #expect(controller.dataSource.indexPath(for: worktree.rowKey) == nil)
        #expect(controller.projectNodes.first === node)

        updateSignal("working")
        let updatedProject = try #require(controller.projectNodes.first)
        let updatedWorktree = try #require(updatedProject.children.last)
        for row in [updatedProject, updatedWorktree] {
            let current = try cell(row)
            #expect(current.accessibilityLabel?.contains("Needs you") == false)
            #expect(current.accessibilityValue == "Collapsed")
            current.disclosureButton.sendActions(for: .primaryActionTriggered)
            #expect(current.accessibilityValue == "Expanded")
        }
    }

    @Test func givenMachinesShouldShowTheComputersSectionAndMachineRows() throws {
        let (controller, _) = try makeController()
        let machine = MachineState(machine: Machine(name: "studio", sshHost: "me@studio"), appState: nil, registry: nil)
        controller.rebuildNodes(projects: [], machines: [machine])

        #expect(visibleIds(controller) == [
            SidebarNode.rowKey("prompt", "add-project"), SidebarNode.rowKey("section", "COMPUTERS"),
            SidebarNode.machineKey(machine.id),
        ])
        let header = try #require(controller.outlineView.cellForItem(at: IndexPath(item: 1, section: 0)))
        #expect(header.accessibilityLabel == "Computers")
        let row = try #require(controller.outlineView.cellForItem(at: IndexPath(item: 2, section: 0)))
        #expect(row.accessibilityLabel?.hasPrefix("studio (me@studio): ") == true)
        #expect(row.accessibilityCustomActions?.map(\.name) == ["Connect", "Connection Log", "Remove Machine"])
    }

    @Test func givenARowTheUserClosedShouldStayClosedWhenAnUnrelatedRefreshRebuildsTheTree() throws {
        let (controller, _) = try makeController()
        let closed = makeProject(root: "/tmp/ios-closed-\(UUID().uuidString)", worktreeCount: 2)
        let unrelated = makeProject(root: "/tmp/ios-unrelated-\(UUID().uuidString)", worktreeCount: 1)
        controller.rebuildNodes(projects: [closed, unrelated])
        controller.setExpanded(key(controller.projectNodes[0]), false, animated: false)

        unrelated.worktrees = [makeWorktree("0", branch: "renamed")]
        controller.rebuildNodes(projects: [closed, unrelated])

        #expect(!controller.isExpanded(key(controller.projectNodes[0])))
        #expect(controller.isExpanded(key(controller.projectNodes[1])))
        #expect(!visibleIds(controller).contains(key(controller.projectNodes[0].children[0])))
    }

    @Test func givenARowTheUserClosedShouldKeepItsStateWhenItsParentClosesAndReopens() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-parent-\(UUID().uuidString)", worktreeCount: 2)
        let workspaces = [
            Workspace.adopting(agentId: "agent-0", container: .worktree("0")),
            Workspace.adopting(agentId: "agent-1", container: .worktree("1")),
        ]
        controller.workspacesByProject = [project.projectId: workspaces]
        controller.rebuildNodes(projects: [project])
        let projectKey = key(controller.projectNodes[0])
        let closedWorktree = key(controller.projectNodes[0].children[1])
        let openWorktree = key(controller.projectNodes[0].children[2])

        controller.setExpanded(closedWorktree, false, animated: false)
        controller.setExpanded(projectKey, false, animated: false)
        controller.setExpanded(projectKey, true, animated: false)

        #expect(!controller.isExpanded(closedWorktree))
        #expect(controller.isExpanded(openWorktree))
        #expect(visibleIds(controller).contains(key(controller.projectNodes[0].children[2].children[0])))
        #expect(!visibleIds(controller).contains(key(controller.projectNodes[0].children[1].children[0])))
    }

    @Test func givenARowClosedBeforeALaunchShouldStayClosedOnTheFirstBuild() throws {
        let suite = "pp-sidebar-ios-launch-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = "/tmp/ios-launch-\(UUID().uuidString)"
        let (controller, _) = try makeController(store: SidebarExpansionStore(defaults: defaults))
        controller.rebuildNodes(projects: [makeProject(root: root, worktreeCount: 1)])
        controller.setExpanded(key(controller.projectNodes[0]), false, animated: false)

        let (relaunched, _) = try makeController(store: SidebarExpansionStore(defaults: defaults))
        relaunched.rebuildNodes(projects: [makeProject(root: root, worktreeCount: 1)])

        #expect(!relaunched.isExpanded(key(relaunched.projectNodes[0])))
    }

    @Test func givenASettledTreeShouldDropRowsThatAreGone() throws {
        let suite = "pp-sidebar-ios-prune-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = "/tmp/ios-prune-\(UUID().uuidString)"
        let goneKey = SidebarNode.rowKey("worktree", "wt-gone", under: SidebarNode.rowKey("checkout", root))
        let store = SidebarExpansionStore(defaults: defaults)
        store.setExpanded(goneKey, isExpanded: false)
        let (controller, _) = try makeController(store: store)

        // Not loaded yet: an empty project is no evidence the row is gone.
        let project = makeProject(root: root, worktreeCount: 0)
        controller.rebuildNodes(projects: [project])
        #expect(store.closedRowKeys == [goneKey])

        project.markWorktreesLoadedForTesting()
        controller.rebuildNodes(projects: [project])
        #expect(store.closedRowKeys.isEmpty)
    }

    @Test func givenASelectionInsideAClosedRowShouldOpenItsAncestorsAndSelectTheRow() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-select-\(UUID().uuidString)", worktreeCount: 1)
        let workspace = Workspace.adopting(agentId: "agent-0", container: .worktree("0"))
        controller.workspacesByProject = [project.projectId: [workspace]]
        controller.rebuildNodes(projects: [project])
        controller.setExpanded(key(controller.projectNodes[0]), false, animated: false)
        var reported: [SidebarSelection?] = []
        controller.onSelectionChanged = { reported.append($0) }

        controller.selectNode(for: .workspace(workspace.id))

        let selected = try #require(controller.outlineView.indexPathsForSelectedItems?.first)
        #expect(visibleIds(controller)[selected.item] == key(controller.projectNodes[0].children[1].children[0]))
        // A programmatic selection is not reported back.
        #expect(reported.isEmpty)

        controller.selectNode(for: .nav(.agents))
        #expect(controller.outlineView.indexPathsForSelectedItems?.isEmpty ?? true)
    }

    @Test func givenARowTappedShouldReportItsSelection() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-tap-\(UUID().uuidString)", worktreeCount: 1)
        controller.rebuildNodes(projects: [project])
        var reported: [SidebarSelection?] = []
        controller.onSelectionChanged = { reported.append($0) }

        // Rows: the project, its main checkout, then the worktree.
        let indexPath = IndexPath(item: 2, section: 0)
        let view = controller.outlineView
        #expect(controller.collectionView(view, shouldSelectItemAt: indexPath))
        view.selectItem(at: indexPath, animated: false, scrollPosition: [])
        controller.collectionView(view, didSelectItemAt: indexPath)

        #expect(reported == [.worktree("0", projectId: project.projectId)])
        // Clicking the selected row again changes nothing.
        #expect(!controller.collectionView(view, shouldSelectItemAt: indexPath))
    }

    @Test func givenArrowKeysShouldMoveTheSelectionAndOpenAndCloseRows() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-keys-\(UUID().uuidString)", worktreeCount: 1)
        let machine = MachineState(machine: Machine(name: "m", sshHost: "m"), appState: nil, registry: nil)
        controller.rebuildNodes(projects: [project], machines: [machine])
        var reported: [SidebarSelection?] = []
        controller.onSelectionChanged = { reported.append($0) }
        let projectKey = key(controller.projectNodes[0])

        #expect(controller.handleArrowKey(.down))
        #expect(reported == [.projectGroup(project.groupKey, checkout: project.projectId)])

        #expect(controller.handleArrowKey(.left))
        #expect(!controller.isExpanded(projectKey))
        #expect(controller.handleArrowKey(.right))
        #expect(controller.isExpanded(projectKey))

        #expect(controller.handleArrowKey(.down))
        #expect(reported.last == .project(project.projectId))
        // The main checkout has no rows under it, so it reads closed, as its chevron does: Left
        // climbs straight to its parent.
        #expect(controller.projectNodes[0].children[0].children.isEmpty)
        #expect(controller.handleArrowKey(.left))
        #expect(reported.last == .projectGroup(project.groupKey, checkout: project.projectId))

        // Down passes the main checkout and the worktree, then skips the COMPUTERS title to
        // reach the machine row.
        #expect(controller.handleArrowKey(.down))
        #expect(controller.handleArrowKey(.down))
        #expect(reported.last == .worktree("0", projectId: project.projectId))
        #expect(controller.handleArrowKey(.down))
        let selected = try #require(controller.outlineView.indexPathsForSelectedItems?.first)
        #expect(visibleIds(controller)[selected.item] == SidebarNode.machineKey(machine.id))
        // The machine selection identifies the launcher’s destination.
        #expect(reported.last == .environment(machine.id))
    }

    @Test func givenReturnOnARowThatIsNotAMachineShouldLeaveTheKeyUnhandled() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-return-\(UUID().uuidString)", worktreeCount: 0)
        controller.rebuildNodes(projects: [project])
        controller.selectNode(for: .projectGroup(project.groupKey, checkout: project.projectId))
        #expect(!controller.toggleSelectedMachineConnection())
    }

    @Test func givenScrolledSidebarShouldPreserveScrollPositionAcrossARebuild() throws {
        let (controller, _) = try makeController()
        let project = makeProject(root: "/tmp/ios-scroll-\(UUID().uuidString)", worktreeCount: 30)
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutIfNeeded()
        controller.outlineView.contentOffset = CGPoint(x: 0, y: 180)
        let starting = controller.outlineView.contentOffset.y

        project.worktrees[3] = makeWorktree("3", branch: "renamed")
        controller.rebuildNodes(projects: [project])

        #expect(controller.outlineView.contentOffset.y == starting)
    }

    // MARK: - Key navigation model

    @Test func givenNoSelectionShouldSelectTheFirstOrLastSelectableRow() {
        let rows: [SidebarKeyNavigation.Row] = [
            .init(isSelectable: false), .init(), .init(parent: 1), .init(isSelectable: false),
        ]
        #expect(SidebarKeyNavigation.command(for: .down, rows: rows, selected: nil) == .select(1))
        #expect(SidebarKeyNavigation.command(for: .up, rows: rows, selected: nil) == .select(2))
        #expect(SidebarKeyNavigation.command(for: .down, rows: rows, selected: 2) == .none)
        #expect(SidebarKeyNavigation.command(for: .up, rows: rows, selected: 1) == .none)
        #expect(SidebarKeyNavigation.command(for: .left, rows: rows, selected: nil) == .none)
    }

    @Test func givenLeftAndRightShouldCloseOpenAndClimbAsTheMacOutlineDoes() {
        let rows: [SidebarKeyNavigation.Row] = [
            .init(isExpandable: true, isExpanded: true), .init(parent: 0, isExpandable: true, isExpanded: false),
        ]
        #expect(SidebarKeyNavigation.command(for: .left, rows: rows, selected: 0) == .collapse(0))
        #expect(SidebarKeyNavigation.command(for: .right, rows: rows, selected: 0) == .none)
        #expect(SidebarKeyNavigation.command(for: .right, rows: rows, selected: 1) == .expand(1))
        #expect(SidebarKeyNavigation.command(for: .left, rows: rows, selected: 1) == .select(0))
    }
}
#endif
