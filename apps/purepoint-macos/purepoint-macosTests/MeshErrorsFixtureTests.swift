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
            if let ungrantable = row.messageUngrantable { actual["messageUngrantable"] = ungrantable }
            if let byWhose = row.messageWhose { actual["messageWhose"] = ["self": byWhose.current, "peer": byWhose.peer] }
            if row.devicesOnly { actual["devicesOnly"] = true }
            if let unnamed = row.unnamed { actual["unnamed"] = unnamed }
            #expect(NSDictionary(dictionary: actual) == NSDictionary(dictionary: expected), "\(row.code)")
        }
    }

    @Test func givenAMachineTooOldForARequestShouldSayItNeedsANewerPurePoint() {
        let unknown = "unknown variant `agent_triggers_get`, expected one of `health`"
        #expect(MeshErrors.refusalText(code: "PARSE_ERROR", message: unknown)
            == "That machine needs a newer PurePoint to work with this machine.")
        #expect(MeshErrors.refusalText(code: "PARSE_ERROR", message: "missing field `id`") == "missing field `id`")
        #expect(MeshErrors.refusalText(code: "IO_ERROR", message: unknown) == unknown)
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
            #expect(NSArray(array: [actual]) == NSArray(array: [presentation["expect"] ?? NSNull()]), "\(name)")
        }
    }

    /// The probe block: what a mesh computer's health probe got, its verdict and when to probe
    /// next, the same tables as Windows (C41, C43).
    @Test func givenTheSharedProbeCasesShouldGiveTheSameVerdictsAndRetries() throws {
        let probe = try #require(try Self.fixture()["probe"] as? [String: Any])
        #expect((probe["strikesBeforeOffline"] as? Int) == MeshProbe.strikesBeforeOffline)
        let texts = try #require(probe["texts"] as? [String: String])
        #expect(texts == [
            "noAnswer": MeshProbe.Text.noAnswer, "localDaemonDown": MeshProbe.Text.localDaemonDown,
            "noEndpoint": MeshProbe.Text.noEndpoint,
        ])
        let cases = try #require(probe["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for test in cases {
            let name = test["name"] as? String ?? "?"
            let memberId = try #require(test["memberId"] as? String)
            let given = try #require(test["outcome"] as? [String: Any], "\(name)")
            let outcome: MeshProbe.Outcome
            if let reply = given["reply"] {
                outcome = MeshProbe.outcome(reply: try JSONSerialization.data(withJSONObject: reply), memberId: memberId)
            } else if given["transport"] as? String == "connect_failed" {
                outcome = .local(localDaemonRunning: given["localDaemon"] as? String == "running")
            } else {
                outcome = .noAnswer
            }
            let expected = try #require(test["expect"] as? [String: Any], "\(name)")
            #expect(NSDictionary(dictionary: Self.json(outcome)) == NSDictionary(dictionary: expected["outcome"] as? [String: Any] ?? [:]), "\(name)")
            let previous = try #require(MeshProbe.Previous(rawValue: test["previous"] as? String ?? ""), "\(name)")
            let verdict = MeshProbe.verdict(
                outcome, computerName: test["computerName"] as? String ?? "", previous: previous,
                strikes: test["strikes"] as? Int ?? 0)
            var actual: [String: Any] = ["outcome": Self.json(outcome), "verdict": verdict.kind.rawValue, "retry": verdict.retry.rawValue]
            if verdict.kind == .offline {
                actual["title"] = verdict.title ?? NSNull()
                actual["message"] = verdict.message ?? NSNull()
            }
            #expect(NSDictionary(dictionary: actual) == NSDictionary(dictionary: expected), "\(name)")
        }
    }

    static func json(_ outcome: MeshProbe.Outcome) -> [String: Any] {
        switch outcome {
        case .answered(let version): ["kind": "answered", "protocolVersion": version]
        case .refused(let code, _): ["kind": "refused", "code": code]
        case .local(let running): ["kind": "local", "localDaemon": running ? "running" : "stopped"]
        case .noAnswer: ["kind": "no_answer"]
        }
    }
}
