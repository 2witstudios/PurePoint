import XCTest
@testable import PurePoint

/// The shared mesh-errors table (docs/reference/fixtures/mesh-errors, C43) on the iPhone. The app
/// compiles the macOS model (purepoint-macos/Models/MeshErrors.swift) as it is, so the phone, the
/// desktop (MeshErrorsFixtureTests on macOS) and Windows (meshErrorsFixture.test.ts) present a
/// refusal from one table. The fixture's `probe` block is the desktop's health probe of mesh
/// computers (MeshProbe in MeshMachines.swift), which the phone does not run.
final class PhoneMeshErrorsFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // PurePointTests
        .deletingLastPathComponent()  // purepoint-mobile
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-errors/errors.json")

    private func fixture() throws -> [String: Any] {
        // The fixture is read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        let data = try Data(contentsOf: Self.fixtureURL)
        return try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
    }

    private static func json(_ action: MeshErrors.Action?) -> Any {
        switch action {
        case nil: return NSNull()
        case let .grant(label, copy): return ["kind": "grant", "label": label, "copy": copy]
        case let .askAdmin(label): return ["kind": "ask_admin", "label": label]
        case let .retry(label): return ["kind": "retry", "label": label]
        }
    }

    func testGivenTheSharedTableShouldHoldExactlyItsRows() throws {
        let table = try fixture()
        let codes = try XCTUnwrap(table["codes"] as? [[String: Any]])
        XCTAssertEqual(codes.map { $0["code"] as? String }, MeshErrors.table.map(\.code))
        for (expected, row) in zip(codes, MeshErrors.table) {
            var actual: [String: Any] = [
                "code": row.code, "title": row.title, "message": row.message, "offline": row.offline,
                "retry": row.retry.rawValue, "action": Self.json(row.action),
            ]
            if row.grantable { actual["grantable"] = true }
            if row.securityEvent { actual["securityEvent"] = true }
            if row.removesMeshRows { actual["removesMeshRows"] = true }
            if let byWhose = row.messageWhose { actual["messageWhose"] = ["self": byWhose.current, "peer": byWhose.peer] }
            if let ungrantable = row.messageUngrantable { actual["messageUngrantable"] = ungrantable }
            if row.devicesOnly { actual["devicesOnly"] = true }
            if let unnamed = row.unnamed { actual["unnamed"] = unnamed }
            XCTAssertEqual(NSDictionary(dictionary: actual), NSDictionary(dictionary: expected), row.code)
        }
    }

    func testGivenTheSharedCasesShouldPresentThemLikeEveryClient() throws {
        let table = try fixture()
        let cases = try XCTUnwrap(table["cases"] as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        for presentation in cases {
            let name = presentation["name"] as? String ?? "?"
            let code = try XCTUnwrap(presentation["code"] as? String, name)
            let detail = try (presentation["detail"] as? [String: Any]).map {
                try JSONDecoder().decode(MeshErrors.Detail.self, from: JSONSerialization.data(withJSONObject: $0))
            }
            let names = presentation["names"] as? [String: String] ?? [:]
            let nameOf = { (id: String) in names[id] ?? id }
            let actual: Any = MeshErrors.present(
                code: code, computerName: presentation["computerName"] as? String, detail: detail,
                nameOf: nameOf
            ).map { shown -> [String: Any] in
                ["title": shown.title, "message": shown.message, "action": Self.json(shown.action),
                 "offline": shown.offline, "retry": shown.retry.rawValue,
                 "line": MeshErrors.line(code: code, computerName: presentation["computerName"] as? String, detail: detail, nameOf: nameOf)
                    ?? NSNull()]
            } ?? NSNull()
            XCTAssertEqual(NSArray(array: [actual]), NSArray(array: [presentation["expect"] ?? NSNull()]), name)
        }
    }
}
