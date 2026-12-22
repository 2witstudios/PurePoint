import Foundation
import Testing
@testable import PurePoint

/// The shared mesh-grants table (docs/reference/fixtures/mesh-grants, C42–C44), which the Windows
/// vitest (meshGrantsFixture.test.ts) loads too.
struct MeshGrantsFixtureTests {
    static let url = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-grants/grants.json")

    static func fixture() throws -> [String: Any] {
        try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    static func decode<T: Decodable>(_ type: T.Type, _ value: Any) throws -> T {
        try JSONDecoder().decode(T.self, from: JSONSerialization.data(withJSONObject: value, options: .fragmentsAllowed))
    }

    @Test func givenTheSharedTableShouldHoldThePresetsAndActions() throws {
        let fixture = try Self.fixture()
        let presets = try #require(fixture["presets"] as? [String: [String]])
        #expect(presets == Dictionary(uniqueKeysWithValues: MeshGrants.Preset.allCases.map { ($0.rawValue, $0.ops) }))
        #expect(fixture["groupOps"] as? [String] == MeshGrants.groupOps)
        let actions = try #require(fixture["actions"] as? [[String: String]])
        #expect(actions.map { $0["id"] } == MeshGrants.Action.allCases.map(\.rawValue))
        for action in MeshGrants.Action.allCases {
            let row = actions.first { $0["id"] == action.rawValue }
            #expect(row?["op"] == action.op, "\(action)")
            #expect(row?["scope"] == action.scope.rawValue, "\(action)")
        }
    }

    @Test func givenTheSharedNameCasesShouldCheckNamesAsWindowsDoes() throws {
        let names = try #require(try Self.fixture()["nameCases"] as? [String: Any])
        let member = try #require(names["member"] as? String)
        let roster = try #require(names["roster"] as? [[String: String]]).map {
            (id: $0["id"] ?? "", name: $0["name"] ?? "")
        }
        let texts = try #require(try Self.fixture()["texts"] as? [String: Any])
        let cases = try #require(names["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = try #require(test["name"] as? String)
            var expected = (test["expect"] as? String).flatMap { texts[$0] as? String }
            if let holder = test["holder"] as? String, let text = expected {
                expected = MeshGrants.Text.named(text, holder)
            }
            #expect(MeshNames.problem(name: name, member: member, roster: roster) == expected, "\(name)")
        }
    }

    @Test func givenAMeshThisMachineShouldGoByItsRosterName() {
        let member = { (id: String, name: String) in
            MeshDeviceCatalog.RosterMember(id: id, kind: "computer", name: name, admin: false)
        }
        let roster = MeshRoster(thisMember: "m-mac", members: [member("m-pc", "desk"), member("m-mac", "studio")], revoked: [])
        #expect(MeshNames.localName(roster: roster, fallback: "Jono's Mac Studio") == "studio")
        #expect(MeshNames.localName(roster: .none, fallback: "Jono's Mac Studio") == "Jono's Mac Studio")
    }

    @Test func givenTheSharedCasesShouldGreyTheSameActionsAsWindows() throws {
        let cases = try #require(try Self.fixture()["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let grants: MeshGrants.Effective? = try (test["grants"] as? [String: Any]).map {
                MeshGrants.Effective(
                    all: $0["all"] as? Bool ?? false,
                    ops: try Self.decode([MeshGrants.Effective.Op].self, $0["ops"] ?? []))
            }
            var actual: [String: Any] = [:]
            for action in MeshGrants.Action.allCases {
                let refusal = MeshGrants.gate(
                    grants, action, computerName: test["computerName"] as? String, project: test["project"] as? String)
                actual[action.rawValue] = refusal.map { ["title": $0.title, "message": $0.message] } ?? NSNull()
            }
            let expected = try #require(test["expect"] as? [String: Any], "\(name)")
            #expect(NSDictionary(dictionary: actual) == NSDictionary(dictionary: expected), "\(name)")
        }
    }

    @Test func givenAPresetShouldSendTheSameGrantRequestsAsTheCLI() throws {
        let cases = try #require(try Self.fixture()["grantCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let preset = try #require(MeshGrants.Preset(rawValue: test["preset"] as? String ?? ""), "\(name)")
            let grants = MeshGrants.grants(
                preset, from: test["from"] as? String ?? "", to: test["to"] as? String ?? "",
                projects: test["projects"] as? [String])
            let actual = try grants.map { grant -> Any in
                try JSONSerialization.jsonObject(with: JSONEncoder().encode(DaemonRequest.meshGrant(grant)))
            }
            let expected = try #require(test["expect"] as? [Any], "\(name)")
            #expect(NSArray(array: actual) == NSArray(array: expected), "\(name)")
        }
    }

    @Test func givenAPolicyShouldListEachMembersGrantsLikeWindows() throws {
        let fixture = try Self.fixture()
        let policy = try #require(fixture["policy"] as? [String: Any])
        let grants = try Self.decode([MeshGrants.Grant].self, policy["grants"] ?? [])
        let names = try #require(fixture["names"] as? [String: String])
        let cases = try #require(fixture["memberGrantCases"] as? [[String: Any]])
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let rows = MeshGrants.memberGrants(grants, member: test["member"] as? String ?? "", names: names)
            let actual: [[String: Any]] = try rows.map {
                ["to": $0.to, "label": $0.label, "projects": $0.projects ?? NSNull(), "expiresAt": $0.expiresAt ?? NSNull(),
                 "ungrant": try JSONSerialization.jsonObject(with: JSONEncoder().encode(DaemonRequest.meshUngrant($0.ungrant)))]
            }
            let expected = try #require(test["expect"] as? [[String: Any]], "\(name)")
            #expect(NSArray(array: actual) == NSArray(array: expected), "\(name)")
        }
    }

    @Test func givenARefusalShouldDraftTheGrantThatAllowsItLikeWindows() throws {
        let cases = try #require(try Self.fixture()["grantDraftCases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let detail = try (test["detail"] as? [String: Any]).map { try Self.decode(MeshErrors.Detail.self, $0) }
            let draft = MeshGrants.draft(
                code: test["code"] as? String ?? "", detail: detail, thisMember: test["thisMember"] as? String)
            guard let expected = test["expect"] as? [String: Any] else {
                #expect(draft == nil, "\(name)")
                continue
            }
            let grant = try #require(draft, "\(name)")
            let actual: [String: Any] = [
                "grant": try JSONSerialization.jsonObject(with: JSONEncoder().encode(grant)),
                "request": try JSONSerialization.jsonObject(with: JSONEncoder().encode(DaemonRequest.meshGrant(grant))),
            ]
            #expect(NSDictionary(dictionary: actual) == NSDictionary(dictionary: expected), "\(name)")
        }
    }

    @Test func givenTheSharedWordsShouldUseThem() throws {
        let texts = try #require(try Self.fixture()["texts"] as? [String: Any])
        #expect(texts["grant"] as? String == MeshGrants.Text.grant)
        #expect(texts["grantTitle"] as? String == MeshGrants.Text.grantTitle)
        #expect(texts["grantTarget"] as? String == MeshGrants.Text.grantTarget)
        #expect(texts["everyComputer"] as? String == MeshGrants.Text.everyComputer)
        let presets = try #require(texts["presets"] as? [String: String])
        for preset in MeshGrants.Preset.allCases {
            #expect(presets[preset.rawValue] == MeshGrants.Text.preset(preset))
        }
        #expect(texts["revokeGrant"] as? String == MeshGrants.Text.revokeGrant)
        #expect(texts["revokeGrantTitle"] as? String == MeshGrants.Text.revokeGrantTitle)
        #expect(texts["revokeGrantMessage"] as? String == MeshGrants.Text.revokeGrantMessage)
        #expect(texts["revokeGrantConfirm"] as? String == MeshGrants.Text.revokeGrantConfirm)
        #expect(texts["draftTitle"] as? String == MeshGrants.Text.draftTitle)
        #expect(texts["draftMessage"] as? String == MeshGrants.Text.draftMessage)
        #expect(texts["draftProjects"] as? String == MeshGrants.Text.draftProjects)
        #expect(texts["draftConfirm"] as? String == MeshGrants.Text.draftConfirm)
        #expect(texts["remove"] as? String == MeshGrants.Text.remove)
        #expect(texts["removeTitle"] as? String == MeshGrants.Text.removeTitle)
        #expect(texts["removeMessage"] as? String == MeshGrants.Text.removeMessage)
        #expect(texts["removeConfirm"] as? String == MeshGrants.Text.removeConfirm)
        #expect(texts["recoveryTitle"] as? String == MeshGrants.Text.recoveryTitle)
        #expect(texts["recoveryMessage"] as? String == MeshGrants.Text.recoveryMessage)
        #expect(texts["recoveryField"] as? String == MeshGrants.Text.recoveryField)
        #expect(texts["recoveryConfirm"] as? String == MeshGrants.Text.recoveryConfirm)
        #expect(texts["restart"] as? String == MeshGrants.Text.restart)
        #expect(texts["restartTitle"] as? String == MeshGrants.Text.restartTitle)
        #expect(texts["restartMessage"] as? String == MeshGrants.Text.restartMessage)
        #expect(texts["restartConfirm"] as? String == MeshGrants.Text.restartConfirm)
        #expect(texts["update"] as? String == MeshGrants.Text.update)
        #expect(texts["updateTitle"] as? String == MeshGrants.Text.updateTitle)
        #expect(texts["updateMessage"] as? String == MeshGrants.Text.updateMessage)
        #expect(texts["updateConfirm"] as? String == MeshGrants.Text.updateConfirm)
        #expect(texts["wake"] as? String == MeshGrants.Text.wake)
        #expect(texts["rename"] as? String == MeshGrants.Text.rename)
        #expect(texts["renameTitle"] as? String == MeshGrants.Text.renameTitle)
        #expect(texts["renameMessage"] as? String == MeshGrants.Text.renameMessage)
        #expect(texts["renameField"] as? String == MeshGrants.Text.renameField)
        #expect(texts["renameConfirm"] as? String == MeshGrants.Text.renameConfirm)
        #expect(texts["nameEmpty"] as? String == MeshGrants.Text.nameEmpty)
        #expect(texts["nameSpace"] as? String == MeshGrants.Text.nameSpace)
        #expect(texts["nameColon"] as? String == MeshGrants.Text.nameColon)
        #expect(texts["nameReserved"] as? String == MeshGrants.Text.nameReserved)
        #expect(texts["nameTaken"] as? String == MeshGrants.Text.nameTaken)
        #expect(texts["notAdmin"] as? String == MeshGrants.Text.notAdmin)
    }

    @Test func givenAnEffectiveGrantsReplyShouldReadItAndGivenAnyOtherNone() {
        let reply = Data(#"{"type":"mesh_effective_grants_result","member_id":"m-s","ops":[{"op":"spawn","projects":["p-a"]},{"op":"kill"}]}"#.utf8)
        #expect(MeshGrants.Effective.decode(reply)
            == .init(all: false, ops: [.init(op: "spawn", projects: ["p-a"]), .init(op: "kill")]))
        #expect(MeshGrants.Effective.decode(Data(#"{"type":"mesh_effective_grants_result","member_id":"m-s","all":true}"#.utf8))
            == .init(all: true, ops: []))
        #expect(MeshGrants.Effective.decode(Data(#"{"type":"error","code":"PARSE_ERROR","message":"x"}"#.utf8)) == nil)
    }

    @Test func givenEffectiveGrantsShouldAllowComputerActionsOnlyWhenGrantedOnTheWholeComputer() {
        let granted = MeshGrants.Effective(all: false, ops: [.init(op: "daemon_restart"), .init(op: "wake", projects: ["p-a"])])
        #expect(granted.allowsOnComputer("daemon_restart"))
        #expect(!granted.allowsOnComputer("daemon_update"))
        // A project-limited grant can't allow an action on the whole computer.
        #expect(!granted.allowsOnComputer("wake"))
        #expect(MeshGrants.Effective(all: true, ops: []).allowsOnComputer("daemon_update"))
    }

    @Test func givenARosterShouldKeepItsGrantsAndKnowWhetherThisComputerIsAnAdmin() throws {
        let json = #"{"type":"mesh_result","mesh":{"member_id":"m-me","policy_version":3},"policy":{"members":[{"id":"m-me","kind":"computer","name":"desk","admin":true},{"id":"m-a","kind":"computer","name":"studio"}],"grants":[{"from":"m-a","to":"*computers","ops":["spawn"]},{"from":"m-a","to":7}]}}"#
        let roster = try #require(MeshRoster.decode(Data(json.utf8)))
        // The malformed second grant is left out, not the whole roster.
        #expect(roster.grants == [MeshGrants.Grant(from: "m-a", to: "*computers", ops: ["spawn"])])
        #expect(roster.isAdmin)
        var member = roster
        member.thisMember = "m-a"
        #expect(!member.isAdmin)
        // A grant change is a policy apply: refusals waiting for one probe again.
        var regranted = roster
        regranted.grants = []
        #expect(regranted.isPolicyApply(after: roster))
    }

    @Test func givenTheMeshRequestsShouldEncodeAsTheDaemonReadsThem() throws {
        func json(_ request: DaemonRequest) throws -> NSDictionary {
            try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary)
        }
        #expect(try json(.meshEffectiveGrants(member: "m-s")) == ["type": "mesh_effective_grants", "member": "m-s"])
        #expect(try json(.meshRevoke(member: "m-s")) == ["type": "mesh_revoke", "member": "m-s"])
        #expect(try json(.meshRevoke(member: "m-s", recoveryKey: "paper"))
            == ["type": "mesh_revoke", "member": "m-s", "recovery_key": "paper"])
        #expect(try json(.meshUngrant(.init(
            from: "m-s", to: "*computers", exact: .init(from: "m-s", to: "*computers", ops: ["spawn"]))))
            == ["type": "mesh_ungrant", "from": "m-s", "to": "*computers", "exact": [
                "from": "m-s", "to": "*computers", "ops": ["spawn"], "projects": NSNull(), "expires_at": NSNull(),
            ]])
    }
}
