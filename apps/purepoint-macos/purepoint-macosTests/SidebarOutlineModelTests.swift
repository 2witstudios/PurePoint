import Foundation
import Testing

@testable import PurePoint

// The sidebar's shared model: the tree, expansion and selection both the Mac outline and its
// iPad twin draw. Runs in both test targets.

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

@Suite(.serialized)
@MainActor
struct SidebarOutlineModelTests {

    // MARK: - Tree

    @Test func givenAMachineAndNoProjectsShouldShowItAndAddProject() {
        let machine = MachineState(machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil)
        let nodes = SidebarTree.build(projects: [], machines: [machine], workspacesByProject: [:])

        #expect(nodes.map(\.id) == [SidebarNode.computerID(machine.id), "add-project"])
        #expect(SidebarTree.isSelectable(nodes[0]))
        #expect(!SidebarTree.isSelectable(nodes[1]))
    }

    @Test func givenAProjectShouldHoldItsWorktreesWithNoRowForItsMainCheckout() {
        let project = makeProject(root: "/tmp/p", worktreeCount: 1)
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:])
        #expect(nodes.map(\.id) == [SidebarNode.projectGroupID(project.groupKey)])
        #expect(nodes[0].children.map(\.id) == ["wt-0"])
    }

    @Test func givenAChangedWorktreeParentShouldRebuildTheOutlineAndKeepItsRowKey() throws {
        let project = makeProject(root: "/tmp/sidebar-nested", worktreeCount: 4)
        let workspace = Workspace.adopting(agentId: "agent-2", container: .worktree("wt-2"))
        let scopedWorkspaces = [project.projectId: [workspace]]
        let oldRender = SidebarRenderState.make(
            projects: [project], machines: [], workspacesByProject: scopedWorkspaces)
        let oldChild = SidebarNode.checkoutNodes(project, workspaces: [workspace]).worktrees[2]
        project.worktrees[1].parentWorktreeId = "wt-0"
        project.worktrees[2].parentWorktreeId = "wt-1"
        let newRender = SidebarRenderState.make(
            projects: [project], machines: [], workspacesByProject: scopedWorkspaces)
        let rows = SidebarNode.checkoutNodes(project, workspaces: [workspace])
        let child = try #require(rows.worktrees.first?.children.first?.children.first)

        #expect(newRender != oldRender)
        #expect(rows.worktrees.map(\.id) == ["wt-0", "wt-3"])
        #expect(child.id == "wt-2")
        #expect(child.rowKey == oldChild.rowKey)
        #expect(child.children.map(\.id) == [workspace.id])
    }

    @Test func givenAClosedRowShouldNotOpenItsChildrenButShouldKeepTheirClosedState() {
        let project = makeProject(root: "/tmp/expansion", worktreeCount: 2)
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:])
        let projectKey = nodes[0].rowKey
        let closedChild = nodes[0].children[0].rowKey

        let closedParent = SidebarTree.expansion(nodes, closedRowKeys: [projectKey, closedChild])
        #expect(closedParent.open.isEmpty)
        #expect(closedParent.closed == [projectKey, closedChild])

        let openParent = SidebarTree.expansion(nodes, closedRowKeys: [closedChild, "gone"])
        #expect(openParent.open.map(\.rowKey) == [projectKey, nodes[0].children[1].rowKey])
        #expect(openParent.closed == [closedChild])
    }

    @Test func givenAProjectThatHasNotLoadedShouldNotCountAsSettled() {
        let project = makeProject(root: "/tmp/settled", worktreeCount: 0)
        let nodes = { SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:]) }
        #expect(!SidebarTree.isSettled(nodes()))
        project.markWorktreesLoadedForTesting()
        #expect(SidebarTree.isSettled(nodes()))
    }

    @Test func givenComputersShouldListEachByNameAboveTheProjectsHoldingItsRootSessions() throws {
        let home = makeProject(root: "/tmp/home-here", worktreeCount: 0)
        let here = Workspace.adopting(agentId: "home-here", container: .projectRoot)
        let studio = MachineState(machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil)
        let project = makeProject(root: "/tmp/app", worktreeCount: 0)
        let nodes = SidebarTree.build(
            projects: [project], machines: [studio], workspacesByProject: [home.projectId: [here]],
            localName: "Mac Studio", localHome: home)
        #expect(nodes.map(\.id) == [
            SidebarNode.computerID(nil), SidebarNode.computerID(studio.id), SidebarNode.projectGroupID(project.groupKey),
        ])
        let computer = nodes[0].presentation(isExpanded: true)
        #expect(computer.title == "Mac Studio")
        // Each computer in its own color, by its name's place among them: Mac Studio, then studio.
        #expect(computer.glyph == .computer(hue: 0))
        #expect(nodes[1].presentation(isExpanded: true).glyph == .computer(hue: 1))
        #expect(computer.badge == nil)
        // Its root sessions sit under it, without a badge: the row names the computer.
        #expect(nodes[0].children.map(\.id) == [here.id])
        #expect(nodes[0].children[0].presentation(isExpanded: true).badge == nil)
        #expect(SidebarTree.selection(for: nodes[1]) == .environment(studio.id))
        #expect(SidebarTree.matches(nodes[1], selection: .environment(studio.id)))
        #expect(SidebarTree.allProjects(in: nodes).contains { $0 === home })
        #if os(macOS)
        #expect(nodes[0].canAdd)
        #endif
    }

    @Test func givenNoLocalComputerShouldListOnlyTheOthers() {
        let studio = MachineState(machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil)
        let nodes = SidebarTree.build(projects: [], machines: [studio], workspacesByProject: [:])
        #expect(nodes.map(\.id) == [SidebarNode.computerID(studio.id), "add-project"])
    }

    @Test func givenHeadingsShouldHeadTheMachinesAndTheProjects() throws {
        let studio = MachineState(machine: Machine(name: "studio", meshMemberId: "m-studio"), appState: nil, registry: nil)
        let project = makeProject(root: "/tmp/headed", worktreeCount: 0)
        let nodes = SidebarTree.build(
            projects: [project], machines: [studio], workspacesByProject: [:], localName: "Mac", showsHeadings: true)

        #expect(nodes.map(\.id) == [
            "section:machines", SidebarNode.computerID(nil), SidebarNode.computerID(studio.id),
            "section:projects", SidebarNode.projectGroupID(project.groupKey),
        ])
        let heading = nodes[0].presentation(isExpanded: true)
        #expect(heading.title == "MACHINES")
        #expect(heading.isHeading)
        #expect(heading.glyph == nil)
        #expect(heading.accessibilityLabel == "Machines")
        // Nothing to select, open, add to or right-click.
        for node in nodes where node.isSection {
            #expect(!SidebarTree.isSelectable(node))
            #expect(SidebarTree.selection(for: node) == nil)
            #expect(!node.isExpandable)
            #expect(!node.canAdd)
            #expect(SidebarMenus.contextMenu(for: node).isEmpty)
        }
        // A heading never holds the sidebar back from settling (the project here has not loaded yet).
        #expect(SidebarTree.isSettled(nodes.filter { $0.isSection }))
    }

    @Test func givenOneComputerAndNoProjectsShouldStillShowBothHeadings() {
        // A new user: this computer alone, nothing added yet.
        let nodes = SidebarTree.build(projects: [], machines: [], workspacesByProject: [:], localName: "Mac", showsHeadings: true)
        #expect(nodes.map(\.id) == ["section:machines", SidebarNode.computerID(nil), "section:projects", "add-project"])
    }

    @Test func givenTheRailShouldShowNoHeadings() {
        let nodes = SidebarTree.build(projects: [], machines: [], workspacesByProject: [:], localName: "Mac")
        #expect(!nodes.contains { $0.isSection })
    }

    @Test func givenNoComputerRowsShouldShowNoMachinesHeading() {
        // The iPad names no computer of its own; with none connected there is nothing to head.
        let project = makeProject(root: "/tmp/headless", worktreeCount: 0)
        let nodes = SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:], showsHeadings: true)
        #expect(nodes.map(\.id) == ["section:projects", SidebarNode.projectGroupID(project.groupKey)])
    }

    @Test func givenHeadingsShouldDropProjectsOnlyAmongTheProjects() {
        let a = makeProject(root: "/tmp/drop-a", worktreeCount: 0)
        let b = makeProject(root: "/tmp/drop-b", worktreeCount: 0)
        let roots = SidebarTree.build(
            projects: [a, b], machines: [], workspacesByProject: [:], localName: "Mac", showsHeadings: true)
        // Machines, Mac, Projects, a, b.
        #expect(SidebarTree.projectDrop(groupId: b.groupKey, parent: nil, childIndex: 3, roots: roots)?.before == a.groupKey)
        #expect(SidebarTree.projectDrop(groupId: a.groupKey, parent: nil, childIndex: 5, roots: roots).map { $0.before == nil } == true)
        // Above the Projects heading is not among the projects.
        #expect(SidebarTree.projectDrop(groupId: b.groupKey, parent: nil, childIndex: 2, roots: roots) == nil)
        #expect(SidebarTree.projectDrop(groupId: b.groupKey, parent: nil, childIndex: 0, roots: roots) == nil)
    }

    @Test func givenARowShouldReportTheSelectionTheMacReports() {
        let project = makeProject(root: "/tmp/select", worktreeCount: 1)
        let workspace = Workspace.adopting(agentId: "agent-0", container: .worktree("wt-0"))
        let machine = MachineState(machine: Machine(name: "m", meshMemberId: "m-m"), appState: nil, registry: nil)
        let nodes = SidebarTree.build(
            projects: [project], machines: [machine], workspacesByProject: [project.projectId: [workspace]])
        let group = nodes[1]
        let worktree = group.children[0]

        #expect(SidebarTree.selection(for: group) == .projectGroup(project.groupKey, checkout: project.projectId))
        #expect(SidebarTree.matches(group, selection: .projectGroup(project.groupKey, checkout: project.projectId)))
        // The project row is its main checkout: a checkout's selection lands on it.
        #expect(SidebarTree.matches(group, selection: .project(project.projectId)))
        #expect(SidebarTree.selection(for: worktree) == .worktree("wt-0", projectId: project.projectId))
        #expect(SidebarTree.selection(for: worktree.children[0]) == .workspace(workspace.id))
        #expect(nodes.count == 2)
        #expect(SidebarTree.targetId(for: .environment(machine.id)) == SidebarNode.computerID(machine.id))
        #expect(SidebarTree.targetId(for: nil) == nil)
        #expect(SidebarTree.ancestors(where: { $0.id == workspace.id }, in: nodes).map(\.id)
            == [SidebarNode.projectGroupID(project.groupKey), "wt-0"])
        #expect(SidebarTree.worktreeNode(id: "wt-0", in: nodes) === worktree)
    }
}

extension SidebarOutlineModelTests {
    @Test(arguments: [
        ("Working", SidebarRenderState.WorkspaceRenderState.ProcessState.running, SidebarGlyph.working, nil, "Working"),
        ("Permission", .running, .attention, "Permission", "Permission"),
        ("Question", .running, .attention, "Question", "Question"),
        ("Error", .running, .error, "Error", "Error"),
        ("Finished", .running, .finished, nil, "Finished"),
        ("Idle", .running, .idle, nil, "Idle"),
        ("Suspended", .running, .suspended, nil, "Suspended"),
        ("Stopped", .running, .stopped, nil, "Stopped"),
        ("Unknown", .running, .running, nil, "Running"),
        ("Unknown", .broken, .error, nil, "Broken"),
        ("Unknown", .files, .document, nil, "Files"),
    ] as [(String, SidebarRenderState.WorkspaceRenderState.ProcessState, SidebarGlyph, String?, String)])
    func givenWorkspaceStatesShouldChooseOneGlyphAndReserveWordsForAttention(
        signal: String, process: SidebarRenderState.WorkspaceRenderState.ProcessState, glyph: SidebarGlyph, note: String?, spoken: String
    ) {
        let state = SidebarRenderState.WorkspaceRenderState(
            id: "sample", title: "Sample", paneCount: 1, tabCount: 1, process: process,
            signal: process == .files ? nil : .init(label: signal, eventID: nil, needsAttention: note != nil, detail: "Details"))
        #expect(state.glyph == glyph)
        #expect(state.attentionNote?.text == note)
        #expect(state.description == (process == .files ? "Sample, Files" : "Sample, \(spoken), Details"))
    }

    @Test func givenAnAgentIDBeforeItsManifestEntryShouldShowStatusUnavailableUntilItResolves() {
        let project = makeProject(root: "/tmp/sample", worktreeCount: 1)
        let workspace = Workspace.adopting(agentId: "new-agent", container: .worktree("wt-0"))
        let pending = SidebarRenderState.workspace(workspace, in: project)
        #expect(pending.process == .unresolved)
        #expect(pending.glyph == .unresolved)
        #expect(pending.description == "new-agent, Status unavailable")

        project.worktrees[0].agents.append(makeAgent("new-agent"))
        let running = SidebarRenderState.workspace(workspace, in: project)
        #expect(running.glyph == .running)
        #expect(running.description == "new-agent, Running")
    }

    /// An agent whose command exited 0 is done, not broken; one that
    /// failed says its exit code, and one that ended with none is broken.
    @Test func givenAnEndedAgentShouldShowDoneForExitZeroAndFailedWithItsCodeOtherwise() {
        let project = makeProject(root: "/tmp/sample", worktreeCount: 1)
        let workspace = Workspace.adopting(agentId: "job", container: .worktree("wt-0"))
        var job = AgentModel(id: "job", name: "job", agentType: "terminal", status: .broken, prompt: "", startedAt: "")
        for (code, glyph, spoken) in [
            (0, SidebarGlyph.finished, "Done"), (2, .error, "Failed (exit 2)"), (nil, .error, "Broken"),
        ] as [(Int?, SidebarGlyph, String)] {
            job.exitCode = code
            project.worktrees[0].agents = [job]
            let row = SidebarRenderState.workspace(workspace, in: project)
            #expect(row.glyph == glyph)
            #expect(row.description == "job, \(spoken)")
        }
        // Done only when every agent has ended with 0: with one still working, the row shows
        // that one's status, whichever pane holds it. A failed one still wins.
        let now = Date()
        for (code, endedFirst, glyph, spoken) in [
            (0, true, SidebarGlyph.working, "Working"), (0, false, .working, "Working"),
            (2, true, .error, "Failed (exit 2)"), (2, false, .error, "Failed (exit 2)"),
        ] as [(Int?, Bool, SidebarGlyph, String)] {
            let (first, second) = endedFirst ? ("job", "live") : ("live", "job")
            var split = Workspace.adopting(agentId: first, container: .worktree("wt-0"))
            _ = split.split(leafId: 0, axis: .horizontal, content: .agent(second))
            job.exitCode = code
            project.worktrees[0].agents = [job, sidebarSignalAgent("live", state: "working", now: now)]
            let row = SidebarRenderState.workspace(split, in: project, now: now)
            #expect(row.glyph == glyph)
            #expect(row.description.hasPrefix("\(first), \(spoken)"))
            #expect(row.description.hasSuffix(", 2 panes"))
        }
    }

    @Test func givenMultiplePanesShouldShowTheHighestPriorityAttentionAndKeepTheFirstNameAndCounts() throws {
        let now = Date()
        let project = makeProject(root: "/tmp/sample", worktreeCount: 1)
        var workspace = Workspace.adopting(agentId: "primary", container: .worktree("wt-0"))
        let newLeaf = workspace.split(leafId: 0, axis: .horizontal, content: .agent("secondary"))
        let leaf = try #require(newLeaf)
        _ = workspace.newTab(leafId: leaf, content: .file(path: "/tmp/example.txt"))
        for (first, second, expected) in [
            ("working", "question", "Question"),
            ("question", "permission", "Permission"),
            ("error", "question", "Question"),
            ("broken", "error", "Error"),
            ("working", "broken", "Broken"),
            ("working", "working", "Working"),
        ] {
            project.worktrees[0].agents = [
                sidebarSignalAgent("primary", state: first, now: now),
                sidebarSignalAgent("secondary", state: second, now: now),
            ]
            let row = SidebarRenderState.workspace(workspace, in: project, now: now)
            #expect(row.title == "primary")
            #expect(row.paneCount == 2)
            #expect(row.tabCount == 3)
            #expect(row.description.hasPrefix("primary, \(expected)"))
            if second == "permission" || second == "question" {
                #expect(row.description.contains("\(second) secondary-request"))
            }
        }
    }

    @Test func givenProjectsAndBranchesShouldKeepFullBranchAndUsePrimaryText() {
        #expect(SidebarRowPresentation.displayBranch("pu/sample") == "sample")
        #expect(SidebarRowPresentation.displayBranch("release/1.4") == "release/1.4")
        #expect(SidebarRowPresentation.displayBranch("topic/pu/sample") == "topic/pu/sample")

        let quiet = SidebarTree.build(
            projects: [makeProject(root: "/tmp/quiet", worktreeCount: 0)], machines: [], workspacesByProject: [:])[0]
        let populated = SidebarTree.build(
            projects: [makeProject(root: "/tmp/populated", worktreeCount: 1)], machines: [], workspacesByProject: [:])[0]
        #expect(quiet.presentation(isExpanded: false).nameTone == .primary)
        #expect(!quiet.presentation(isExpanded: false).nameIsMedium)
        #expect(populated.presentation(isExpanded: true).nameTone == .primary)
        #expect(populated.presentation(isExpanded: true).nameIsMedium)

        let worktree = WorktreeModel(id: "wt-1", name: "sample", path: "/tmp/sample", branch: "pu/sample",
                                     status: "active", agents: [])
        let worktreeNode = SidebarNode(kind: .worktree(worktree), rowKey: "sample")
        let row = worktreeNode.presentation(isExpanded: false)
        #expect(row.title == "sample")
        #expect(row.nameTone == .primary)
        #expect(row.tooltip == "pu/sample")
        #expect(row.accessibilityLabel == "pu/sample")
    }

    @Test func givenAttentionUnderAProjectShouldShowItOnlyOnTheVisibleClosedAncestor() throws {
        let now = Date()
        let project = makeProject(root: "/tmp/sample", worktreeCount: 1)
        let workspace = Workspace.adopting(agentId: "primary", container: .worktree("wt-0"))
        for state in ["permission", "working"] {
            project.worktrees[0].agents = [sidebarSignalAgent("primary", state: state, now: now)]
            let root = try #require(SidebarTree.build(
                projects: [project], machines: [], workspacesByProject: [project.projectId: [workspace]], now: now).first)
            let worktree = try #require(root.children.last)
            for node in [root, worktree] {
                let collapsed = node.presentation(isExpanded: false)
                #expect(collapsed.notes.contains(.needsYou) == (state == "permission"))
                #expect(collapsed.accessibilityLabel.contains("Needs you") == (state == "permission"))
                #expect(!node.presentation(isExpanded: true).notes.contains(.needsYou))
            }
            #expect(worktree.presentation(isExpanded: false).notes.contains(.init(text: "1", tone: .quiet)))
            #expect(worktree.presentation(isExpanded: true).notes.isEmpty)
        }
    }

    // MARK: - Tree changes (PERF-NAV-5)

    /// One worktree per state, each with one agent's workspace, whose signals were received at
    /// `now`, as the sidebar draws them at `drawnAt` (default `now`).
    private func signalTree(
        _ project: ProjectState, states: [String], now: Date, drawnAt: Date? = nil, names: [String]? = nil
    ) -> (rows: [SidebarRowSnapshot], workspaceKeys: [String]) {
        project.worktrees = states.indices.map { index in
            var agent = sidebarSignalAgent("agent-\(index)", state: states[index], now: now)
            if let names {
                agent = AgentModel(
                    id: agent.id, name: names[index], agentType: agent.agentType, status: agent.status,
                    prompt: "", startedAt: "", signal: agent.signal)
            }
            return WorktreeModel(
                id: "wt-\(index)", name: "wt-\(index)", path: "/tmp/wt-\(index)", branch: "branch-\(index)",
                status: "active", agents: [agent])
        }
        let workspaces = states.indices.map {
            Workspace.adopting(agentId: "agent-\($0)", container: .worktree("wt-\($0)"))
        }
        let nodes = SidebarTree.build(
            projects: [project], machines: [], workspacesByProject: [project.projectId: workspaces],
            now: drawnAt ?? now)
        // Each worktree holds one workspace.
        let keys = nodes[0].children.map { $0.children[0].rowKey }
        return (SidebarTree.rowSnapshots(nodes), keys)
    }

    @Test func givenAnUnchangedTreeShouldReportNoChange() {
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-diff-same", worktreeCount: 0)
        let before = signalTree(project, states: ["working", "idle"], now: now).rows
        let after = signalTree(project, states: ["working", "idle"], now: now).rows
        #expect(SidebarTree.change(from: before, to: after) == .unchanged)
    }

    @Test func givenOneAgentsSignalChangeShouldReloadOnlyItsRow() {
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-diff-signal", worktreeCount: 0)
        let before = signalTree(project, states: ["working", "idle"], now: now)
        let after = signalTree(project, states: ["idle", "idle"], now: now)
        #expect(SidebarTree.change(from: before.rows, to: after.rows) == .rows([after.workspaceKeys[0]]))
    }

    @Test func givenOneAgentsLabelChangeShouldReloadOnlyItsRow() {
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-diff-label", worktreeCount: 0)
        let before = signalTree(project, states: ["idle", "idle"], now: now, names: ["first", "second"])
        let after = signalTree(project, states: ["idle", "idle"], now: now, names: ["first", "renamed"])
        #expect(SidebarTree.change(from: before.rows, to: after.rows) == .rows([after.workspaceKeys[1]]))
    }

    @Test func givenAttentionShouldAlsoReloadTheRowsThatShowNeedsYouWhenClosed() {
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-diff-attention", worktreeCount: 0)
        let before = signalTree(project, states: ["idle", "idle"], now: now)
        let after = signalTree(project, states: ["permission", "idle"], now: now)
        let projectKey = SidebarNode.projectGroupRowKey(project.groupKey)
        let worktreeKey = SidebarNode.rowKey("worktree", "wt-0", under: SidebarNode.checkoutRowKey(project))
        #expect(SidebarTree.change(from: before.rows, to: after.rows)
            == .rows([projectKey, worktreeKey, after.workspaceKeys[0]]))
    }

    @Test func givenARowAddedOrRemovedShouldReportAStructureChange() {
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-diff-structure", worktreeCount: 0)
        let two = signalTree(project, states: ["idle", "idle"], now: now).rows
        let three = signalTree(project, states: ["idle", "idle", "idle"], now: now).rows
        #expect(SidebarTree.change(from: two, to: three) == .structure)
        #expect(SidebarTree.change(from: three, to: two) == .structure)
        #expect(SidebarTree.change(from: [], to: two) == .structure)
    }

    @Test func givenAWorktreeMovedUnderAnotherShouldReportAStructureChange() {
        // Same rows, same keys, different nesting.
        let project = makeProject(root: "/tmp/sidebar-diff-nesting", worktreeCount: 2)
        let flat = SidebarTree.rowSnapshots(SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:]))
        project.worktrees[1].parentWorktreeId = "wt-0"
        let nested = SidebarTree.rowSnapshots(SidebarTree.build(projects: [project], machines: [], workspacesByProject: [:]))
        #expect(SidebarTree.change(from: flat, to: nested) == .structure)
    }

    // MARK: - Signal clock (PERF-NAV-5)

    @Test func givenNoSignalBecomingStaleShouldNotAdvanceTheClock() {
        let now = Date()
        let signal = sidebarSignalAgent("primary", state: "working", now: now).signal!
        // Received a second before `now`, expires a minute after it.
        #expect(!AgentSignalClock.crossesDeadline([signal], after: now, upTo: now.addingTimeInterval(1)))
        #expect(!AgentSignalClock.crossesDeadline([], after: now, upTo: now.addingTimeInterval(1)))
    }

    @Test func givenASignalThatExpiresWithinTheTickShouldAdvanceTheClock() {
        let now = Date()
        let signal = sidebarSignalAgent("primary", state: "working", now: now).signal!
        let expiry = now.addingTimeInterval(60)
        #expect(AgentSignalClock.crossesDeadline(
            [signal], after: expiry.addingTimeInterval(-1), upTo: expiry.addingTimeInterval(0.5)))
        #expect(!AgentSignalClock.crossesDeadline(
            [signal], after: expiry.addingTimeInterval(0.5), upTo: expiry.addingTimeInterval(1.5)))
    }

    @Test func givenASignalThatBecomesCurrentWithinTheTickShouldAdvanceTheClock() {
        let now = Date()
        let signal = sidebarSignalAgent("primary", state: "working", now: now).signal!
        let received = now.addingTimeInterval(-1)
        #expect(AgentSignalClock.crossesDeadline(
            [signal], after: received.addingTimeInterval(-0.5), upTo: received.addingTimeInterval(0.5)))
    }

    @Test func givenTheClockAdvancesOnlyAtADeadlineShouldShowTheSameRowsAsAClockThatTicksEverySecond() {
        // Between deadlines the rows drawn at any instant match the rows drawn at the last
        // deadline, so skipping those ticks changes nothing on screen.
        let now = Date()
        let project = makeProject(root: "/tmp/sidebar-clock", worktreeCount: 0)
        let atStart = signalTree(project, states: ["working", "idle"], now: now).rows
        let later = signalTree(project, states: ["working", "idle"], now: now, drawnAt: now.addingTimeInterval(30)).rows
        #expect(SidebarTree.change(from: atStart, to: later) == .unchanged)
        let stale = signalTree(project, states: ["working", "idle"], now: now, drawnAt: now.addingTimeInterval(61)).rows
        #expect(SidebarTree.change(from: atStart, to: stale) != .unchanged)
    }
}

func sidebarSignalAgent(_ id: String, state: String, now: Date) -> AgentModel {
    let ms = Int64(now.timeIntervalSince1970 * 1000)
    let pending: [AgentSignalSnapshot.Attention] =
        state == "permission" || state == "question"
        ? [.init(request_id: id + "-request", kind: state, event_id: "request", turn_id: nil,
                 confidence: "authoritative", actionability: nil)] : []
    let signal = AgentSignalSnapshot(
        schema_version: 1,
        identity: .init(agent_id: id, worktree_id: nil, launch_id: "sample-launch", generation: 0, native_session_id: "sample-session"),
        activity: state == "working" ? state : "idle", pending_attention: pending,
        outcome: state == "error" ? .init(kind: "errored", event_id: "error", turn_id: nil, confidence: "authoritative") : nil,
        observation: .init(state: "current", last_received_at_ms: ms - 1_000, expires_at_ms: ms + 60_000), evidence: nil)
    return AgentModel(
        id: id, name: id, agentType: "claude", status: state == "broken" ? .broken : .running, prompt: "", startedAt: "", signal: signal)
}

extension SidebarTree {
    /// `project`'s row as the sidebar draws it: its project row, of which it is the one checkout.
    @MainActor
    static func projectRow(_ project: ProjectState, on location: CheckoutLocation = .local(name: "Mac")) -> SidebarNode {
        let group = ProjectGrouping.groups([ProjectCheckout(project: project, location: location)])[0]
        return projectGroupNode(group, workspacesByProject: [:])
    }
}

extension [SidebarNode] {
    /// The project rows among the top-level rows, below the computers.
    var projectRows: [SidebarNode] { filter { if case .projectGroup = $0.kind { true } else { false } } }
    /// The computer rows among the top-level rows.
    var computerRows: [SidebarNode] { filter { if case .computer = $0.kind { true } else { false } } }
}
