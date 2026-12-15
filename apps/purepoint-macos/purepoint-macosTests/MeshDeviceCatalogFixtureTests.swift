import Foundation
import Testing
@testable import PurePoint

/// The shared mesh-devices table (docs/reference/fixtures/mesh-devices, C44), which the Windows
/// vitest (meshDeviceCatalogFixture.test.ts) loads too.
struct MeshDeviceCatalogFixtureTests {
    static let url = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-devices/devices.json")

    static func catalog(_ input: [String: Any]) throws -> MeshDeviceCatalog.Catalog {
        let roster = (input["roster"] as? [[String: Any]] ?? []).map {
            MeshDeviceCatalog.RosterMember(
                id: $0["id"] as? String ?? "", kind: $0["kind"] as? String ?? "", name: $0["name"] as? String ?? "",
                admin: $0["admin"] as? Bool ?? false, certNotAfter: ($0["cert_not_after"] as? NSNumber)?.int64Value)
        }
        let ssh = (input["ssh"] as? [[String: Any]] ?? []).map {
            MeshDeviceCatalog.SSHMachine(
                id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "", host: $0["host"] as? String ?? "",
                machineId: $0["machineId"] as? String)
        }
        let phones = (input["lanpPhones"] as? [[String: Any]] ?? []).map {
            MeshDeviceCatalog.LanpPhone(id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "")
        }
        var entries: [String: MeshDeviceCatalog.Entry] = [:]
        for message in input["stream"] as? [Any] ?? [] {
            let decoded = try JSONDecoder().decode(
                MeshDeviceCatalog.StreamMessage.self, from: JSONSerialization.data(withJSONObject: message))
            entries = MeshDeviceCatalog.apply(decoded, to: entries)
        }
        return MeshDeviceCatalog.build(
            thisMember: input["thisMember"] as? String, thisName: input["thisName"] as? String ?? "",
            roster: roster, ssh: ssh, lanpPhones: phones, entries: entries)
    }

    static func json(_ catalog: MeshDeviceCatalog.Catalog) -> [String: Any] {
        func value(_ v: Any?) -> Any { v ?? NSNull() }
        return [
            "computers": catalog.computers.map { row -> [String: Any] in
                [
                    "id": row.id, "memberId": value(row.memberId), "name": row.name, "source": row.source.rawValue,
                    "admin": row.admin, "certNotAfter": value(row.certNotAfter), "state": value(row.state?.rawValue),
                    "checking": row.checking, "route": value(row.route?.rawValue), "address": value(row.address),
                    "rttMs": value(row.rttMs), "since": value(row.since), "lastSeen": value(row.lastSeen),
                    "daemonVersion": value(row.daemonVersion), "policyVersion": value(row.policyVersion),
                    "tried": row.tried.map {
                        ["candidate": $0.candidate, "skipped": $0.skipped, "route": value($0.route?.rawValue)]
                    },
                    "error": value(row.error.map { ["code": $0.code, "message": $0.message] }),
                    "offline": row.offline, "sshHost": value(row.sshHost),
                ]
            },
            "devices": catalog.devices.map { row -> [String: Any] in
                [
                    "id": row.id, "memberId": value(row.memberId), "name": row.name, "source": row.source.rawValue,
                    "admin": row.admin, "certNotAfter": value(row.certNotAfter), "note": value(row.note),
                ]
            },
        ]
    }

    @Test func givenTheSharedCasesShouldBuildTheRowsLikeWindows() throws {
        let fixture = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: Self.url)) as? [String: Any])
        let cases = try #require(fixture["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for input in cases {
            let name = input["name"] as? String ?? "?"
            var expected = try #require(input["expect"] as? [String: Any], "\(name)")
            expected["text"] = nil
            #expect(NSDictionary(dictionary: Self.json(try Self.catalog(input))) == NSDictionary(dictionary: expected), "\(name)")
        }
    }

    /// The words Settings › Devices shows for each computer row (the fixture's `expect.text`, at
    /// `textNow`), so both platforms say the same thing.
    @Test func givenTheSharedCasesShouldWordTheRowsLikeWindows() throws {
        let fixture = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: Self.url)) as? [String: Any])
        let now = Date(timeIntervalSince1970: try #require((fixture["textNow"] as? NSNumber)?.doubleValue))
        let cases = try #require(fixture["cases"] as? [[String: Any]])
        for input in cases {
            let name = input["name"] as? String ?? "?"
            let expected = try #require((input["expect"] as? [String: Any])?["text"] as? [[String: Any]], "\(name)")
            let actual: [[String: Any]] = try Self.catalog(input).computers.map { row in
                [
                    "id": row.id, "state": MeshDeviceText.state(row) ?? NSNull(),
                    "problem": MeshDeviceText.problem(row) ?? NSNull(),
                    "details": MeshDeviceText.details(row, now: now), "tried": MeshDeviceText.tried(row) ?? NSNull(),
                ]
            }
            #expect(NSArray(array: actual) == NSArray(array: expected), "\(name)")
        }
    }

    @Test func givenAnEventShouldReplaceItsMembersWholeEntryAndLeaveTheRest() {
        let first = MeshDeviceCatalog.Entry(memberId: "m-a", state: "ok", since: 1)
        let second = MeshDeviceCatalog.Entry(memberId: "m-b", state: "ok", route: "direct", rttMs: 4, since: 1)
        let entries = MeshDeviceCatalog.apply(
            .event(MeshDeviceCatalog.Entry(memberId: "m-b", state: "unreachable", since: 2)),
            to: ["m-a": first, "m-b": second])
        #expect(entries["m-a"] == first)
        // No partial merge: the old route and round trip are gone.
        #expect(entries["m-b"] == MeshDeviceCatalog.Entry(memberId: "m-b", state: "unreachable", since: 2))
    }
}
