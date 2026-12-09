import Foundation
import Testing

@testable import PurePoint

// Upstream divergence per checkout (MESH-DIVERGE, contract C16). The fixtures are the same JSON
// the Windows tests read (ui/src/model/checkoutDivergence.test.ts). Pure model: runs in both targets.

private struct DivergenceTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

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

private func identity(branch: String? = "main", upstream: UpstreamStatus?) -> ProjectIdentity {
    ProjectIdentity(
        projectId: "p-abcdefghijklmnop", remoteKey: "github.com/o/r", currentBranch: branch, head: "0123",
        upstream: upstream)
}

@MainActor
private func checkout(_ root: String, machine: UUID? = nil, identity: ProjectIdentity) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: DivergenceTestWorkspaceService(), registry: nil,
        endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    project.applyIdentity(identity)
    return project
}

@MainActor
private func machine(_ name: String, projects: [ProjectState]) -> MachineState {
    let machine = MachineState(
        machine: Machine(name: name, sshHost: name), appState: nil, registry: nil,
        snapshots: MachineCheckoutSnapshotStore(defaults: nil))
    machine.replaceProjectsForTesting(projects)
    machine.setStateForTesting(.connected(.running))
    return machine
}

/// The main checkout rows of the one project, Local first.
@MainActor
private func checkoutRows(local: ProjectState, remote: ProjectState? = nil) throws -> [SidebarRowPresentation] {
    let machines = remote.map { [machine("studio", projects: [$0])] } ?? []
    let nodes = SidebarTree.build(projects: [local], machines: machines, workspacesByProject: [:], localName: "Mac")
    let project = try #require(nodes.first)
    return project.children.filter { if case .project = $0.kind { true } else { false } }
        .map { $0.presentation(isExpanded: true) }
}

@Suite(.serialized)
@MainActor
struct CheckoutDivergenceTests {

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

    // MARK: - Row

    @Test func givenACheckoutAheadOrBehindShouldShowArrowsWithTheRefAndAsOf() throws {
        let upstream = UpstreamStatus(upstreamRef: "origin/main", ahead: 2, behind: 3, fetchedAtMs: fetchedAt)
        let row = try #require(try checkoutRows(local: checkout("/a", identity: identity(upstream: upstream))).first)
        let asOf = CheckoutDivergence.formatDate(Date(timeIntervalSince1970: 1_765_238_400))
        #expect(row.notes.contains(.init(text: "↑2 ↓3", tone: .quiet)))
        #expect(row.tooltip == "/a\n2 ahead, 3 behind origin/main, as of " + asOf)
        #expect(row.accessibilityLabel.contains(", 2 ahead, 3 behind origin/main, as of " + asOf))
    }

    @Test func givenOnlyOneCountNonZeroShouldStillShowBothArrows() {
        #expect(CheckoutDivergence.note(.init(upstreamRef: "origin/main", ahead: 0, behind: 4), showsUpToDate: false) == "↑0 ↓4")
        #expect(CheckoutDivergence.note(.init(upstreamRef: "origin/main", ahead: 1, behind: 0), showsUpToDate: false) == "↑1 ↓0")
    }

    @Test func givenALoneCheckoutUpToDateShouldShowNothing() throws {
        let upstream = UpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 0, fetchedAtMs: fetchedAt)
        let row = try #require(try checkoutRows(local: checkout("/a", identity: identity(upstream: upstream))).first)
        #expect(row.notes.isEmpty)
        #expect(row.tooltip == "/a")
        #expect(!row.accessibilityLabel.contains("origin/main"))
    }

    @Test func givenTheSameBranchAtTwoLocationsShouldAlwaysShowEachRowsState() throws {
        let even = UpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 0, fetchedAtMs: fetchedAt)
        let behind = UpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 5, fetchedAtMs: fetchedAt)
        let rows = try checkoutRows(
            local: checkout("/a", identity: identity(upstream: even)),
            remote: checkout("/srv/a", machine: UUID(), identity: identity(upstream: behind)))
        #expect(rows.count == 2)
        #expect(rows[0].notes.contains(.init(text: "Up to date", tone: .quiet)))
        #expect(rows[0].accessibilityLabel.contains("Up to date with origin/main, as of "))
        #expect(rows[1].notes.contains(.init(text: "↑0 ↓5", tone: .quiet)))
    }

    @Test func givenDifferentBranchesAtTwoLocationsShouldNotShowUpToDate() throws {
        let even = UpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 0)
        let rows = try checkoutRows(
            local: checkout("/a", identity: identity(upstream: even)),
            remote: checkout("/srv/a", machine: UUID(), identity: identity(branch: "feature/x", upstream: even)))
        #expect(rows.allSatisfy { $0.notes.isEmpty })
    }

    @Test func givenADaemonWithoutUpstreamShouldShowNothingEvenWhenTheBranchIsShared() throws {
        let rows = try checkoutRows(
            local: checkout("/a", identity: identity(upstream: nil)),
            remote: checkout("/srv/a", machine: UUID(), identity: identity(upstream: nil)))
        #expect(rows.allSatisfy { $0.notes.isEmpty && !$0.accessibilityLabel.contains("ahead") })
    }

    @Test func givenARepositoryThatNeverFetchedShouldSayNotFetchedYet() {
        let upstream = UpstreamStatus(upstreamRef: "origin/main", ahead: 1, behind: 0)
        #expect(CheckoutDivergence.summary(upstream) == "1 ahead, 0 behind origin/main, not fetched yet")
    }

    @Test func givenDetachedHeadsShouldNotCountAsASharedBranch() {
        let detached = ProjectIdentity(projectId: "p-x", head: "0123")
        #expect(CheckoutDivergence.sharedBranches([detached, detached, nil]).isEmpty)
        #expect(CheckoutDivergence.sharedBranches([identity(upstream: nil), identity(upstream: nil)]) == ["main"])
    }
}
