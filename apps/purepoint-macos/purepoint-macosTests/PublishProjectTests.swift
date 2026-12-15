import Foundation
import Testing

@testable import PurePoint

// Publishing a project with no remote (MESH-PROJ.3, contract C4): the wire, the menu, the
// sheet's model, and the project row keeping its order, expansion and selection when the
// checkout's project ID changes from `l-` to `p-`. Pure model: runs in both targets. The
// fixtures are the same on Windows (`publishProject.test.ts`).

private struct PublishTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private let requestFixture =
    #"{"type":"publish_project","project_root":"/Users/me/notes","remote_url":"git@github.com:me/notes.git","push":true}"#
private let resultFixture =
    #"{"type":"publish_project_result","project_root":"/Users/me/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"},"pushed_branch":"main"}"#

private let publishedId = "p-abcdefghijklmnop"
private let localOnlyId = "l-qrstuvwxyzabcdef"
private let unpublished = ProjectIdentity(projectId: localOnlyId, currentBranch: "main", head: "0123456")
private let published = ProjectIdentity(
    projectId: publishedId, remoteKey: "github.com/me/notes", remoteURL: "git@github.com:me/notes.git",
    defaultBranch: "main", currentBranch: "main", head: "0123456789abcdef0123456789abcdef01234567")

@MainActor
private func checkout(_ root: String, machine: UUID? = nil, identity: ProjectIdentity?) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: PublishTestWorkspaceService(), registry: nil,
        endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    project.applyIdentity(identity)
    return project
}

@MainActor
private func machine(
    _ name: String, state: MachineConnectionState = .connected(.running), projects: [ProjectState]
) -> MachineState {
    let machine = MachineState(
        machine: Machine(name: name, sshHost: name), appState: nil, registry: nil,
        snapshots: MachineCheckoutSnapshotStore(defaults: nil))
    machine.replaceProjectsForTesting(projects)
    machine.setStateForTesting(state)
    return machine
}

/// A JSON document as a comparable value, so key order does not matter.
private func json(_ text: String) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: Data(text.utf8)) as? NSDictionary)
}

private func json(_ data: Data) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: data) as? NSDictionary)
}

private func titles(_ entries: [SidebarMenuEntry]) -> [String: Bool] {
    var result: [String: Bool] = [:]
    for case .action(let title, _, let isEnabled, _) in entries { result[title] = isEnabled }
    return result
}

@Suite(.serialized)
@MainActor
struct PublishProjectTests {
    /// An app whose order is saved in its own suite, with `projects` as its Local checkouts.
    private func app(
        _ projects: [ProjectState], machines: [MachineState] = [], order: [String] = [], suite: String
    ) throws -> AppState {
        let defaults = try #require(UserDefaults(suiteName: suite))
        defaults.set(order, forKey: ProjectGroupOrderStore.storageKey)
        let app = AppState(
            service: PublishTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false,
            projectGroupOrder: ProjectGroupOrderStore(defaults: defaults))
        for project in projects { project.appState = app }
        for machine in machines {
            for project in machine.projects { project.appState = app }
        }
        app.projects = projects
        app.machines = machines
        return app
    }

    // MARK: - Wire (C4)

    @Test func givenTheFormWithPushOnShouldEncodeTheC4RequestFixture() throws {
        let model = PublishProjectModel(
            projectName: "notes", root: "/Users/me/notes", computerName: "Mac", currentBranch: "main")
        model.remoteURL = "  git@github.com:me/notes.git \n"
        let encoded = try JSONEncoder().encode(model.request)
        #expect(try json(encoded) == json(requestFixture))
    }

    @Test func givenANamedRemoteShouldSendItsNameAndOmitTheDefault() throws {
        let named = DaemonRequest.publishProject(
            projectRoot: "/r", remoteUrl: "u", remoteName: "upstream", push: false)
        #expect(try json(JSONEncoder().encode(named))["remote_name"] as? String == "upstream")
        let model = PublishProjectModel(projectName: "r", root: "/r", computerName: "Mac", currentBranch: nil)
        model.remoteURL = "u"
        model.remoteName = "origin"
        #expect(model.requestedRemoteName == nil)
        model.remoteName = "  "
        #expect(model.requestedRemoteName == nil)
        #expect(try json(JSONEncoder().encode(model.request))["remote_name"] == nil)
    }

    @Test func givenTheC4ResultFixtureShouldDecodeTheIdentityAndPushedBranch() throws {
        let response = try JSONDecoder().decode(DaemonResponse.self, from: Data(resultFixture.utf8))
        guard case .publishProjectResult(let root, let identity, let pushedBranch) = response else {
            Issue.record("decoded \(response)")
            return
        }
        #expect(root == "/Users/me/notes")
        #expect(identity == published)
        #expect(pushedBranch == "main")
    }

    // MARK: - Menu

    @Test func givenAnUnpublishedCheckoutShouldOfferPublishOnItsRowAndItsProjectRowOnly() throws {
        let notes = checkout("/Users/me/notes", identity: unpublished)
        let repo = checkout("/Users/me/repo", identity: published)
        let nodes = SidebarTree.build(
            projects: [notes, repo], machines: [], workspacesByProject: [:], localName: "Mac")
        let notesGroup = try #require(nodes.first { $0.id == SidebarNode.projectGroupID(localOnlyId) })
        let repoGroup = try #require(nodes.first { $0.id == SidebarNode.projectGroupID(publishedId) })

        #expect(titles(SidebarMenus.contextMenu(for: notesGroup))["Publish\u{2026}"] == true)
        #expect(titles(SidebarMenus.contextMenu(for: try #require(notesGroup.children.first)))["Publish\u{2026}"] == true)
        #expect(titles(SidebarMenus.contextMenu(for: repoGroup))["Publish\u{2026}"] == nil)
        #expect(titles(SidebarMenus.contextMenu(for: try #require(repoGroup.children.first)))["Publish\u{2026}"] == nil)

        // A daemon that reports no identity says nothing about remotes, so offers nothing.
        let legacy = checkout("/Users/me/old", identity: nil)
        let legacyNodes = SidebarTree.build(projects: [legacy], machines: [], workspacesByProject: [:])
        let legacyGroup = try #require(legacyNodes.first)
        #expect(titles(SidebarMenus.contextMenu(for: legacyGroup))["Publish\u{2026}"] == nil)
    }

    @Test func givenAnUnreachableComputerShouldShowPublishDisabled() throws {
        let notes = checkout("/srv/notes", machine: UUID(), identity: unpublished)
        let studio = machine("studio", state: .offline("Connection refused"), projects: [notes])
        let nodes = SidebarTree.build(projects: [], machines: [studio], workspacesByProject: [:])
        let group = try #require(nodes.first { $0.id == SidebarNode.projectGroupID(localOnlyId) })
        #expect(titles(SidebarMenus.contextMenu(for: group))["Publish\u{2026}"] == false)
        #expect(titles(SidebarMenus.contextMenu(for: try #require(group.children.first)))["Publish\u{2026}"] == false)
    }

    // MARK: - Model

    @Test func givenTheFormShouldValidateAndOfferPushOnlyWithABranch() {
        let model = PublishProjectModel(projectName: "notes", root: "/n", computerName: "studio", currentBranch: "main")
        #expect(!model.canPublish)
        model.remoteURL = "   "
        #expect(!model.canPublish)
        model.remoteURL = "git@github.com:me/notes.git"
        #expect(model.canPublish)
        #expect(model.title == "Publish notes")
        #expect(model.subtitle == "Adds a remote to /n on studio and pushes the current branch.")
        #expect(model.offersPush && model.pushLabel == "Push main")

        let detached = PublishProjectModel(projectName: "notes", root: "/n", computerName: "studio", currentBranch: nil)
        detached.remoteURL = "u"
        #expect(!detached.offersPush)
        #expect(detached.subtitle == "Adds a remote to /n on studio.")
        guard case .publishProject(_, _, _, let push) = detached.request else { return }
        #expect(!push)
    }

    @Test func givenEachDaemonErrorShouldSayWhyAndKeepTheSheetOpen() async {
        let cases: [(code: String, message: String, expected: String)] = [
            ("INVALID_REMOTE", "fatal: repository not found", "Couldn't reach that remote. fatal: repository not found"),
            ("REMOTE_EXISTS", "remote upstream already exists",
                "This repository already has a remote named upstream. Choose another name."),
            ("PUSH_FAILED", "rejected", "The push failed. rejected"),
            ("PARSE_ERROR", "unknown variant `publish_project`, expected one of …",
                "studio's daemon can't publish projects yet. Update PurePoint there."),
            ("BUSY", "The daemon is busy.", "The daemon is busy."),
        ]
        for item in cases {
            let model = PublishProjectModel(projectName: "notes", root: "/n", computerName: "studio", currentBranch: "main")
            model.remoteURL = "u"
            model.remoteName = "upstream"
            let identity = await model.publish { _ in .error(code: item.code, message: item.message) }
            #expect(identity == nil)
            #expect(model.errorMessage == item.expected)
            #expect(!model.isPublishing && model.canPublish)
        }
    }

    @Test func givenAPublishInFlightShouldDisablePublishUntilItAnswers() async {
        let model = PublishProjectModel(projectName: "notes", root: "/n", computerName: "Mac", currentBranch: "main")
        model.remoteURL = "u"
        var sawInFlight = false
        _ = await model.publish { _ in
            sawInFlight = model.isPublishing && !model.canPublish
            return .publishProjectResult(projectRoot: "/n", identity: published, pushedBranch: "main")
        }
        #expect(sawInFlight)
        #expect(!model.isPublishing && model.errorMessage == nil)
    }

    // MARK: - Success and UI state

    @Test func givenAPublishedCheckoutShouldJoinItsNewProjectAtOnceKeepingItsSlotAndSelection() async throws {
        let suite = "pp-publish-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let notes = checkout("/Users/me/notes", identity: unpublished)
        let other = checkout("/Users/me/other", identity: ProjectIdentity(projectId: "p-other", remoteKey: "h/other"))
        let app = try app([other, notes], order: ["p-other", localOnlyId, "p-z"], suite: suite)
        let before = SidebarTree.build(projects: app.projects, machines: [], workspacesByProject: [:])
        let checkoutKeyBefore = try #require(before.first { $0.id == SidebarNode.projectGroupID(localOnlyId) })
            .children.first?.rowKey
        app.updateActiveProject(for: .projectGroup(localOnlyId, checkout: notes.projectId))

        app.beginPublish(notes)
        let model = try #require(app.publishProject)
        #expect(model.computerName == app.localMachineName)
        model.remoteURL = "git@github.com:me/notes.git"
        var sent: DaemonRequest?
        await app.confirmPublish(model) { request in
            sent = request
            return try JSONDecoder().decode(DaemonResponse.self, from: Data(resultFixture.utf8))
        }

        guard case .publishProject(_, let url, nil, true)? = sent else {
            Issue.record("sent \(String(describing: sent))")
            return
        }
        #expect(url == "git@github.com:me/notes.git")
        #expect(app.publishProject == nil)
        // Regrouped at once, without waiting for the registry push.
        #expect(notes.groupKey == publishedId)
        #expect(app.projectGroups.map(\.id) == ["p-other", publishedId])
        // (a) The new ID took the old one's slot.
        #expect(app.projectGroupOrder.order == ["p-other", publishedId, "p-z"])
        // (c) The project row selection followed, still pinned to the same checkout.
        let moved = SidebarSelection.projectGroup(publishedId, checkout: notes.projectId)
        #expect(app.activeSidebarSelection == moved)
        #expect(app.pendingSelectProjectGroup == moved)
        // (b) The row's expansion is carried over; the checkout row's key never changed.
        #expect(app.projectGroupRenames == [localOnlyId: publishedId])
        let after = SidebarTree.build(projects: app.projects, machines: [], workspacesByProject: [:])
        #expect(after.first { $0.id == SidebarNode.projectGroupID(publishedId) }?.children.first?.rowKey
            == checkoutKeyBefore)
    }

    @Test func givenAPublishThatJoinsAnotherComputersProjectShouldKeepThatProjectsPlaceAndRow() async throws {
        let suite = "pp-publish-join-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let notes = checkout("/Users/me/notes", identity: unpublished)
        let remote = checkout("/srv/notes", machine: UUID(), identity: published)
        let studio = machine("studio", projects: [remote])
        let app = try app([notes], machines: [studio], order: [localOnlyId, publishedId], suite: suite)
        app.updateActiveProject(for: .projectGroup(localOnlyId, checkout: notes.projectId))

        app.beginPublish(notes)
        let model = try #require(app.publishProject)
        model.remoteURL = "git@github.com:me/notes.git"
        await app.confirmPublish(model) { _ in
            .publishProjectResult(projectRoot: "/Users/me/notes", identity: published, pushedBranch: "main")
        }

        let group = try #require(app.projectGroup(id: publishedId))
        #expect(group.checkouts.count == 2)
        #expect(app.projectGroups.map(\.id) == [publishedId])
        // The project already had a slot: the old ID is dropped, not given a second one.
        #expect(app.projectGroupOrder.order == [publishedId])
        // Its row was already on screen with its own expansion, so nothing is carried over.
        #expect(app.projectGroupRenames.isEmpty)
        #expect(app.activeSidebarSelection == .projectGroup(publishedId, checkout: notes.projectId))
    }

    @Test func givenAFailedPublishShouldLeaveTheCheckoutAndItsStateAlone() async throws {
        let suite = "pp-publish-fail-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let notes = checkout("/Users/me/notes", identity: unpublished)
        let app = try app([notes], order: [localOnlyId], suite: suite)
        app.beginPublish(notes)
        let model = try #require(app.publishProject)
        model.remoteURL = "nowhere"
        await app.confirmPublish(model) { _ in .error(code: "INVALID_REMOTE", message: "no such host") }
        #expect(app.publishProject === model)
        #expect(notes.groupKey == localOnlyId)
        #expect(app.projectGroupOrder.order == [localOnlyId])
        #expect(app.projectGroupRenames.isEmpty)
    }

    @Test func givenTheSameRenameTwiceOrAnUnchangedIDShouldChangeNothingMore() throws {
        let suite = "pp-publish-idem-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let notes = checkout("/Users/me/notes", identity: unpublished)
        let app = try app([notes], order: ["p-a", localOnlyId], suite: suite)
        notes.applyIdentity(published)
        #expect(app.projectGroupOrder.order == ["p-a", publishedId])
        let revision = app.projectGroupOrderRevision
        app.migrateProjectGroup(from: localOnlyId, to: publishedId)
        app.migrateProjectGroup(from: publishedId, to: publishedId)
        #expect(app.projectGroupOrder.order == ["p-a", publishedId])
        #expect(app.projectGroupOrderRevision == revision)
        // A group that still has checkouts keeps its own state.
        app.migrateProjectGroup(from: publishedId, to: "p-elsewhere")
        #expect(app.projectGroupOrder.order == ["p-a", publishedId])
    }

    @Test func givenAClosedProjectRowWhoseIDChangedShouldStayClosedUnderItsNewKey() throws {
        let suite = "pp-publish-expansion-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let oldKey = SidebarNode.projectGroupRowKey(localOnlyId)
        let newKey = SidebarNode.projectGroupRowKey(publishedId)
        let store = SidebarExpansionStore(defaults: defaults)
        store.setExpanded(oldKey, isExpanded: false)
        store.setExpanded("other", isExpanded: false)

        let renames = SidebarTree.projectGroupRowKeys(renamed: [localOnlyId: publishedId])
        store.carryOver(renames)
        #expect(store.closedRowKeys == [newKey, "other"])
        store.carryOver(renames)
        #expect(store.closedRowKeys == [newKey, "other"])
        #expect(SidebarExpansionStore(defaults: defaults).closedRowKeys == [newKey, "other"])

        // An open row stays open: nothing is recorded for it.
        let open = SidebarExpansionStore(defaults: defaults)
        open.setExpanded(newKey, isExpanded: true)
        open.carryOver(renames)
        #expect(!open.closedRowKeys.contains(newKey))
    }
}
