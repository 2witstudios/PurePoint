import XCTest
@testable import PurePoint

/// The address rule (LANP-1) mesh invites check their routes with, shared with the bridge and the iPad.
final class MeshAddressRuleTests: XCTestCase {
    private struct Vector: Decodable {
        let host: String; var hostClass: String?
        enum CodingKeys: String, CodingKey { case host, hostClass = "class" }
    }
    private struct Vectors: Decodable { let accept: [Vector]; let reject: [Vector] }
    /// The bridge's table, read from the repository rather than copied into the test bundle.
    private func vectors() throws -> Vectors {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("address-rule/vectors.json")
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: url.path),
                          "vectors.json is read from the source checkout; run on a simulator or the Mac")
        return try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
    }
    private static func wss(_ host: String) -> String { "wss://" + (host.contains(":") ? "[" + host + "]" : host) + ":8787/v1" }

    func testGivenSharedVectorsShouldAcceptAndRejectExactlyAsTheBridge() throws {
        let table = try vectors()
        XCTAssertFalse(table.accept.isEmpty || table.reject.isEmpty)
        for vector in table.accept {
            XCTAssertEqual(MeshAddressRule.hostClass(vector.host)?.rawValue, vector.hostClass, "accept " + vector.host)
            XCTAssertNotNil(MeshAddressRule.url(Self.wss(vector.host)), "accept URL for " + vector.host)
        }
        for vector in table.reject {
            XCTAssertNil(MeshAddressRule.hostClass(vector.host), "reject " + vector.host)
            XCTAssertNil(MeshAddressRule.url(Self.wss(vector.host)), "reject URL for " + vector.host)
        }
    }
    func testGivenEndpointURLShouldKeepSchemePathAndNoCredentialsOrQuery() {
        XCTAssertNotNil(MeshAddressRule.url("ws://192.168.1.20:8787/v1"))
        XCTAssertNotNil(MeshAddressRule.url("wss://[fd12:3456:789a::42]:8787/v1"))
        XCTAssertNotNil(MeshAddressRule.url("wss://studio.local:8787/v1"))
        XCTAssertNil(MeshAddressRule.url("https://192.168.1.20:8787/v1"))
        XCTAssertNil(MeshAddressRule.url("wss://192.168.1.20:8787/v2"))
        XCTAssertNil(MeshAddressRule.url("wss://user:pw@192.168.1.20:8787/v1"))
        XCTAssertNil(MeshAddressRule.url("wss://192.168.1.20:8787/v1?x=1"))
        XCTAssertNil(MeshAddressRule.url("wss://192.168.1.20:8787/v1#x"))
        XCTAssertNil(MeshAddressRule.url("wss://[fe80::1]:8787/v1"))
    }
    func testGivenNumericLookingPublicHostnameShouldBeRejected() {
        for host in ["100.64.1.2.attacker.example", "100.attacker.64.1.2", "100..64.1.2", "100.064.1.2", "100.63.1.2", "100.128.1.2", "100.64.1.256"] {
            XCTAssertNil(MeshAddressRule.url("ws://" + host + "/v1"))
        }
        XCTAssertNotNil(MeshAddressRule.url("ws://100.64.0.1/v1"))
        XCTAssertNotNil(MeshAddressRule.url("ws://100.127.255.254/v1"))
    }
    func testGivenUnsafeEndpointShouldRejectPublicAndWildcardHosts() {
        XCTAssertNotNil(MeshAddressRule.url("ws://100.100.1.2:8787/v1"))
        XCTAssertNotNil(MeshAddressRule.url("wss://mac.example.ts.net/v1"))
        XCTAssertNil(MeshAddressRule.url("ws://0.0.0.0:8787/v1"))
        XCTAssertNil(MeshAddressRule.url("ws://example.com/v1"))
    }
    /// Moved from the iPhone's standalone logic checks.
    func testGivenLogicCheckHostsShouldAcceptPrivateAndRejectPublic() {
        XCTAssertNotNil(MeshAddressRule.url("ws://100.100.1.2:8787/v1"))
        XCTAssertNil(MeshAddressRule.url("ws://0.0.0.0/v1"))
        XCTAssertNil(MeshAddressRule.url("ws://example.com/v1"))
        for host in ["100.64.1.2.attacker.example", "100.attacker.64.1.2", "100..64.1.2", "100.064.1.2", "100.63.1.2", "100.128.1.2", "100.64.1.256"] {
            XCTAssertNil(MeshAddressRule.url("ws://" + host + "/v1"), "Reject public or malformed IPv4 hosts")
        }
        for host in ["100.64.0.1", "100.127.255.254"] { XCTAssertNotNil(MeshAddressRule.url("ws://" + host + "/v1")) }
        for host in ["192.168.1.20", "10.0.0.1", "172.16.0.1", "studio.local", "[fd12:3456:789a::42]"] { XCTAssertNotNil(MeshAddressRule.url("wss://" + host + ":8787/v1"), "Accept private-network and .local hosts") }
        for host in ["169.254.10.20", "[fe80::1]", "8.8.8.8", "a.b.local", "127.0.0.2"] { XCTAssertNil(MeshAddressRule.url("wss://" + host + ":8787/v1"), "Reject link-local, public and malformed hosts") }
    }
}
