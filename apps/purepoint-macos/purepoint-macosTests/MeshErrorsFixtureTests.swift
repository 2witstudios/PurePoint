import Foundation
import Testing
@testable import PurePoint

/// The shared mesh-errors table (docs/reference/fixtures/mesh-errors, C43), which the Windows
/// vitest (meshErrorsFixture.test.ts) loads too.
struct MeshErrorsFixtureTests {
    static let url = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-errors/errors.json")

    static func fixture() throws -> [String: Any] {
        try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    static func json(_ action: MeshErrors.Action?) -> Any {
        switch action {
        case nil: NSNull()
        case .grant(let label, let copy): ["kind": "grant", "label": label, "copy": copy]
        case .askAdmin(let label): ["kind": "ask_admin", "label": label]
        case .retry(let label): ["kind": "retry", "label": label]
        }
    }

    @Test func givenTheSharedTableShouldHoldExactlyItsRows() throws {
        let codes = try #require(try Self.fixture()["codes"] as? [[String: Any]])
        #expect(codes.map { $0["code"] as? String } == MeshErrors.table.map(\.code))
        for (expected, row) in zip(codes, MeshErrors.table) {
            var actual: [String: Any] = [
                "code": row.code, "title": row.title, "message": row.message, "offline": row.offline,
                "retry": row.retry.rawValue, "action": Self.json(row.action),
            ]
            if row.grantable { actual["grantable"] = true }
            if row.securityEvent { actual["securityEvent"] = true }
            if row.removesMeshRows { actual["removesMeshRows"] = true }
            if let byWhose = row.messageWhose { actual["messageWhose"] = ["self": byWhose.current, "peer": byWhose.peer] }
            if row.devicesOnly { actual["devicesOnly"] = true }
            #expect(NSDictionary(dictionary: actual) == NSDictionary(dictionary: expected), "\(row.code)")
        }
    }

    @Test func givenTheSharedCasesShouldPresentThemLikeWindows() throws {
        let cases = try #require(try Self.fixture()["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for presentation in cases {
            let name = presentation["name"] as? String ?? "?"
            let code = try #require(presentation["code"] as? String)
            let detail = try (presentation["detail"] as? [String: Any]).map {
                try JSONDecoder().decode(MeshErrors.Detail.self, from: JSONSerialization.data(withJSONObject: $0))
            }
            let actual: Any = MeshErrors.present(
                code: code, computerName: presentation["computerName"] as? String, detail: detail
            ).map { shown -> [String: Any] in
                ["title": shown.title, "message": shown.message, "action": Self.json(shown.action),
                 "offline": shown.offline, "retry": shown.retry.rawValue]
            } ?? NSNull()
            #expect(NSArray(array: [actual]) == NSArray(array: [presentation["expect"] ?? NSNull()]), "\(name)")
        }
    }
}
