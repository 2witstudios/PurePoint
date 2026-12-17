import Foundation
import Testing

@testable import PurePoint

// A checkout's upstream on the wire (contract C16). Pure model: runs in both targets.

/// C16 fixture: two roots, one ahead 2 and behind 3 of `origin/main`, one with no upstream.
private let pushFixture = #"""
    {"type":"projects_changed","projects":["/a","/b"],"identities":[
      {"project_root":"/a","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
       "head":"0123","upstream":{"upstream_ref":"origin/main","ahead":2,"behind":3,"fetched_at_ms":1765238400000}},
      {"project_root":"/b","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
       "head":"0123"}]}
    """#

/// C16 fixture: an upstream with a negative count reads as no upstream, and the identity stays.
private let malformedFixture = #"""
    {"type":"projects_changed","projects":["/a"],"identities":[
      {"project_root":"/a","project_id":"p-abcdefghijklmnop","current_branch":"main",
       "upstream":{"upstream_ref":"origin/main","ahead":-1,"behind":0}}]}
    """#

private let fetchedAt: UInt64 = 1_765_238_400_000

@Suite(.serialized)
@MainActor
struct UpstreamStatusTests {

    // MARK: - Wire

    @Test func givenAnIdentityPushWithUpstreamShouldDecodeIt() throws {
        guard case .projectsChanged(_, let identities?) = DaemonClient.parse(Data(pushFixture.utf8)) else {
            Issue.record("projects_changed did not decode")
            return
        }
        let upstream = try #require(identities["/a"]?.upstream)
        #expect(upstream == UpstreamStatus(upstreamRef: "origin/main", ahead: 2, behind: 3, fetchedAtMs: fetchedAt))
        #expect(upstream.fetchedAt == Date(timeIntervalSince1970: 1_765_238_400))
        // An older daemon, or a checkout with no upstream, omits the field.
        #expect(identities["/b"]?.upstream == nil)
        #expect(identities["/b"]?.currentBranch == "main")
    }

    @Test func givenAMalformedUpstreamShouldReadItAsAbsentAndKeepTheIdentity() throws {
        guard case .projectsChanged(_, let identities?) = DaemonClient.parse(Data(malformedFixture.utf8)) else {
            Issue.record("projects_changed did not decode")
            return
        }
        let identity = try #require(identities["/a"])
        #expect(identity.upstream == nil)
        #expect(identity.projectId == "p-abcdefghijklmnop")
    }
}
