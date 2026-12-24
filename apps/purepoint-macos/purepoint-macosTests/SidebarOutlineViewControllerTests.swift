import AppKit
import Foundation
import Testing

@testable import PurePoint

private struct SidebarTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

@MainActor
private func makeSidebarAgent(id: String) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "")
}

@MainActor
private func makeSidebarWorkspace(agentId: String, in container: WorkspaceContainer) -> Workspace {
    Workspace.adopting(agentId: agentId, container: container)
}

@MainActor
private func makeSidebarWorktree(_ id: String) -> WorktreeModel {
    makeSidebarWorktree(id, branch: "branch-\(id)")
}

@MainActor
private func makeSidebarWorktree(_ id: String, branch: String) -> WorktreeModel {
    WorktreeModel(
        id: id,
        name: id,
        path: "/tmp/wt-\(id)",
        branch: branch,
        status: "active",
        agents: [makeSidebarAgent(id: "agent-\(id)")]
    )
}

@MainActor
private func makeSidebarProject(root: String, worktreeCount: Int) -> ProjectState {
    let project = ProjectState(projectRoot: root, service: SidebarTestWorkspaceService(), registry: nil)
    project.worktrees = (0..<worktreeCount).map { index in
        WorktreeModel(
            id: "wt-\(index)",
            name: "wt-\(index)",
            path: "/tmp/wt-\(index)",
            branch: "branch-\(index)",
            status: "active",
            agents: [makeSidebarAgent(id: "agent-\(index)")]
        )
    }
    return project
}

@Suite(.serialized)
@MainActor
struct SidebarOutlineViewControllerTests {

    /// A store over a private suite, so a test's rows never reach the real defaults.
    private func makeExpansionStore() throws -> (store: SidebarExpansionStore, suite: String) {
        let suite = "pp-sidebar-expansion-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        return (SidebarExpansionStore(defaults: defaults), suite)
    }

    /// A controller whose expansion state lives in a private suite.
    private func makeSidebarController() throws -> (controller: SidebarOutlineViewController, suite: String) {
        let (store, suite) = try makeExpansionStore()
        let controller = SidebarOutlineViewController(expansionStore: store)
        controller.loadViewIfNeeded()
        return (controller, suite)
    }

    /// Every row key in a subtree, so two subtrees can be compared for collisions.
    private func rowKeys(_ node: SidebarNode) -> Set<String> {
        var keys: Set<String> = [node.rowKey]
        for child in node.children {
            keys.formUnion(rowKeys(child))
        }
        return keys
    }

    @Test func givenEmptyProjectShouldShowNoRowsUnderIt() throws {
        let (controller, _) = try makeSidebarController()
        controller.rebuildNodes(projects: [makeSidebarProject(root: "/tmp/empty", worktreeCount: 0)])

        #expect(controller.projectNodes.count == 1)
        #expect(controller.projectNodes[0].children.isEmpty)
    }

    @Test func givenProjectWithWorktreesShouldShowEachWorktreeWithNoMainRow() throws {
        let (controller, _) = try makeSidebarController()
        controller.rebuildNodes(projects: [makeSidebarProject(root: "/tmp/project", worktreeCount: 2)])

        #expect(controller.projectNodes[0].children.map(\.id) == ["wt-0", "wt-1"])
    }

    @Test func givenThisComputerShouldListItByNameAboveTheProjects() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/computer-row", worktreeCount: 0)
        controller.rebuildNodes(projects: [project], localName: "Mac Studio")

        #expect(controller.projectNodes.map(\.id) == [
            SidebarNode.computerID(nil), SidebarNode.projectGroupID(project.groupKey),
        ])
        #expect(controller.projectNodes[0].presentation(isExpanded: true).title == "Mac Studio")
        #expect(controller.projectNodes[0].canAdd)
    }

    @Test func givenHeadingsShouldDrawThemAsRowsThatCannotBeSelected() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/headed-rows", worktreeCount: 0)
        controller.rebuildNodes(projects: [project], localName: "Mac Studio", showsHeadings: true)

        let outline = controller.outlineView
        let rows = (0..<outline.numberOfRows).compactMap { outline.item(atRow: $0) as? SidebarNode }
        #expect(rows.map(\.id) == [
            "section:machines", SidebarNode.computerID(nil), "section:projects", SidebarNode.projectGroupID(project.groupKey),
        ])
        #expect(!controller.outlineView(outline, shouldSelectItem: rows[0]))
        #expect(controller.outlineView(outline, shouldSelectItem: rows[1]))

        // The rail drops them.
        controller.rebuildNodes(projects: [project], localName: "Mac Studio", showsHeadings: false)
        #expect(!controller.projectNodes.contains { $0.isSection })
    }

    @Test func givenWorktreeAddShouldOpenThePaletteForTheClickedRow() throws {
        let (controller, _) = try makeSidebarController()
        let firstProject = makeSidebarProject(root: "/tmp/sidebar-first", worktreeCount: 2)
        let secondProject = makeSidebarProject(root: "/tmp/sidebar-second", worktreeCount: 2)
        secondProject.worktrees[1].parentWorktreeId = "wt-0"
        controller.rebuildNodes(projects: [firstProject, secondProject])
        let node = try #require(controller.projectNodes[1].children.first?.children.first)
        let cell = try #require(
            controller.outlineView(controller.outlineView, viewFor: nil, item: node) as? SidebarMacCell)
        var opens: [(ProjectState, SidebarSelection?, Bool)] = []
        controller.onShowCommandPalette = { opens.append(($0, $1, $2)) }

        let add = try #require(cell.onAdd)
        add()

        #expect(opens.count == 1)
        let (project, selection, includeSwarms) = try #require(opens.first)
        #expect(project === secondProject)
        #expect(selection == .worktree("wt-1", projectId: secondProject.projectId))
        #expect(!includeSwarms)

        controller.selectNode(for: selection)
        #expect((controller.outlineView.item(atRow: controller.outlineView.selectedRow) as? SidebarNode) === node)
    }

    @Test func givenAgentRowAddShouldOpenThePaletteForItsWorkspace() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/sidebar-agent-plus", worktreeCount: 1)
        let workspace = makeSidebarWorkspace(agentId: "agent-wt-0", in: .worktree("wt-0"))
        controller.workspacesByProject = [project.projectId: [workspace]]
        controller.rebuildNodes(projects: [project])
        let node = try #require(controller.projectNodes[0].children.first?.children.first)
        let cell = try #require(
            controller.outlineView(controller.outlineView, viewFor: nil, item: node) as? SidebarMacCell)
        var opens: [SidebarSelection?] = []
        controller.onShowCommandPalette = { scope, selection, includeSwarms in
            #expect(scope === project)
            #expect(!includeSwarms)
            opens.append(selection)
        }

        let add = try #require(cell.onAdd)
        add()

        #expect(opens == [.workspace(workspace.id)])
    }

    @Test func givenScrolledSidebarShouldPreserveScrollPositionAcrossUnchangedRebuild() throws {
        let (controller, _) = try makeSidebarController()
        controller.view.frame = NSRect(x: 0, y: 0, width: 260, height: 160)
        controller.view.layoutSubtreeIfNeeded()

        let project = makeSidebarProject(root: "/tmp/project", worktreeCount: 30)
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()

        let scrollPoint = NSPoint(x: 0, y: 180)
        controller.scrollView.contentView.scroll(to: scrollPoint)
        controller.scrollView.reflectScrolledClipView(controller.scrollView.contentView)
        let startingOffset = controller.scrollView.contentView.bounds.origin.y

        #expect(startingOffset > 0)

        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()

        #expect(controller.scrollView.contentView.bounds.origin.y == startingOffset)
    }

    // MARK: - Row expansion

    @Test func givenARowTheUserClosedShouldStayClosedWhenAnUnrelatedRefreshRebuildsTheTree() throws {
        let (controller, _) = try makeSidebarController()
        let closed = makeSidebarProject(root: "/tmp/sidebar-closed-\(UUID().uuidString)", worktreeCount: 2)
        let unrelated = makeSidebarProject(root: "/tmp/sidebar-unrelated-\(UUID().uuidString)", worktreeCount: 1)
        controller.rebuildNodes(projects: [closed, unrelated])
        controller.outlineView.layoutSubtreeIfNeeded()
        #expect(controller.outlineView.isItemExpanded(controller.projectNodes[0]))

        controller.outlineView.collapseItem(controller.projectNodes[0])

        // An unrelated refresh: another project's worktree is renamed.
        unrelated.worktrees = [makeSidebarWorktree("wt-0", branch: "renamed")]
        controller.rebuildNodes(projects: [closed, unrelated])
        controller.outlineView.layoutSubtreeIfNeeded()

        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0]))
        #expect(controller.outlineView.isItemExpanded(controller.projectNodes[1]))
    }

    @Test func givenARowTheUserClosedShouldKeepItsStateWhenItsParentClosesAndReopens() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/sidebar-parent-\(UUID().uuidString)", worktreeCount: 2)
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()

        let closedWorktree = controller.projectNodes[0].children[0]
        controller.outlineView.collapseItem(closedWorktree)
        controller.outlineView.collapseItem(controller.projectNodes[0])

        // Closing the project must not discard what its rows were doing.
        project.worktrees = [
            makeSidebarWorktree("wt-0", branch: "renamed"), makeSidebarWorktree("wt-1"),
        ]
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()
        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0]))

        controller.outlineView.expandItem(controller.projectNodes[0])
        controller.outlineView.layoutSubtreeIfNeeded()

        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0].children[0]))
        #expect(controller.outlineView.isItemExpanded(controller.projectNodes[0].children[1]))
    }

    @Test func givenANewRowShouldAppearExpandedBesideTheRowsTheUserLeftAlone() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/sidebar-new-row-\(UUID().uuidString)", worktreeCount: 1)
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()
        controller.outlineView.collapseItem(controller.projectNodes[0].children[0])

        project.worktrees.append(makeSidebarWorktree("wt-added"))
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()

        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0].children[0]))
        #expect(controller.outlineView.isItemExpanded(controller.projectNodes[0].children[1]))
    }

    @Test func givenASelectionInsideAClosedRowShouldOpenItsAncestorsAndSelectTheRow() throws {
        let (controller, _) = try makeSidebarController()
        let project = makeSidebarProject(root: "/tmp/sidebar-select-\(UUID().uuidString)", worktreeCount: 1)
        let workspace = makeSidebarWorkspace(agentId: "ag-1", in: .worktree("wt-0"))
        controller.workspacesByProject = [project.projectId: [workspace]]
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()
        controller.outlineView.collapseItem(controller.projectNodes[0])

        controller.selectNode(for: .workspace(workspace.id))
        controller.outlineView.layoutSubtreeIfNeeded()

        let workspaceRow = controller.outlineView.row(
            forItem: try #require(controller.projectNodes[0].children[0].children.first))
        #expect(workspaceRow >= 0)
        #expect(controller.outlineView.selectedRow == workspaceRow)
    }

    @Test func givenAProjectThatHasNotReadItsSnapshotShouldKeepWhatItRecorded() throws {
        let suite = "pp-sidebar-expansion-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = "/tmp/sidebar-snapshot-\(UUID().uuidString)"
        let worktreeKey = SidebarNode.rowKey("worktree", "wt-0", under: SidebarNode.rowKey("checkout", root))
        // A previous launch closed a worktree row under this project.
        let store = SidebarExpansionStore(defaults: defaults)
        store.setExpanded(worktreeKey, isExpanded: false)
        let controller = SidebarOutlineViewController(expansionStore: store)
        controller.loadViewIfNeeded()

        // The relaunch order: the project row is here, but its snapshot has not been read,
        // so its worktrees are not in the tree yet.
        controller.rebuildNodes(projects: [makeSidebarProject(root: root, worktreeCount: 0)])

        // The snapshot lands, and the row the user closed arrives with it. It must still be
        // closed: the rebuild above must not have taken the tree as complete, which is what
        // erased saved rows while a project's rows loaded after the project itself.
        let loaded = makeSidebarProject(root: root, worktreeCount: 1)
        loaded.markWorktreesLoadedForTesting()
        controller.rebuildNodes(projects: [loaded])

        #expect(store.closedRowKeys == [worktreeKey])
        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0].children[0]))
    }

    @Test func givenAProjectThatFinishedLoadingItsRowsUnchangedShouldStillPrune() throws {
        let suite = "pp-sidebar-expansion-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = "/tmp/sidebar-unchanged-\(UUID().uuidString)"
        let goneKey = SidebarNode.rowKey("worktree", "wt-gone", under: SidebarNode.rowKey("checkout", root))
        let store = SidebarExpansionStore(defaults: defaults)
        store.setExpanded(goneKey, isExpanded: false)
        let controller = SidebarOutlineViewController(expansionStore: store)
        controller.loadViewIfNeeded()

        // A project with no worktrees at all: reading its snapshot changes no row, so only the
        // readiness flag differs. The prune still has to happen, or a deleted row's key is
        // kept for as long as nothing else in the sidebar changes.
        let project = makeSidebarProject(root: root, worktreeCount: 0)
        controller.rebuildNodes(projects: [project])
        project.markWorktreesLoadedForTesting()
        controller.rebuildNodes(projects: [project])

        #expect(store.closedRowKeys.isEmpty)
    }

    @Test func givenASettledTreeShouldDropRowsThatAreGone() throws {
        let suite = "pp-sidebar-expansion-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let root = "/tmp/sidebar-read-\(UUID().uuidString)"
        let goneKey = SidebarNode.rowKey("worktree", "wt-gone", under: SidebarNode.rowKey("checkout", root))
        let store = SidebarExpansionStore(defaults: defaults)
        store.setExpanded(goneKey, isExpanded: false)
        let controller = SidebarOutlineViewController(expansionStore: store)
        controller.loadViewIfNeeded()

        // Settled, and the row it recorded is not in the tree: it is a row that no longer
        // exists, so it must not come back closed if that id is ever reused.
        let loaded = makeSidebarProject(root: root, worktreeCount: 1)
        loaded.markWorktreesLoadedForTesting()
        controller.rebuildNodes(projects: [loaded])

        #expect(store.closedRowKeys.isEmpty)
    }

    @Test func givenARowClosedBeforeALaunchShouldStayClosedOnTheFirstBuild() throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let root = "/tmp/sidebar-launch-\(UUID().uuidString)"
        controller.rebuildNodes(projects: [makeSidebarProject(root: root, worktreeCount: 1)])
        controller.outlineView.layoutSubtreeIfNeeded()
        controller.outlineView.collapseItem(controller.projectNodes[0])

        // The next launch reads what the last one recorded.
        let relaunched = SidebarOutlineViewController(
            expansionStore: SidebarExpansionStore(defaults: UserDefaults(suiteName: suite)!))
        relaunched.loadViewIfNeeded()
        relaunched.rebuildNodes(projects: [makeSidebarProject(root: root, worktreeCount: 1)])
        relaunched.outlineView.layoutSubtreeIfNeeded()

        #expect(!relaunched.outlineView.isItemExpanded(relaunched.projectNodes[0]))
    }

    @Test func givenAProjectRootThatSpellsOutAnotherRowsKeyShouldNotShareIt() {
        // A folder literally named after a worktree row under another project: without an
        // escape both rows would answer to the same key, so closing one would close both.
        let worktreeRow = SidebarNode.rowKey("worktree", "wt-abc12345", under: SidebarNode.rowKey("checkout", "/repo"))
        let lookalike = SidebarNode.checkoutRowKey(
            makeSidebarProject(root: "/repo/worktree:wt-abc12345", worktreeCount: 0))
        #expect(lookalike != worktreeRow)
    }

    @Test func givenTheSameRootOnTwoMachinesShouldGiveEveryRowItsOwnKey() {
        // Two machines hosting a checkout at the same root: the same rows, two rows each.
        func checkout() -> SidebarNode {
            let project = ProjectState(
                projectRoot: "/srv/app", service: SidebarTestWorkspaceService(), registry: nil,
                endpoint: .machine(UUID()), host: UnavailableProjectHost())
            project.worktrees = [makeSidebarWorktree("wt-0")]
            let rows = SidebarNode.checkoutNodes(project, workspaces: [])
            return SidebarNode(kind: .addProjectPrompt, rowKey: "scope", children: rows.sessions + rows.worktrees)
        }
        let first = checkout()
        let second = checkout()

        #expect(rowKeys(first).subtracting(["scope"]).isDisjoint(with: rowKeys(second).subtracting(["scope"])))
        #expect(rowKeys(first).count == 2)
    }
}

extension SidebarOutlineViewControllerTests {
    @Test func givenAttentionShouldRefreshCollapsedMachineProjectAndWorktreeRows() throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        controller.view.frame = CGRect(x: 0, y: 0, width: 240, height: 300)
        controller.view.layoutSubtreeIfNeeded()
        let project = ProjectState(
            projectRoot: "/tmp/example", service: SidebarTestWorkspaceService(), registry: nil,
            endpoint: .machine(UUID()), host: UnavailableProjectHost())
        project.worktrees = [makeSidebarWorktree("wt-0")]
        let machine = MachineState(machine: Machine(name: "Lab", meshMemberId: "m-lab"), appState: nil, registry: nil)
        machine.replaceProjectsForTesting([project])
        machine.setStateForTesting(.connected(.running))
        func updateSignal(_ state: String) {
            project.worktrees[0].agents = [sidebarSignalAgent("primary", state: state, now: Date())]
            controller.rebuildNodes(projects: [], machines: [machine])
        }
        controller.workspacesByProject[project.projectId] = [
            Workspace.adopting(agentId: "primary", container: .worktree("wt-0"))
        ]
        updateSignal("question")
        let outline = controller.outlineView
        // The machine's worktree sits under its project, not under the machine (D-H18), below
        // the machine's own row.
        let projectNode = try #require(controller.projectNodes.last)
        let worktreeNode = try #require(projectNode.children.last)
        func cell(_ node: SidebarNode) throws -> NSView {
            let row = outline.row(forItem: node)
            try #require(row >= 0)
            return try #require(outline.view(atColumn: 0, row: row, makeIfNecessary: true))
        }
        let projectCell = try cell(projectNode)
        let worktreeCell = try cell(worktreeNode)
        #expect(projectCell.accessibilityLabel()?.contains("Needs you") == false)
        // Every worktree names its computer.
        #expect(worktreeCell.accessibilityLabel()?.contains("Lab") == true)
        #expect(NSAccessibility.unignoredChildren(from: [projectCell]).first as? NSView === projectCell)
        // The project row is its main checkout: + opens the palette there.
        #expect(projectCell.accessibilityCustomActions()?.map(\.name) == ["Collapse", "Add"])
        #expect(worktreeCell.accessibilityCustomActions()?.map(\.name) == ["Collapse", "Add"])
        outline.collapseItem(worktreeNode)
        #expect(worktreeCell.accessibilityLabel()?.contains("Needs you") == true)
        outline.collapseItem(projectNode)
        #expect(projectCell.accessibilityLabel()?.contains("Needs you") == true)
        #expect(outline.row(forItem: worktreeNode) == -1)
        #expect(controller.projectNodes.last === projectNode)

        updateSignal("working")
        let updatedProject = try #require(controller.projectNodes.last)
        #expect(!outline.isItemExpanded(updatedProject))
        #expect(try cell(updatedProject).accessibilityLabel()?.contains("Needs you") == false)
        outline.expandItem(updatedProject)
        let updatedWorktree = try #require(updatedProject.children.last)
        #expect(!outline.isItemExpanded(updatedWorktree))
        #expect(try cell(updatedWorktree).accessibilityLabel()?.contains("Needs you") == false)
    }
}

// MARK: - Targeted updates (PERF-NAV-5)

extension SidebarOutlineViewControllerTests {
    /// A project with `count` worktrees, each holding one agent's workspace.
    private func signalSidebar(
        _ controller: SidebarOutlineViewController, count: Int, now: Date
    ) -> (project: ProjectState, workspaces: [Workspace]) {
        let project = makeSidebarProject(root: "/tmp/sidebar-targeted-\(UUID().uuidString)", worktreeCount: count)
        for index in 0..<count {
            project.worktrees[index].agents = [sidebarSignalAgent("agent-\(index)", state: "working", now: now)]
        }
        let workspaces = (0..<count).map {
            makeSidebarWorkspace(agentId: "agent-\($0)", in: .worktree("wt-\($0)"))
        }
        controller.workspacesByProject = [project.projectId: workspaces]
        controller.rebuildNodes(projects: [project])
        controller.outlineView.layoutSubtreeIfNeeded()
        return (project, workspaces)
    }

    @Test func givenAWorkspaceSwitchShouldNotReloadTheOutline() throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let (project, workspaces) = signalSidebar(controller, count: 2, now: Date())
        controller.selectNode(for: .workspace(workspaces[0].id))
        let reloads = controller.outlineView.fullReloadCount
        let nodes = controller.projectNodes

        // A switch changes the selection and the registry's active workspace; the sidebar
        // draws neither as content, so the update the switch causes must not reload.
        controller.selectNode(for: .workspace(workspaces[1].id))
        controller.rebuildNodes(projects: [project])

        #expect(controller.outlineView.fullReloadCount == reloads)
        #expect(controller.projectNodes[0] === nodes[0])
        let selected = controller.outlineView.item(atRow: controller.outlineView.selectedRow) as? SidebarNode
        #expect(selected?.id == workspaces[1].id)
    }

    /// The name a workspace row draws.
    private func rowName(_ controller: SidebarOutlineViewController, _ node: SidebarNode) throws -> NSTextField {
        func find(_ view: NSView) -> NSTextField? {
            if let field = view as? NSTextField, field.identifier == SidebarOutlineViewController.workspaceNameLabelId {
                return field
            }
            return view.subviews.lazy.compactMap { find($0) }.first
        }
        let row = controller.outlineView.row(forItem: node)
        try #require(row >= 0)
        return try #require(
            controller.outlineView.view(atColumn: 0, row: row, makeIfNecessary: true).flatMap { find($0) })
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAnAutomaticNameShouldRedrawTheRowEvenWhenItArrivesMidRename() async throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        controller.view.frame = NSRect(x: 0, y: 0, width: 260, height: 300)
        controller.view.layoutSubtreeIfNeeded()
        let (project, _) = signalSidebar(controller, count: 1, now: Date())
        let node = controller.projectNodes[0].children[0].children[0]
        _ = try rowName(controller, node)
        let reloads = controller.outlineView.fullReloadCount
        func arrive(_ title: String) {
            project.worktrees[0].agents = [
                AgentModel(
                    id: "agent-0", name: title, agentType: "claude", status: .running, prompt: "", startedAt: "")
            ]
            controller.rebuildNodes(projects: [project])
        }

        arrive("My login page redirects")
        #expect(try rowName(controller, node).stringValue == "My login page redirects")

        // The title lands while the person is editing the name, who then presses Escape.
        controller.beginRename(node)
        let field = try rowName(controller, node)
        #expect(field.isEditable)
        arrive("Login page redirect loop")
        #expect(try rowName(controller, node) === field)
        _ = controller.control(
            field, textView: NSTextView(), doCommandBy: #selector(NSResponder.cancelOperation(_:)))
        while try rowName(controller, node).stringValue != "Login page redirect loop" {
            try await Task.sleep(for: .milliseconds(5))
        }

        #expect(try !rowName(controller, node).isEditable)
        #expect(controller.outlineView.fullReloadCount == reloads)
    }

    @Test func givenOneAgentsSignalChangeShouldRedrawOnlyItsRowAndKeepScrollAndExpansion() throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        controller.view.frame = NSRect(x: 0, y: 0, width: 260, height: 300)
        controller.view.layoutSubtreeIfNeeded()
        let now = Date()
        let (project, _) = signalSidebar(controller, count: 30, now: now)
        let outline = controller.outlineView
        controller.scrollView.contentView.scroll(to: NSPoint(x: 0, y: 120))
        controller.scrollView.reflectScrolledClipView(controller.scrollView.contentView)
        outline.layoutSubtreeIfNeeded()
        let offset = controller.scrollView.contentView.bounds.origin.y
        #expect(offset > 0)
        let closed = controller.projectNodes[0].children[29]
        outline.collapseItem(closed)

        let visible = outline.rows(in: outline.visibleRect)
        let workspaceRows = (visible.location..<NSMaxRange(visible)).filter {
            (outline.item(atRow: $0) as? SidebarNode)?.workspaceState != nil
        }
        try #require(workspaceRows.count >= 2)
        let changedRow = workspaceRows[0]
        let untouchedRow = workspaceRows[1]
        let changed = try #require(outline.item(atRow: changedRow) as? SidebarNode)
        guard case .workspace(let workspace) = changed.kind,
            let index = project.worktrees.firstIndex(where: { $0.agents.first?.id == workspace.primaryAgentId })
        else {
            Issue.record("expected a workspace row at \(changedRow)")
            return
        }
        let changedCell = try #require(outline.view(atColumn: 0, row: changedRow, makeIfNecessary: false))
        let untouchedCell = try #require(outline.view(atColumn: 0, row: untouchedRow, makeIfNecessary: false))
        #expect(changedCell.accessibilityLabel()?.contains("Working") == true)
        let reloads = outline.fullReloadCount

        project.worktrees[index].agents = [sidebarSignalAgent(workspace.primaryAgentId ?? "", state: "question", now: now)]
        controller.rebuildNodes(projects: [project])
        outline.layoutSubtreeIfNeeded()

        #expect(outline.fullReloadCount == reloads)
        #expect(controller.scrollView.contentView.bounds.origin.y == offset)
        #expect(!outline.isItemExpanded(closed))
        #expect(outline.item(atRow: changedRow) as? SidebarNode === changed)
        // The changed row is redrawn in place; its neighbour is not touched at all.
        #expect(outline.view(atColumn: 0, row: changedRow, makeIfNecessary: false) === changedCell)
        #expect(changedCell.accessibilityLabel()?.contains("Question") == true)
        #expect(outline.view(atColumn: 0, row: untouchedRow, makeIfNecessary: false) === untouchedCell)
    }

    @Test func givenARowAddedShouldReloadTheOutlineAndKeepTheUsersExpansion() throws {
        let (controller, suite) = try makeSidebarController()
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let (project, workspaces) = signalSidebar(controller, count: 2, now: Date())
        controller.outlineView.collapseItem(controller.projectNodes[0].children[0])
        let reloads = controller.outlineView.fullReloadCount

        project.worktrees.append(makeSidebarWorktree("wt-added"))
        controller.workspacesByProject = [project.projectId: workspaces]
        controller.rebuildNodes(projects: [project])

        #expect(controller.outlineView.fullReloadCount == reloads + 1)
        #expect(!controller.outlineView.isItemExpanded(controller.projectNodes[0].children[0]))
        #expect(controller.outlineView.isItemExpanded(controller.projectNodes[0].children[1]))
    }

    // MARK: - A machine's menu

    /// The menu AppKit shows for studio's row, and the controller it belongs to.
    private func studioMenu(admin: Bool) throws -> (controller: SidebarOutlineViewController, menu: NSMenu) {
        let (controller, _) = try makeSidebarController()
        let studio = MachineState(
            machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil,
            snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        controller.meshRoster = {
            MeshRoster(
                thisMember: "m-me",
                members: [
                    .init(id: "m-me", kind: "computer", name: "zeta", admin: admin),
                    .init(id: "m-studio", kind: "computer", name: "studio", admin: false),
                ],
                revoked: [])
        }
        controller.rebuildNodes(projects: [], machines: [studio], localName: "zeta")
        let outline = controller.outlineView
        let row = try #require((0..<outline.numberOfRows).first {
            (outline.item(atRow: $0) as? SidebarNode)?.id == SidebarNode.computerID(studio.machine.id)
        })
        outline.selectRowIndexes([row], byExtendingSelection: false)
        let menu = try #require(outline.menu)
        // As AppKit does before it shows it.
        controller.menuNeedsUpdate(menu)
        menu.update()
        return (controller, menu)
    }

    @Test func givenAnAdminAMachinesMenuShouldRenameAndRemoveItsMember() throws {
        let (controller, menu) = try studioMenu(admin: true)
        var chosen: [String] = []
        controller.onRenameMachine = { chosen.append("rename \($0)") }
        controller.onRemoveMachine = { chosen.append("remove \($0)") }
        for title in ["Rename\u{2026}", "Remove from mesh\u{2026}"] {
            let index = menu.indexOfItem(withTitle: title)
            try #require(index >= 0)
            #expect(menu.item(at: index)?.isEnabled == true)
            menu.performActionForItem(at: index)
        }
        #expect(chosen == ["rename m-studio", "remove m-studio"])
    }

    @Test func givenNoAdminAMachinesMenuShouldStayDisabledOnceAppKitUpdatesIt() throws {
        let (controller, menu) = try studioMenu(admin: false)
        for title in ["Rename\u{2026}", "Remove from mesh\u{2026}"] {
            let item = try #require(menu.item(withTitle: title))
            #expect(!item.isEnabled)
            #expect(item.toolTip == MeshGrants.Text.notAdminMachine)
        }
        withExtendedLifetime(controller) {}
    }
}
