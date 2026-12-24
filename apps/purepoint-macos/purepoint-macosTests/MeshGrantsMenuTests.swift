import Foundation
import Testing

@testable import PurePoint

// Greying a mesh computer's actions by its effective grants (C43 "Before acting"): the sidebar
// menus. The words and rules are the shared fixture's (MeshGrantsFixtureTests).

private struct GrantsTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private let projectId = "p-aaaaaaaaaaaaaaaa"

@Suite(.serialized)
@MainActor
struct MeshGrantsMenuTests {
    private struct Fixture {
        let app: AppState
        let machine: MachineState
        let project: ProjectState
    }

    private func fixture(grants: MeshGrants.Effective?) -> Fixture {
        let machine = MachineState(
            machine: Machine(name: "studio", meshMemberId: "m-studio"),
            appState: nil, registry: nil, snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        let project = ProjectState(
            projectRoot: "/srv/app", service: GrantsTestWorkspaceService(), registry: nil,
            endpoint: .machine(machine.machine.id), host: UnavailableProjectHost())
        project.applyIdentity(ProjectIdentity(projectId: projectId, currentBranch: "main"))
        machine.replaceProjectsForTesting([project])
        machine.setStateForTesting(.connected(.running))
        machine.setMeshGrantsForTesting(grants)
        let app = AppState(service: GrantsTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        project.appState = app
        app.machines = [machine]
        return Fixture(app: app, machine: machine, project: project)
    }

    private let entries: [SidebarMenuEntry] = [
        .action("Rename\u{2026}", .renameWorkspace), .separator,
        .action("Remove from studio\u{2026}", .removeProject(checkout: "/srv/app")),
        .action("Hide on This Mac\u{2026}", .hideProject(checkout: "/srv/app")),
    ]

    private func states(_ entries: [SidebarMenuEntry]) -> [String: String?] {
        var result: [String: String?] = [:]
        for case .action(let title, _, let isEnabled, let help) in entries { result[title] = isEnabled ? nil : help }
        return result
    }

    @Test func givenControlOnAMeshComputerShouldGreyWhatItDoesNotAllowAndSayWhy() {
        let control = MeshGrants.Effective(all: false, ops: MeshGrants.Preset.control.ops.map { .init(op: $0) })
        let f = fixture(grants: control)
        let shown = states(SidebarMenus.meshGated(entries, project: f.project))
        #expect(shown["Rename\u{2026}"] == .some(nil))
        #expect(shown["Remove from studio\u{2026}"] == .some("Not allowed on studio. projects needs a grant from an admin."))
        // Hiding is this device's choice: never greyed.
        #expect(shown["Hide on This Mac\u{2026}"] == .some(nil))
    }

    @Test func givenAGrantForAnotherProjectShouldGreyTheProjectActions() {
        let scoped = MeshGrants.Effective(all: false, ops: [.init(op: "rename", projects: ["p-bbbbbbbbbbbbbbbb"])])
        let f = fixture(grants: scoped)
        #expect(states(SidebarMenus.meshGated(entries, project: f.project))["Rename\u{2026}"]
            == .some("Not allowed on studio. rename needs a grant from an admin."))
    }

    @Test func givenGrantsNotKnownOrAnAdminShouldGreyNothing() {
        for f in [
            fixture(grants: nil),
            fixture(grants: .init(all: true, ops: [])),
        ] {
            #expect(SidebarMenus.meshGated(entries, project: f.project) == entries)
        }
    }

    // MARK: - Devices admin actions (C44)

    #if os(macOS)
    @Test func givenAnAdminRequestRefusedShouldSayWhyAndGivenAnyOtherReplyNothing() {
        #expect(AppState.meshAdminFailure(.error(code: "NOT_ADMIN", message: "not an admin")) == "not an admin")
        #expect(AppState.meshAdminFailure(.ok) == nil)
    }

    @Test func givenARefusalOnAnAdminShouldOfferItsGrantOnTheToastAndConfirmFirst() throws {
        let members: [MeshDeviceCatalog.RosterMember] = [
            .init(id: "m-me", kind: "computer", name: "desk", admin: true),
            .init(id: "m-studio", kind: "computer", name: "studio", admin: false),
        ]
        MeshMachines.register(members)
        MeshRefusals.resetForTesting()
        let reply = DaemonClient.parse(Data(
            #"{"type":"error","code":"not_granted","message":"denied","detail":{"op":"input","member_id":"m-studio","project_id":"p-aaaaaaaaaaaaaaaa"}}"#
                .utf8))
        guard case .error(_, let message, _) = reply else {
            Issue.record("not an error: \(reply)")
            return
        }
        let app = AppState(service: GrantsTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)

        // Not an admin: the toast has no Grant….
        app.meshRoster = MeshRoster(thisMember: "m-studio", members: members, revoked: [])
        app.showError("Couldn't send input: " + message)
        #expect(app.toast?.grant == nil)
        app.dismissToast()

        // An admin: this computer to the refusing member, the op, in the project.
        app.meshRoster = MeshRoster(thisMember: "m-me", members: members, revoked: [])
        app.showError("Couldn't send input: " + message)
        let draft = try #require(app.toast?.grant)
        #expect(draft.grant == MeshGrants.Grant(from: "m-me", to: "m-studio", ops: ["input"],
                                                projects: ["p-aaaaaaaaaaaaaaaa"], expiresAt: nil))
        #expect(draft.title == "Allow input on studio?")
        #expect(draft.message
            == "This signs a new mesh policy that lets this machine run input on studio in p-aaaaaaaaaaaaaaaa.")

        // Grant… takes the toast down and waits for the admin to confirm before signing.
        app.reviewToastGrant()
        #expect(app.toast == nil)
        #expect(app.pendingMeshGrant == draft)

        // Any other message offers nothing.
        app.pendingMeshGrant = nil
        app.showError("Couldn't rename the agent.")
        #expect(app.toast?.grant == nil)
    }

    @Test func givenAnAdminMemberRemovingShouldAskForThePaperKeyThenSendIt() async throws {
        let app = AppState(service: GrantsTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            if case .meshRevoke(_, nil, _) = request {
                return Data(#"{"type":"error","code":"RECOVERY_KEY_NEEDED","message":"Revoking an admin takes the recovery key."}"#.utf8)
            }
            return Data(#"{"type":"mesh_policy_result"}"#.utf8)
        }
        #expect(await app.meshRemoveMember("m-admin") == .needsRecoveryKey)
        #expect(await app.meshRemoveAdmin("m-admin", name: "attic", recoveryKey: "paper", others: .init()) == nil)
        guard sent.count == 2, case .meshRevoke("m-admin", "paper", MeshKeepAndDrop()) = sent[1] else {
            Issue.record("sent \(sent)")
            return
        }
        // A wrong key is a failure to show, not another prompt.
        app.meshAdminSendForTesting = { _ in
            Data(#"{"type":"error","code":"RECOVERY_KEY_INVALID","message":"m"}"#.utf8)
        }
        #expect(await app.meshRemoveAdmin("m-admin", name: "attic", recoveryKey: "wrong", others: .init())
            == .init(line: "That isn't a recovery key. Check it for a typo."))
    }

    @Test func givenTheDialogClearedTheDraftAsItClosedConfirmingShouldStillSignIt() async throws {
        let draft = ToastMessage.GrantDraft(
            grant: MeshGrants.Grant(from: "m-me", to: "m-studio", ops: ["kill"]), title: "t", message: "m")
        let app = AppState(service: GrantsTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Data(#"{"type":"ok"}"#.utf8)
        }
        app.pendingMeshGrant = draft
        // SwiftUI closes the dialog first: its isPresented setter clears the pending draft...
        app.pendingMeshGrant = nil
        // ...and only then does the Grant button's task run, with the draft the dialog showed.
        await app.confirmMeshGrant(draft)
        #expect(sent.count == 1)
        if case .meshGrant(let grant)? = sent.first { #expect(grant == draft.grant) } else {
            Issue.record("sent \(sent)")
        }
        #expect(app.toast == nil)

        // A refused grant says why.
        app.meshAdminSendForTesting = { _ in Data(#"{"type":"error","code":"NOT_ADMIN","message":"Not an admin."}"#.utf8) }
        await app.confirmMeshGrant(draft)
        #expect(app.toast?.text == "Not an admin.")
    }
    #endif
}
