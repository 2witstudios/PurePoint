import XCTest
@testable import PurePoint

// MARK: - C28: the shared machine-address table (MESH-ISSUE.31)

/// docs/reference/fixtures/machine-address/addresses.json, also loaded by pu-core's
/// `machine_address` tests (which the CLI uses), so the phone parses and resolves pasted
/// addresses exactly as the CLI does.
final class MachineAddressFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/machine-address/addresses.json")

    private func fixture() throws -> [String: Any] {
        // The fixture is read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        let data = try Data(contentsOf: Self.fixtureURL)
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    func testGivenTheSharedTableShouldAcceptEachAddress() throws {
        let table = try fixture()
        let parse = try XCTUnwrap(table["parse"] as? [String: Any])
        let accept = try XCTUnwrap(parse["accept"] as? [[String: String]])
        XCTAssertFalse(accept.isEmpty)
        for row in accept {
            let arg = try XCTUnwrap(row["arg"])
            let address = try XCTUnwrap(MachineAddress.parse(arg), "\(arg) is an address")
            XCTAssertEqual(address.machine, row["machine"], arg)
            XCTAssertEqual(address.id, row["id"], arg)
            XCTAssertEqual(address.kind.rawValue, row["kind"], arg)
        }
    }

    func testGivenTheSharedTableShouldRejectEachNonAddress() throws {
        let table = try fixture()
        let parse = try XCTUnwrap(table["parse"] as? [String: Any])
        let reject = try XCTUnwrap(parse["reject"] as? [[String: String]])
        XCTAssertFalse(reject.isEmpty)
        for row in reject {
            let arg = try XCTUnwrap(row["arg"])
            XCTAssertNil(MachineAddress.parse(arg), "\(arg): \(row["why"] ?? "")")
        }
    }

    func testGivenTheSharedTableShouldResolveEachCase() throws {
        let table = try fixture()
        let resolve = try XCTUnwrap(table["resolve"] as? [String: Any])
        let placesByName = try XCTUnwrap(resolve["places"] as? [String: [String: Any]])
        let cases = try XCTUnwrap(resolve["cases"] as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        for row in cases {
            let name = try XCTUnwrap(row["name"] as? String)
            let machine = try XCTUnwrap(row["machine"] as? String)
            let places = try Self.places(try XCTUnwrap(placesByName[try XCTUnwrap(row["places"] as? String)]))
            let expect = try XCTUnwrap(row["expect"] as? [String: Any])
            let result = MachineAddress.resolve(machine, in: places)
            if let code = expect["error"] as? String {
                guard case let .failure(unresolved) = result else { XCTFail("\(name): expected \(code), got \(result)"); continue }
                XCTAssertEqual(unresolved.code, code, name)
                for part in expect["contains"] as? [String] ?? [] {
                    XCTAssertTrue(unresolved.message.contains(part), "\(name): \(unresolved.message) lacks \(part)")
                }
                for part in expect["excludes"] as? [String] ?? [] {
                    XCTAssertFalse(unresolved.message.contains(part), "\(name): \(unresolved.message) has \(part)")
                }
                continue
            }
            let target: MachineTarget
            switch expect["target"] as? String {
            case "local": target = .local
            case "mesh":
                target = .mesh(memberID: try XCTUnwrap(expect["member_id"] as? String),
                               name: try XCTUnwrap(expect["name"] as? String),
                               shadowsSSH: try XCTUnwrap(expect["shadows_ssh"] as? Bool))
            case "ssh": target = .ssh(name: try XCTUnwrap(expect["name"] as? String))
            default: XCTFail("\(name): unknown target \(String(describing: expect["target"]))"); continue
            }
            XCTAssertEqual(result, .success(target), name)
        }
    }

    func testGivenTheSharedTableShouldAllowMachineFlagOnlyForTheSameComputer() throws {
        let table = try fixture()
        let rows = try XCTUnwrap(table["flag"] as? [[String: Any]])
        XCTAssertFalse(rows.isEmpty)
        for row in rows {
            let flag = try XCTUnwrap(row["flag"] as? String), arg = try XCTUnwrap(row["address"] as? String)
            let address = try XCTUnwrap(MachineAddress.parse(arg))
            XCTAssertEqual(address.machineFlagConflict(flag) == nil, try XCTUnwrap(row["ok"] as? Bool), "\(flag) beside \(arg)")
        }
    }

    private static func places(_ json: [String: Any]) throws -> MachinePlaces {
        let ssh = try XCTUnwrap(json["ssh"] as? [[String: Any]]).map { machine in
            MachinePlaces.SSHMachine(name: try XCTUnwrap(machine["name"] as? String),
                                     memberID: machine["member_id"] as? String,
                                     trusted: machine["trusted"] as? Bool ?? false)
        }
        guard let me = json["me"] as? String else { return MachinePlaces(mesh: nil, ssh: ssh) }
        let roster = try XCTUnwrap(json["roster"] as? [[String: String]]).map { member in
            MeshRosterMember(id: try XCTUnwrap(member["id"]),
                             kind: try XCTUnwrap(MeshRosterMember.Kind(rawValue: try XCTUnwrap(member["kind"]))),
                             name: try XCTUnwrap(member["name"]))
        }
        return MachinePlaces(mesh: MachinePlaces.Mesh(me: me, roster: roster), ssh: ssh)
    }
}

// MARK: - C28: what the table leaves to each client

final class MachineAddressTests: XCTestCase {
    private let mesh = MachinePlaces(
        mesh: MachinePlaces.Mesh(me: "m-me", roster: [
            MeshRosterMember(id: "m-me", kind: .computer, name: "laptop"),
            MeshRosterMember(id: "m-studio", kind: .computer, name: "studio"),
        ]),
        ssh: [MachinePlaces.SSHMachine(name: "studio")])

    func testGivenAMeshComputerThatShadowsAnSSHMachineShouldSaySoOnce() {
        let target = try? MachineAddress.resolve("studio", in: mesh).get()
        XCTAssertEqual(target?.note,
                       "note: studio is both a mesh computer (m-studio) and an SSH machine that is another computer; using the mesh computer")
        XCTAssertNil(MachineTarget.local.note)
        XCTAssertNil(MachineTarget.ssh(name: "studio").note)
    }

    func testGivenAnUnknownNameShouldNameEveryPlaceItLooked() {
        guard case let .failure(unresolved) = MachineAddress.resolve("nowhere", in: mesh) else { return XCTFail("resolved") }
        XCTAssertEqual(unresolved.message,
                       "no computer is called \"nowhere\": looked in the mesh roster (laptop, studio) and the SSH machines (studio); `local` means this computer")
    }

    func testGivenAMachineFlagThatDisagreesShouldNameBoth() {
        XCTAssertEqual(MachineAddress.parse("mini:ag-x")?.machineFlagConflict("studio"),
                       "--machine studio and the address mini:ag-x name different computers; use one of them")
    }

    func testGivenNonASCIIIDCharactersShouldNotBeAnAddress() {
        XCTAssertNil(MachineAddress.parse("mini:ag-é"))
        XCTAssertNil(MachineAddress.parse("mini:wt-١٢"))
        XCTAssertNil(MachineAddress.parse("mini\u{0007}:ag-x"))
    }
}

// MARK: - C17: member IDs

final class MeshMemberIDTests: XCTestCase {
    /// pu-core's identity test key: the uncompressed point `04 01 02 … 40`.
    private let samplePoint = Data([0x04] + (1...64).map { UInt8($0) })

    func testGivenRFC4648VectorsShouldEncodeLowercaseBase32() {
        for (input, expected) in [("", ""), ("f", "my"), ("fo", "mzxq"), ("foo", "mzxw6"),
                                  ("foob", "mzxw6yq"), ("fooba", "mzxw6ytb"), ("foobar", "mzxw6ytboi")] {
            XCTAssertEqual(MeshMemberID.base32Lower(Data(input.utf8)), expected, input)
        }
    }

    func testGivenPuCoresSampleKeyShouldDeriveTheSameIDs() throws {
        // pu-core: machine_id_from_spki(sample_spki()) == "m-cvmlefwxx7jt253v"; `d-` and `x-` use
        // the same 16 characters (member_id_from_spki, mesh_id_from_spki).
        let spki = try XCTUnwrap(MeshMemberID.p256SPKI(x963: samplePoint))
        XCTAssertEqual(spki.count, 91)
        XCTAssertEqual(MeshMemberID.derive(.computer, spki: spki), "m-cvmlefwxx7jt253v")
        XCTAssertEqual(MeshMemberID.derive(.device, spki: spki), "d-cvmlefwxx7jt253v")
        XCTAssertEqual(MeshMemberID.derive(.mesh, spki: spki), "x-cvmlefwxx7jt253v")
    }

    func testGivenAPointThatIsNotUncompressedP256ShouldHaveNoSPKI() {
        XCTAssertNil(MeshMemberID.p256SPKI(x963: samplePoint.dropLast()))
        XCTAssertNil(MeshMemberID.p256SPKI(x963: Data([0x02] + samplePoint.dropFirst())))
    }
}

// MARK: - C28 rulings 10 and 12: roster names

final class MeshMemberNameTests: XCTestCase {
    func testGivenRosterNamesShouldApplyTheCLIRule() {
        for (name, problem) in [("iphone", nil), ("Jono-iPhone", nil), ("", .empty), ("  ", .empty),
                                ("ph\u{0007}one", .empty), ("local", .reserved), ("LOCAL", .reserved),
                                (" Local ", .reserved), ("my:phone", .colon), ("my phone", .whitespace),
                                ("my\u{00A0}phone", .whitespace)] as [(String, MeshMemberName.Problem?)] {
            XCTAssertEqual(MeshMemberName.problem(name), problem, name.debugDescription)
        }
    }
}
