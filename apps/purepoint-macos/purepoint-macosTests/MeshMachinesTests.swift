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
        #expect(MeshProbe.outcome(reply: health, memberId: "m-b") == .answered(protocolVersion: 14))
    }

    @Test func givenAnotherMachineIdShouldBeTheWrongIdentityAndOffline() {
        let health = line(#"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":14,"agent_count":0,"machine_id":"m-x"}"#)
        let outcome = MeshProbe.outcome(reply: health, memberId: "m-b")
        #expect(outcome == .refused(code: "PEER_IDENTITY", detail: nil))
        let verdict = MeshProbe.verdict(outcome, computerName: "studio", previous: .connected, strikes: 0)
        #expect(verdict.kind == .offline)
        #expect(verdict.title == "studio answered with the wrong identity")
    }

    @Test func givenAnOnlineRefusalOnTheFirstProbeShouldShowItsWordsRatherThanConnectingForGood() {
        // Code review #561 important 3: PEER_BUSY before any answer left the row Connecting… with
        // a 2 s loop. Not yet connected, the table's words show, and the retry column paces it.
        let busy = MeshProbe.Outcome.refused(code: "PEER_BUSY", detail: nil)
        let first = MeshProbe.verdict(busy, computerName: "studio", previous: .connecting, strikes: 0)
        #expect(first.kind == .offline)
        #expect(first.title == "studio is busy")
        #expect(first.retry == .backoff)
        // Once connected, the same refusal keeps the row as it is.
        let later = MeshProbe.verdict(busy, computerName: "studio", previous: .connected, strikes: 0)
        #expect(later.kind == .keep)
        #expect(later.retry == .backoff)
    }

    @Test func givenTheVirtualSocketRefusedShouldStrikeNotGoOfflineAtOnce() {
        // Architecture #561 blocking 1: ECONNREFUSED on the virtual socket showed the member offline.
        var track = MeshProbe.Track(previous: .connected)
        let refused = MeshProbe.Outcome.local(localDaemonRunning: true)
        #expect(MeshProbe.advance(&track, refused, computerName: "studio").kind == .strike)
        #expect(MeshProbe.advance(&track, refused, computerName: "studio").kind == .strike)
        let third = MeshProbe.advance(&track, refused, computerName: "studio")
        #expect(third.kind == .offline)
        #expect(third.title == nil)
        #expect(third.message == "This computer's daemon has no mesh endpoint for studio yet.")
        #expect(track == MeshProbe.Track(previous: .offline))
        // An answer clears it.
        #expect(MeshProbe.advance(&track, .answered(protocolVersion: 14), computerName: "studio").kind == .connected)
        #expect(track == MeshProbe.Track(previous: .connected))
    }

    @Test func givenTheLocalDaemonIsDownShouldSaySoOnTheThirdStrike() {
        let verdict = MeshProbe.verdict(.local(localDaemonRunning: false), computerName: "studio", previous: .connecting, strikes: 2)
        #expect(verdict.message == "This computer's PurePoint daemon isn't running, so studio can't be reached through the mesh.")
    }

    @Test func givenARetryColumnShouldPaceTheNextProbe() {
        #expect(MeshProbe.Next.probe.interval == 10)
        #expect(MeshProbe.Next.strike.interval == 2)
        #expect(MeshProbe.Next.backoff.interval == nil && !MeshProbe.Next.backoff.waitsForPolicy)
        #expect(MeshProbe.Next.reconnect.interval == nil && !MeshProbe.Next.reconnect.waitsForPolicy)
        #expect(MeshProbe.Next.policyApply.waitsForPolicy)
        #expect(MeshProbe.Next.none.waitsForPolicy)
    }

    // MARK: - Roster changes from the stream

    @Test func givenASnapshotWithoutAMemberShouldDropItAndReadTheRosterAgain() {
        let a = MeshDeviceCatalog.Entry(memberId: "m-a", state: "ok", since: 1)
        let b = MeshDeviceCatalog.Entry(memberId: "m-b", state: "ok", since: 1)
        // The daemon's fresh snapshot after m-b left the roster (or after this computer left the
        // mesh: an empty one).
        let left = MeshDeviceCatalog.StreamMessage.snapshot([a], pending: [], sessions: [], projectSettings: ProjectSettings())
        #expect(MeshDeviceCatalog.apply(left, to: ["m-a": a, "m-b": b]).keys.sorted() == ["m-a"])
        let none = MeshDeviceCatalog.StreamMessage.snapshot([], pending: [], sessions: [], projectSettings: ProjectSettings())
        #expect(MeshDeviceCatalog.apply(none, to: ["m-a": a]).isEmpty)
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

    @Test func givenAMemberOnANewerPolicyShouldReadTheRosterAgain() {
        var entry = MeshDeviceCatalog.Entry(memberId: "m-a", state: "ok", since: 2)
        entry.policyVersion = 8
        let newer = MeshDeviceCatalog.StreamMessage.event(entry)
        #expect(MeshMachines.rosterMayHaveChanged(newer, listed: ["m-a"], policyVersion: 7))
        #expect(!MeshMachines.rosterMayHaveChanged(newer, listed: ["m-a"], policyVersion: 8))
    }

    @Test func givenARosterReadShouldKnowAPolicyApplyAndTheUnboundSockets() throws {
        let json = #"{"type":"mesh_result","mesh":{"member_id":"m-me","policy_version":7},"policy":{"members":[{"id":"m-a","kind":"computer","name":"studio"}]},"unbound_machine_sockets":[{"member_id":"m-a","error":"path too long"},{"member_id":"m-z","error":"busy"}],"devices":{"offered":false,"reason":"no bridge","sessions":0}}"#
        let roster = try #require(MeshRoster.decode(line(json)))
        #expect(roster.policyVersion == 7)
        #expect(roster.unboundSocketWarnings == [
            "Can't open the mesh endpoint for studio: path too long",
            "Can't open the mesh endpoint for m-z: busy",
            "Phones and tablets can't connect to this computer: no bridge",
        ])
        var applied = roster
        applied.policyVersion = 8
        #expect(applied.isPolicyApply(after: roster))
        var unboundOnly = roster
        unboundOnly.unboundSockets = []
        #expect(!unboundOnly.isPolicyApply(after: roster))
    }

    // MARK: - Merge and messages

    @Test func givenAnSSHMachineThatIsAMeshMemberShouldMergeItAndNoOther() {
        let same = UUID(), other = UUID(), older = UUID()
        let merged = MeshMachines.mergedSSHMachines(
            sshMachineIds: [same: "m-b", other: "m-x"], meshMemberIds: ["m-b", "m-c"])
        #expect(merged == [same])
        #expect(MeshMachines.mergedSSHMachines(sshMachineIds: [older: "m-b"], meshMemberIds: []).isEmpty)
    }

    @Test func givenAMergedSSHMachineShouldBeRemovableFromItsMeshRowAndKeepItsHomeToggle() {
        let same = UUID(), other = UUID()
        #expect(MeshMachines.mergedSSHMachinesByMember(
            sshMachineIds: [same: "m-b", other: "m-x"], meshMemberIds: ["m-b"]) == ["m-b": same])
        let ssh = Machine(id: same, name: "box", sshHost: "me@box")
        let mesh = MeshMachines.machine(for: .init(id: "m-b", kind: "computer", name: "box", admin: false))
        // The merged SSH machine keeps its "Home on" toggle (a phone's grant can still be removed).
        #expect(MeshMachines.homeGrantMachines([ssh, mesh]).map(\.id) == [same])
        #expect(MeshMachines.isMachineId(mesh.id))
        #expect(!MeshMachines.isMachineId(same))
    }

    @Test func givenAMeshRefusalShouldDescribeItByTheTableAndTheMembersName() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-named", kind: "computer", name: "studio", admin: false)])
        #expect(
            MeshErrors.describe(code: "PEER_UNREACHABLE", message: "raw", detail: MeshErrors.Detail(op: "status", memberId: "m-named"))
                == "Can't reach studio. No route to studio answered. Retry.")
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
            MeshDeviceText.tried(row(state: .unreachable, tried: [.init(candidate: "10.0.0.2:7443", skipped: "timeout")]))
                == "Tried 10.0.0.2:7443 (timed out)")
        #expect(MeshDeviceText.label(name: "studio", memberId: "m-b") == "studio:m-b")
    }

    @Test func givenASkipReasonANewerDaemonAddsShouldKeepTheRouteAndSayItGenerically() throws {
        // #564 adds `version`, `unreachable` and `route`; a reason after those must decode too.
        let frame = #"{"type":"snapshot","members":[{"member_id":"m-b","state":"unreachable","since":1,"tried":[{"candidate":"10.0.0.2:7443","skipped":"version","route":"direct"},{"candidate":"203.0.113.5:7743","skipped":"unreachable","route":"hub"},{"candidate":"10.0.0.3:7443","skipped":"sideways","route":"relay"}]}],"pending":[],"device_sessions":[],"project_settings":{"version":0}}"#
        let message = try JSONDecoder().decode(MeshDeviceCatalog.StreamMessage.self, from: line(frame))
        let entries = MeshDeviceCatalog.apply(message, to: [:])
        let catalog = MeshDeviceCatalog.build(
            thisMember: "m-a", thisName: "desk",
            roster: [.init(id: "m-a", kind: "computer", name: "desk", admin: false),
                     .init(id: "m-b", kind: "computer", name: "studio", admin: false)],
            ssh: [], lanpPhones: [], entries: entries)
        let studio = try #require(catalog.computers.first { $0.id == "m-b" })
        #expect(studio.tried == [
            .init(candidate: "10.0.0.2:7443", skipped: "version", route: .direct),
            .init(candidate: "203.0.113.5:7743", skipped: "unreachable", route: .hub),
            .init(candidate: "10.0.0.3:7443", skipped: "sideways", route: nil),
        ])
        #expect(MeshDeviceText.tried(studio)
            == "Tried 10.0.0.2:7443 (no common protocol), 203.0.113.5:7743 through the hub (unreachable), 10.0.0.3:7443 (skipped)")
    }

    @Test func givenARefusalDecodedShouldFindItInAMessageShowingItsLineAndNoOther() {
        MeshRefusals.resetForTesting()
        let detail = MeshErrors.Detail(op: "kill", memberId: "m-zz-refusal")
        let line = MeshErrors.describe(code: "not_granted", message: "denied", detail: detail)
        #expect(MeshRefusals.find(in: "Couldn't stop the agent: " + line)
            == MeshRefusals.Refusal(line: line, code: "not_granted", detail: detail))
        #expect(MeshRefusals.find(in: "Couldn't stop the agent.") == nil)
        // A code outside the table keeps the daemon's message and records nothing.
        #expect(MeshErrors.describe(code: "PARSE_ERROR", message: "bad", detail: detail) == "bad")
        #expect(MeshRefusals.find(in: "bad") == nil)
    }
}
