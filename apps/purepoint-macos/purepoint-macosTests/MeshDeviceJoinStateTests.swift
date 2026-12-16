import Foundation
import Testing

@testable import PurePoint

// Devices' phone and tablet joins (C46) through AppState: the pending list the stream carries
// (ruling 31), the invite, and Approve… and Refuse… as the local daemon sees them (the
// admin-request test seam).

private struct JoinTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

#if os(macOS)
@Suite(.serialized)
@MainActor
struct MeshDeviceJoinStateTests {
    private static let okLine = Data(#"{"type":"ok"}"#.utf8)

    private func app() -> AppState {
        AppState(service: JoinTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
    }

    private static let ipad = MeshDeviceJoin.Pending(
        memberId: "d-abcdefgh23456712", name: "iPad", at: 1_900_000_000, expiresAt: 1_900_086_400, via: "m-desk")

    @Test func givenPendingFramesShouldListWhatTheStreamSaysAndNeverAskTheDaemon() {
        let app = app()
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return nil
        }
        app.applyMeshFrame(.pending([Self.ipad]))
        #expect(app.meshPendingDevices == [Self.ipad])
        #expect(app.meshStreamLive)
        app.applyMeshFrame(.pending([]))
        #expect(app.meshPendingDevices.isEmpty)
        app.applyMeshFrame(.pending([Self.ipad]))
        // The stream ending clears it with the rest of what the stream showed.
        app.applyMeshFrame(nil)
        #expect(app.meshPendingDevices.isEmpty)
        #expect(sent.isEmpty)
    }

    @Test func givenSessionFramesShouldListThisComputersSessionsAndClearThemWhenTheStreamEnds() {
        let app = app()
        let session = MeshDeviceJoin.Session(session: "s-1", memberId: "d-a", since: 5, address: "10.0.0.2:1", viaHub: false)
        app.applyMeshFrame(.deviceSessions([session]))
        #expect(app.meshDeviceSessions == [session])
        #expect(app.meshStreamLive)
        // A revoke's close arrives as the next full list (ruling 33).
        app.applyMeshFrame(.deviceSessions([]))
        #expect(app.meshDeviceSessions.isEmpty)
        app.applyMeshFrame(.deviceSessions([session]))
        app.applyMeshFrame(.pending([]))
        #expect(app.meshDeviceSessions == [session])
        app.applyMeshFrame(nil)
        #expect(app.meshDeviceSessions.isEmpty)
    }

    @Test func givenAnInviteShouldShowItAndGivenARefusalSayWhy() async {
        let app = app()
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Data(#"{"type":"mesh_device_invite_result","payload":"QR","expires_at":1900000300}"#.utf8)
        }
        #expect(await app.meshDeviceInvite() == .invite(.init(payload: "QR", expiresAt: 1_900_000_300)))
        if case .meshDeviceInvite? = sent.first {} else { Issue.record("sent \(sent)") }
        app.meshAdminSendForTesting = { _ in Data(#"{"type":"error","code":"NOT_IN_MESH","message":"not in a mesh"}"#.utf8) }
        if case .failure = await app.meshDeviceInvite() {} else { Issue.record("expected a failure") }
        app.meshAdminSendForTesting = { _ in nil }
        #expect(await app.meshDeviceInvite() == .failure("This computer's PurePoint daemon didn't answer."))
    }

    @Test func givenNewCodeBeforeTheLastAnswerLandsShouldShowOnlyTheLatestInvite() async {
        // Each invite replaces the daemon's last one: an older answer landing late is a dead code.
        var waiting: [CheckedContinuation<AppState.MeshInviteOutcome, Never>] = []
        let loader = AppState.MeshInviteLoader { await withCheckedContinuation { waiting.append($0) } }
        let first = Task { await loader.load() }
        while waiting.count < 1 { await Task.yield() }
        let second = Task { await loader.load() }
        while waiting.count < 2 { await Task.yield() }
        let newer = MeshDeviceJoin.Invite(payload: "B", expiresAt: 1_900_000_600)
        waiting[1].resume(returning: .invite(newer))
        await second.value
        waiting[0].resume(returning: .invite(.init(payload: "A", expiresAt: 1_900_000_300)))
        await first.value
        #expect(loader.outcome == .invite(newer))
    }

    @Test func givenApproveShouldSendThePresetAndTargetThenReadTheRosterAgain() async {
        let app = app()
        app.applyMeshFrame(.pending([Self.ipad]))
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Self.okLine
        }
        #expect(await app.meshApproveDevice("d-abcdefgh23456712", preset: .control, target: "m-studio") == nil)
        #expect(sent.count == 1)
        guard case .meshDeviceApprove(let member, let preset, let to)? = sent.first else {
            Issue.record("sent \(sent)")
            return
        }
        #expect(member == "d-abcdefgh23456712" && preset == .control && to == "m-studio")
        #expect(app.meshAdminRefreshesForTesting == 1)
        // The stream's next pending frame takes it off the list, not the reply (ruling 31).
        #expect(app.meshPendingDevices == [Self.ipad])

        // Another admin got there first: say why, and read nothing again.
        sent = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Data(#"{"type":"error","code":"OP_CONFLICT","message":"another admin is deciding"}"#.utf8)
        }
        #expect(await app.meshApproveDevice("d-abcdefgh23456712", preset: .view, target: "*computers")
            == "another admin is deciding")
        #expect(sent.count == 1)
        #expect(app.meshAdminRefreshesForTesting == 1)
    }

    @Test func givenRefuseShouldSendItAndLeaveTheListToTheStream() async {
        let app = app()
        app.applyMeshFrame(.pending([Self.ipad]))
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Data(#"{"type":"mesh_device_pending_result","pending":[]}"#.utf8)
        }
        #expect(await app.meshRefuseDevice("d-abcdefgh23456712") == nil)
        #expect(app.meshPendingDevices == [Self.ipad])
        guard case .meshDeviceRefuse(let member)? = sent.first, sent.count == 1 else {
            Issue.record("sent \(sent)")
            return
        }
        #expect(member == "d-abcdefgh23456712")
        app.applyMeshFrame(.pending([]))
        #expect(app.meshPendingDevices.isEmpty)

        app.meshAdminSendForTesting = { _ in nil }
        #expect(await app.meshRefuseDevice("d-abcdefgh23456712") == "This computer's PurePoint daemon didn't answer.")
    }

    @Test func givenAPendingDeviceShouldOfferEveryComputerThenEachComputerStillInTheMesh() {
        let members: [MeshDeviceCatalog.RosterMember] = [
            .init(id: "m-me", kind: "computer", name: "desk", admin: true),
            .init(id: "m-studio", kind: "computer", name: "studio", admin: false),
            .init(id: "m-old", kind: "computer", name: "old", admin: false),
            .init(id: "d-phone0000000000", kind: "device", name: "phone", admin: false),
        ]
        let admin = MeshAdminActions(roster: MeshRoster(thisMember: "m-me", members: members, revoked: ["m-old"]))
        #expect(admin.targets(excluding: "d-abcdefgh23456712").map(\.id) == ["*computers", "m-me", "m-studio"])
        #expect(admin.names["m-studio"] == "studio")
    }
}
#endif
