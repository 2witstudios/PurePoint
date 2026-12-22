import Foundation
import Testing

@testable import PurePoint

// Adding a phone or tablet from Devices (C46), against the table Windows reads too
// (docs/reference/fixtures/mesh-device-join/join.json; meshDeviceJoinFixture.test.ts).
struct MeshDeviceJoinFixtureTests {
    static func fixture() throws -> [String: Any] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("docs/reference/fixtures/mesh-device-join/join.json")
        return try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    @Test func givenAMemberIdShouldShowTheSameFingerprintAsThePhone() throws {
        let cases = try #require(try Self.fixture()["fingerprintCases"] as? [[String: String]])
        #expect(!cases.isEmpty)
        for test in cases {
            #expect(MeshDeviceJoin.fingerprint(test["memberId"] ?? "") == test["expect"], "\(test)")
        }
    }

    @Test func givenPendingJoinsShouldListThemLikeWindows() throws {
        let fixture = try Self.fixture()
        let names = try #require(fixture["names"] as? [String: String])
        let thisMember = fixture["thisMember"] as? String
        let cases = try #require(fixture["pendingCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let pending = try JSONDecoder().decode(
                MeshDeviceJoin.Pending.self, from: JSONSerialization.data(withJSONObject: test["pending"] ?? [:]))
            let row = try #require(MeshDeviceJoin.rows([pending], thisMember: thisMember, names: names).first)
            let expect = try #require(test["expect"] as? [String: Any], "\(name)")
            #expect(row.memberId == expect["memberId"] as? String, "\(name)")
            #expect(row.name == expect["name"] as? String, "\(name)")
            #expect(row.fingerprint == expect["fingerprint"] as? String, "\(name)")
            #expect(row.via == expect["via"] as? String, "\(name)")
            #expect(row.at == pending.at, "\(name)")
        }
    }

    @Test func givenAMachineThatLeftAsAnAdminShouldSaySo() throws {
        for (returning, admin) in [(#","returning":"admin""#, true), (#","returning":"member""#, false), ("", false)] {
            let line = #"{"member_id":"m-abc12345","name":"attic","at":1,"expires_at":2,"via":"m-desk"\#(returning)}"#
            let pending = try JSONDecoder().decode(MeshDeviceJoin.Pending.self, from: Data(line.utf8))
            let row = try #require(MeshDeviceJoin.rows([pending], thisMember: nil, names: [:]).first)
            #expect(row.isMachine && row.returningAdmin == admin, "\(returning)")
        }
    }

    @Test func givenAnApprovalShouldSendTheRequestTheDaemonReads() throws {
        let cases = try #require(try Self.fixture()["approveCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let preset = try #require(MeshGrants.Preset(rawValue: test["preset"] as? String ?? ""), "\(name)")
            let request = DaemonRequest.meshApproval(
                member: test["member"] as? String ?? "", preset: preset, to: test["to"] as? String ?? "")
            let actual = try #require(
                try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary)
            let expected = try #require(test["expect"] as? NSDictionary, "\(name)")
            #expect(actual == expected, "\(name)")
        }
    }

    @Test func givenWhetherThisComputerTakesPhonesShouldSayWhyNotLikeWindows() throws {
        let cases = try #require(try Self.fixture()["accessCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            var mesh = "{\"type\":\"mesh_result\",\"mesh\":{\"member_id\":\"m-desk\"}"
            if let devices = test["devices"] as? [String: Any] {
                let json = String(decoding: try JSONSerialization.data(withJSONObject: devices), as: UTF8.self)
                mesh += ",\"devices\":\(json)"
            }
            let roster = try #require(MeshRoster.decode(Data((mesh + "}").utf8)), "\(name)")
            #expect(MeshDeviceJoin.accessWarning(roster.deviceAccess) == test["expect"] as? String, "\(name)")
        }
        // A devices value this build can't read is left out, not the roster.
        let odd = #"{"type":"mesh_result","mesh":{"member_id":"m-desk"},"devices":{"offered":"maybe"}}"#
        let roster = try #require(MeshRoster.decode(Data(odd.utf8)))
        #expect(roster.thisMember == "m-desk" && roster.deviceAccess == nil)
    }

    @Test func givenThisComputersSessionsShouldListEachPhonesLikeWindows() throws {
        let cases = try #require(try Self.fixture()["sessionCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let sessions = try JSONDecoder().decode(
                [MeshDeviceJoin.Session].self, from: JSONSerialization.data(withJSONObject: test["sessions"] ?? []))
            let lines = MeshDeviceJoin.sessionLines(sessions, member: test["member"] as? String ?? "")
            let expect = try #require(test["expect"] as? [[String: Any]], "\(name)")
            #expect(lines.map(\.session) == expect.map { $0["session"] as? String ?? "" }, "\(name)")
            #expect(lines.map(\.since) == expect.map { ($0["since"] as? NSNumber)?.int64Value ?? -1 }, "\(name)")
            #expect(lines.map(\.text) == expect.map { $0["text"] as? String ?? "" }, "\(name)")
        }
    }

    // Ruling 33: the SubscribeMesh stream is the sessions' only source.
    @Test func givenSessionFramesShouldReplaceTheListAndASnapshotWithoutThemKeepIt() throws {
        let one = #"{"session":"s-1","member_id":"d-a","since":5,"address":"10.0.0.2:1","via_hub":true}"#
        let session = MeshDeviceJoin.Session(session: "s-1", memberId: "d-a", since: 5, address: "10.0.0.2:1", viaHub: true)
        let frame = try Self.frame(#"{"type":"device_sessions","sessions":[\#(one)]}"#)
        #expect(frame == .deviceSessions([session]))
        #expect(MeshDeviceJoin.sessions(after: frame, current: []) == [session])
        #expect(MeshDeviceJoin.sessions(after: try Self.frame(#"{"type":"device_sessions","sessions":[]}"#), current: [session]) == [])
        #expect(MeshDeviceCatalog.apply(frame, to: [:]).isEmpty)
        #expect(!MeshMachines.rosterMayHaveChanged(frame, listed: []))
        let with = try Self.frame(
            #"{"type":"snapshot","members":[],"pending":[],"device_sessions":[\#(one)],"project_settings":{"version":0}}"#)
        #expect(MeshDeviceJoin.sessions(after: with, current: []) == [session])
        // A snapshot always carries them: one without is no frame.
        #expect(throws: DecodingError.self) {
            try Self.frame(#"{"type":"snapshot","members":[],"pending":[],"project_settings":{"version":0}}"#)
        }
        #expect(MeshDeviceJoin.sessions(after: .pending([]), current: [session]) == [session])
        // `via_hub` is a bool, always sent (ruling 33 addendum): false is direct, and anything else
        // is not a session.
        let direct = try JSONDecoder().decode(
            MeshDeviceJoin.Session.self,
            from: Data(#"{"session":"s","member_id":"d","since":1,"address":"a","via_hub":false}"#.utf8))
        #expect(!direct.viaHub)
        for other in [#""via_hub":"hub.example:443""#, #""via_hub":1"#, #""via_hub":null"#, #""x":0"#] {
            let line = #"{"session":"s","member_id":"d","since":1,"address":"a",\#(other)}"#
            #expect(throws: (any Error).self) {
                try JSONDecoder().decode(MeshDeviceJoin.Session.self, from: Data(line.utf8))
            }
        }
    }

    @Test func givenTheSharedWordsShouldUseThem() throws {
        let texts = try #require(try Self.fixture()["texts"] as? [String: String])
        let ours: [String: String] = [
            "addDevice": MeshDeviceJoin.Text.addDevice, "inviteTitle": MeshDeviceJoin.Text.inviteTitle,
            "inviteHelp": MeshDeviceJoin.Text.inviteHelp, "inviteExpires": MeshDeviceJoin.Text.inviteExpires,
            "inviteExpired": MeshDeviceJoin.Text.inviteExpired, "inviteNew": MeshDeviceJoin.Text.inviteNew,
            "inviteDone": MeshDeviceJoin.Text.inviteDone, "pendingHeader": MeshDeviceJoin.Text.pendingHeader,
            "usedAt": MeshDeviceJoin.Text.usedAt, "via": MeshDeviceJoin.Text.via,
            "pendingNotAdmin": MeshDeviceJoin.Text.pendingNotAdmin, "approve": MeshDeviceJoin.Text.approve,
            "approveTitle": MeshDeviceJoin.Text.approveTitle, "approveCompare": MeshDeviceJoin.Text.approveCompare,
            "approveCompareMachine": MeshDeviceJoin.Text.approveCompareMachine,
            "approveMachineAccess": MeshDeviceJoin.Text.approveMachineAccess,
            "approveReturningAdmin": MeshDeviceJoin.Text.approveReturningAdmin,
            "approveConfirm": MeshDeviceJoin.Text.approveConfirm, "refuse": MeshDeviceJoin.Text.refuse,
            "refuseTitle": MeshDeviceJoin.Text.refuseTitle, "refuseMessage": MeshDeviceJoin.Text.refuseMessage,
            "refuseMessageMachine": MeshDeviceJoin.Text.refuseMessageMachine,
            "refuseConfirm": MeshDeviceJoin.Text.refuseConfirm,
            "accessNotOffered": MeshDeviceJoin.Text.accessNotOffered,
            "accessDefault": MeshDeviceJoin.Text.accessDefault,
            "sessionDirect": MeshDeviceJoin.Text.sessionDirect,
            "sessionViaHub": MeshDeviceJoin.Text.sessionViaHub,
        ]
        #expect(ours == texts)
    }

    static let ipad = MeshDeviceJoin.Pending(
        memberId: "d-abcdefgh23456712", name: "iPad", at: 1_900_000_000, expiresAt: 1_900_086_400, via: "m-desk")
    static let ipadJSON =
        #"{"member_id":"d-abcdefgh23456712","name":"iPad","at":1900000000,"expires_at":1900086400,"via":"m-desk"}"#

    static func frame(_ json: String) throws -> MeshDeviceCatalog.StreamMessage {
        try JSONDecoder().decode(MeshDeviceCatalog.StreamMessage.self, from: Data(json.utf8))
    }

    @Test func givenTheInviteReplyShouldReadIt() {
        let invite = Data(#"{"type":"mesh_invite_result","payload":"{\"type\":\"pu-mesh-invite\"}","expires_at":1900000300}"#.utf8)
        #expect(MeshDeviceJoin.Invite.decode(invite)
            == .init(payload: #"{"type":"pu-mesh-invite"}"#, expiresAt: 1_900_000_300))
        let refused = Data(#"{"type":"error","code":"NOT_ADMIN","message":"x"}"#.utf8)
        #expect(MeshDeviceJoin.Invite.decode(refused) == nil)
    }

    // Ruling 31: the SubscribeMesh stream is the pending list's only source.
    @Test func givenAPendingFrameShouldReplaceTheWholeList() throws {
        let frame = try Self.frame(#"{"type":"pending","pending":[\#(Self.ipadJSON)]}"#)
        #expect(frame == .pending([Self.ipad]))
        let other = MeshDeviceJoin.Pending(memberId: "d-zzzzzzzz", name: "Old", at: 1, expiresAt: 2, via: "m-desk")
        #expect(MeshDeviceJoin.pending(after: frame, current: [other]) == [Self.ipad])
        #expect(MeshDeviceJoin.pending(after: try Self.frame(#"{"type":"pending","pending":[]}"#), current: [other]) == [])
        #expect(MeshDeviceCatalog.apply(frame, to: [:]).isEmpty)
        #expect(!MeshMachines.rosterMayHaveChanged(frame, listed: []))
    }

    @Test func givenASnapshotShouldTakeItsPendingListAndRefuseOneWithout() throws {
        let with = try Self.frame(
            #"{"type":"snapshot","members":[],"pending":[\#(Self.ipadJSON)],"device_sessions":[],"project_settings":{"version":0}}"#)
        #expect(with == .snapshot([], pending: [Self.ipad], sessions: [], projectSettings: ProjectSettings()))
        #expect(MeshDeviceJoin.pending(after: with, current: []) == [Self.ipad])
        #expect(throws: DecodingError.self) {
            try Self.frame(#"{"type":"snapshot","members":[],"device_sessions":[],"project_settings":{"version":0}}"#)
        }
        let event = MeshDeviceCatalog.StreamMessage.event(.init(memberId: "m-a", state: "ok", since: 2))
        #expect(MeshDeviceJoin.pending(after: event, current: [Self.ipad]) == [Self.ipad])
    }

    @Test func givenThisMachinesOwnJoinShouldReadItLikeWindows() throws {
        let cases = try #require(try Self.fixture()["joiningCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let frame = try JSONDecoder().decode(
                MeshDeviceCatalog.StreamMessage.self,
                from: JSONSerialization.data(withJSONObject: test["frame"] ?? [:]))
            let expect = try (test["expect"] as? [String: Any]).map {
                try JSONDecoder().decode(
                    MeshDeviceJoin.Joining.self, from: JSONSerialization.data(withJSONObject: $0))
            }
            #expect(frame == .joining(expect), "\(name)")
            #expect(MeshDeviceJoin.joining(after: frame, current: nil) == expect, "\(name)")
            #expect(MeshDeviceJoin.joining(after: .pending([]), current: expect) == expect, "\(name)")
        }
    }

    @Test func givenATimeShouldSayItAsLocalHoursAndMinutes() throws {
        let utc = try #require(TimeZone(identifier: "UTC"))
        #expect(MeshDeviceJoin.time(1_900_000_000, timeZone: utc) == "17:46")
        #expect(MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.approveCompare, fingerprint: "d-kzvwo7", time: "17:46")
            == "Check that the phone shows d-kzvwo7 before you approve. Invite used at 17:46.")
    }

    @Test func givenTheOtherDeviceRequestsShouldEncodeAsTheDaemonReadsThem() throws {
        func json(_ request: DaemonRequest) throws -> NSDictionary {
            try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary)
        }
        #expect(try json(.meshInvite(for: .device)) == ["type": "mesh_invite", "for": "device"])
        #expect(try json(.meshInvite(for: .computer)) == ["type": "mesh_invite", "for": "computer"])
        #expect(try json(.meshJoin(code: "pu-x")) == ["type": "mesh_join", "code": "pu-x"])
        #expect(try json(.meshApprove(member: "m-x")) == ["type": "mesh_approve", "member": "m-x"])
        #expect(try json(.meshRefuse(member: "d-x")) == ["type": "mesh_refuse", "member": "d-x"])
        // C51: a computer's restart, update and wake.
        #expect(try json(.meshRestart(member: "m-x")) == ["type": "mesh_restart", "member": "m-x"])
        #expect(try json(.meshUpdate(member: "m-x")) == ["type": "mesh_update", "member": "m-x"])
        #expect(try json(.meshWake(member: "m-x")) == ["type": "mesh_wake", "member": "m-x"])
    }
}
