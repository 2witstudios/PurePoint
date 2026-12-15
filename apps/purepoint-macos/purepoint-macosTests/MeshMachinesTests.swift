import Foundation
import Testing

@testable import PurePoint

/// Mesh computers as machines (C41) and their Devices wording (C44): the pure parts.
struct MeshMachinesTests {
    private func line(_ json: String) -> Data { Data(json.utf8) }

    // MARK: - IDs and paths

    @Test func givenAMemberIdShouldAlwaysMapToTheSameVersion8Uuid() {
        let first = MeshMachines.uuid(memberId: "m-abc")
        #expect(first == MeshMachines.uuid(memberId: "m-abc"))
        #expect(first != MeshMachines.uuid(memberId: "m-abd"))
        // Version 8 (custom), RFC 4122 variant: never a random (version 4) SSH machine ID.
        #expect(first.uuidString.lowercased().dropFirst(14).first == "8")
        #expect(["8", "9", "a", "b"].contains(first.uuidString.lowercased().dropFirst(19).first.map(String.init)))
    }

    @Test func givenAVirtualSocketPathShouldNameItsMemberAndNoOtherPath() {
        let pu = "/Users/me/.pu"
        let path = MeshMachines.socketPath(memberId: "m-abc", puDirectory: pu)
        #expect(path == "/Users/me/.pu/mesh/machines/m-abc/daemon.sock")
        #expect(MeshMachines.memberId(socketPath: path, puDirectory: pu) == "m-abc")
        #expect(MeshMachines.memberId(socketPath: "/Users/me/.pu/daemon.sock", puDirectory: pu) == nil)
        #expect(MeshMachines.memberId(socketPath: "/Users/me/.pu/machines/m-abc/daemon.sock", puDirectory: pu) == nil)
        #expect(MeshMachines.memberId(socketPath: "/Users/me/.pu/mesh/machines/a/b/daemon.sock", puDirectory: pu) == nil)
        #expect(MeshMachines.memberId(socketPath: "/Users/me/.pu/mesh/machines//daemon.sock", puDirectory: pu) == nil)
    }

    @Test func givenARosterComputerShouldMakeAMeshMachineWithNoSSHHost() {
        let machine = MeshMachines.machine(
            for: MeshDeviceCatalog.RosterMember(id: "m-abc", kind: "computer", name: "studio", admin: false))
        #expect(machine.id == MeshMachines.uuid(memberId: "m-abc"))
        #expect(machine.name == "studio")
        #expect(machine.isMesh)
        #expect(machine.sshHost.isEmpty)
    }

    @Test func givenAMeshMachineShouldNeverWriteItsMemberIntoMachinesJson() throws {
        let machine = Machine(name: "studio", sshHost: "", meshMemberId: "m-abc")
        let json = try JSONSerialization.jsonObject(with: JSONEncoder().encode(machine)) as? [String: Any]
        #expect(json?.keys.sorted() == ["id", "name", "ssh_host"])
    }

    // MARK: - Roster

    @Test func givenAMeshResultShouldListOtherComputersNotRevoked() throws {
        let roster = try #require(MeshRoster.decode(line(#"""
            {"type":"mesh_result","mesh":{"mesh_id":"x","name":"home","member_id":"m-me","admin":true,
              "policy_version":3,"cert_expires_at":9,"root_fingerprint":"f"},
             "policy":{"members":[
               {"id":"m-me","kind":"computer","name":"laptop","cert_serial":"1","admin":true},
               {"id":"m-b","kind":"computer","name":"studio","cert_serial":"2","admin":false,"cert_not_after":1800000000},
               {"id":"m-gone","kind":"computer","name":"old","cert_serial":"3","admin":false},
               {"id":"d-phone","kind":"device","name":"phone","cert_serial":"4","admin":false}],
              "revoked":[{"id":"m-gone","at":1,"reason":"lost"},{"cert_serial":"9","at":1,"reason":"x"}]}}
            """#)))
        #expect(roster.thisMember == "m-me")
        #expect(roster.members.count == 4)
        #expect(roster.revoked == ["m-gone"])
        #expect(roster.computers.map(\.id) == ["m-b"])
        #expect(roster.computers.first?.certNotAfter == 1_800_000_000)
    }

    @Test func givenNoMeshShouldListNothingAndGivenAnotherReplyShouldReadNone() {
        #expect(MeshRoster.decode(line(#"{"type":"mesh_result","mesh":null}"#)) == MeshRoster.none)
        #expect(MeshRoster.none.computers.isEmpty)
        #expect(MeshRoster.decode(line(#"{"type":"error","code":"X","message":"y"}"#)) == nil)
    }

    // MARK: - Replies and probes

    @Test func givenAHealthReportShouldReadItsMachineId() {
        #expect(
            MeshReply.decode(line(#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":14,"agent_count":0,"machine_id":"m-b"}"#))
                == .health(protocolVersion: 14, machineId: "m-b"))
        #expect(
            MeshReply.decode(line(#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":14,"agent_count":0}"#))
                == .health(protocolVersion: 14, machineId: nil))
    }

    @Test func givenAnErrorShouldReadItsDetailAndIgnoreAMalformedOne() {
        #expect(
            MeshReply.decode(line(#"{"type":"error","code":"not_granted","message":"no","detail":{"op":"spawn","member_id":"m-b"}}"#))
                == .error(code: "not_granted", message: "no", detail: MeshErrors.Detail(op: "spawn", memberId: "m-b")))
        #expect(
            MeshReply.decode(line(#"{"type":"error","code":"REVOKED","message":"gone","detail":"nonsense"}"#))
                == .error(code: "REVOKED", message: "gone", detail: nil))
    }

    @Test func givenTheTargetAnsweredShouldReadItsProtocol() {
        let health = line(#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":14,"agent_count":0,"machine_id":"m-b"}"#)
        #expect(MeshProbe.classify(health, memberId: "m-b", name: "studio") == .answered(protocolVersion: 14))
    }

    @Test func givenAnotherMachineIdShouldBeTheWrongIdentityAndOffline() {
        let health = line(#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":14,"agent_count":0,"machine_id":"m-x"}"#)
        guard case .refused(let shown) = MeshProbe.classify(health, memberId: "m-b", name: "studio") else {
            Issue.record("expected a refusal")
            return
        }
        #expect(shown.title == "studio answered with the wrong identity")
        #expect(shown.offline)
    }

    @Test func givenARefusalShouldFollowTheTableAndGivenNoneShouldFail() {
        let revoked = line(#"{"type":"error","code":"REVOKED","message":"gone"}"#)
        guard case .refused(let gone) = MeshProbe.classify(revoked, memberId: "m-b", name: "studio") else {
            Issue.record("expected a refusal")
            return
        }
        #expect(gone.title == "Removed from the mesh")
        #expect(gone.offline)
        let busy = line(#"{"type":"error","code":"PEER_BUSY","message":"busy"}"#)
        guard case .refused(let shown) = MeshProbe.classify(busy, memberId: "m-b", name: "studio") else {
            Issue.record("expected a refusal")
            return
        }
        #expect(!shown.offline)
        #expect(MeshProbe.classify(line(#"{"type":"error","code":"INTERNAL","message":"x"}"#), memberId: "m-b", name: "s") == .failed)
        #expect(MeshProbe.classify(nil, memberId: "m-b", name: "studio") == .failed)
    }

    // MARK: - Roster changes from the stream

    @Test func givenASnapshotWithoutAMemberShouldDropItAndReadTheRosterAgain() {
        let a = MeshDeviceCatalog.Entry(memberId: "m-a", state: "ok", since: 1)
        let b = MeshDeviceCatalog.Entry(memberId: "m-b", state: "ok", since: 1)
        // The daemon's fresh snapshot after m-b left the roster (or after this computer left the
        // mesh: an empty one).
        let left = MeshDeviceCatalog.StreamMessage.snapshot([a])
        #expect(MeshDeviceCatalog.apply(left, to: ["m-a": a, "m-b": b]).keys.sorted() == ["m-a"])
        #expect(MeshDeviceCatalog.apply(.snapshot([]), to: ["m-a": a]).isEmpty)
        #expect(MeshMachines.rosterMayHaveChanged(left, listed: ["m-a", "m-b"]))
        // The roster read that follows no longer lists it, so it is no machine.
        let roster = MeshRoster(
            thisMember: "m-me",
            members: [MeshDeviceCatalog.RosterMember(id: "m-a", kind: "computer", name: "a", admin: false)], revoked: [])
        #expect(roster.computers.map(\.id) == ["m-a"])
    }

    @Test func givenAnEventShouldReadTheRosterOnlyForAnUnlistedMember() {
        let known = MeshDeviceCatalog.StreamMessage.event(.init(memberId: "m-a", state: "ok", since: 2))
        let new = MeshDeviceCatalog.StreamMessage.event(.init(memberId: "m-new", state: "ok", since: 2))
        #expect(!MeshMachines.rosterMayHaveChanged(known, listed: ["m-a"]))
        #expect(MeshMachines.rosterMayHaveChanged(new, listed: ["m-a"]))
    }

    // MARK: - Merge and messages

    @Test func givenAnSSHMachineThatIsAMeshMemberShouldMergeItAndNoOther() {
        let same = UUID(), other = UUID(), older = UUID()
        let merged = MeshMachines.mergedSSHMachines(
            sshMachineIds: [same: "m-b", other: "m-x"], meshMemberIds: ["m-b", "m-c"])
        #expect(merged == [same])
        #expect(MeshMachines.mergedSSHMachines(sshMachineIds: [older: "m-b"], meshMemberIds: []).isEmpty)
    }

    @Test func givenAMeshRefusalShouldDescribeItByTheTableAndTheMembersName() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-named", kind: "computer", name: "studio", admin: false)])
        #expect(
            MeshErrors.describe(code: "PEER_UNREACHABLE", message: "raw", detail: MeshErrors.Detail(op: "status", memberId: "m-named"))
                == "Can't reach studio. No route to studio answered.")
        #expect(MeshErrors.describe(code: "NOT_FOUND", message: "raw words", detail: nil) == "raw words")
    }

    // MARK: - Devices wording

    private func row(
        state: MeshDeviceCatalog.State?, error: MeshDeviceCatalog.EntryError? = nil, route: MeshDeviceCatalog.Route? = nil,
        lastSeen: Int64? = nil, tried: [MeshDeviceCatalog.TriedRoute] = []
    ) -> MeshDeviceCatalog.ComputerRow {
        MeshDeviceCatalog.ComputerRow(
            id: "m-b", memberId: "m-b", name: "studio", source: .mesh, admin: false, certNotAfter: nil, state: state,
            route: route, address: route == .direct ? "10.0.0.2:7443" : nil, rttMs: route == nil ? nil : 4,
            lastSeen: lastSeen, daemonVersion: "0.9.0", policyVersion: 3, tried: tried, error: error, sshHost: nil)
    }

    @Test func givenAMeshRowShouldSayItsStateInTheTablesWords() {
        #expect(MeshDeviceText.state(row(state: nil)) == "Checking…")
        #expect(MeshDeviceText.state(row(state: .ok)) == "Connected")
        #expect(MeshDeviceText.state(row(state: .error, error: .init(code: "PEER_BUSY", message: "busy"))) == "studio is busy")
        #expect(MeshDeviceText.state(row(state: .error, error: .init(code: "INTERNAL", message: "boom"))) == "Error")
        #expect(MeshDeviceText.state(row(state: .unreachable)) == "Can't reach studio")
    }

    @Test func givenAnErrorShouldSayWhatWentWrongUnderTheStateAndNeverOffline() {
        let listed = row(state: .error, error: .init(code: "PEER_BUSY", message: "busy"))
        #expect(MeshDeviceText.problem(listed) == "studio is at its limit. Trying again shortly.")
        #expect(!listed.offline)
        let unlisted = row(state: .error, error: .init(code: "INTERNAL", message: "boom"))
        #expect(MeshDeviceText.problem(unlisted) == "boom (INTERNAL)")
        #expect(!unlisted.offline)
        #expect(MeshDeviceText.problem(row(state: .ok)) == nil)
    }

    @Test func givenNoGrantCanAllowItShouldOfferNeitherAHintNorAskAnAdmin() {
        let shown = MeshErrors.present(
            code: "not_granted", computerName: "studio",
            detail: MeshErrors.Detail(op: "input", grantHint: "pu mesh grant …", grantable: false))
        #expect(shown?.action == nil)
        let decoded = MeshReply.decode(line(#"{"type":"error","code":"not_granted","message":"no","detail":{"grantable":false}}"#))
        #expect(decoded == .error(code: "not_granted", message: "no", detail: MeshErrors.Detail(grantable: false)))
    }

    @Test func givenAMeshRowShouldSayHowItIsReachedAndWhatItTried() {
        let now = Date(timeIntervalSince1970: 10_000)
        #expect(
            MeshDeviceText.details(row(state: .ok, route: .direct), now: now)
                == ["Direct · 10.0.0.2:7443", "4 ms", "PurePoint 0.9.0", "Policy 3"])
        #expect(
            MeshDeviceText.details(row(state: .unreachable, lastSeen: 10_000 - 120), now: now)
                == ["PurePoint 0.9.0", "Policy 3", "Last seen 2 min ago"])
        #expect(
            MeshDeviceText.tried(row(state: .unreachable, tried: [.init(candidate: "10.0.0.2:7443", skipped: .timeout)]))
                == "Tried 10.0.0.2:7443 (timed out)")
        #expect(MeshDeviceText.label(name: "studio", memberId: "m-b") == "studio:m-b")
    }
}
