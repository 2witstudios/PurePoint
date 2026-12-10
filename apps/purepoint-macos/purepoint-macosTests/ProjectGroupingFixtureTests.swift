import Foundation
import Testing

@testable import PurePoint

// The shared project grouping table (MESH-ISSUE.17): docs/reference/fixtures/project-grouping,
// also loaded by the Windows vitest (projectGroupingFixture.test.ts), the phone bridge tests
// (project-grouping-fixture.test.js) and the iPhone tests (PhoneProjectGroupingFixtureTests), so
// the three groupings cannot drift apart again. Pure model: runs in both targets.

private struct FixtureWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

nonisolated struct ProjectGroupingFixture: Decodable, Sendable {
    nonisolated struct Computer: Decodable, Sendable {
        let id: String
        let name: String
        let `protocol`: Int?
    }

    nonisolated struct Checkout: Decodable, Sendable {
        let computer: String
        let root: String
        /// Oldest first; nil is an entry with no identity fields.
        let reports: [ProjectIdentity?]
    }

    nonisolated struct ExpectedCheckout: Decodable, Sendable, Equatable, CustomStringConvertible {
        let computer: String
        let root: String
        let branchTitle: String?
        let gitIdentityError: String?
        let fetchesBase: Bool
        let upstreamRef: String?

        var description: String {
            "\(computer):\(root) branch=\(branchTitle ?? "nil") error=\(gitIdentityError ?? "nil") fetches=\(fetchesBase) upstream=\(upstreamRef ?? "nil")"
        }
    }

    nonisolated struct ExpectedProject: Decodable, Sendable, Equatable, CustomStringConvertible {
        /// The project ID, or nil when the project is keyed by its one checkout.
        let key: String?
        let title: String
        let remoteKey: String?
        let noRemote: Bool
        let checkouts: [ExpectedCheckout]

        var description: String {
            "\(key ?? "legacy") \"\(title)\" remote=\(remoteKey ?? "nil") noRemote=\(noRemote) \(checkouts)"
        }
    }

    nonisolated struct Case: Decodable, Sendable, CustomTestStringConvertible {
        let name: String
        let computers: [Computer]
        let checkouts: [Checkout]
        let expect: [ExpectedProject]

        var testDescription: String { name }
    }

    let cases: [Case]

    static func load() throws -> ProjectGroupingFixture {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // purepoint-macosTests
            .deletingLastPathComponent()  // purepoint-macos
            .deletingLastPathComponent()  // apps
            .deletingLastPathComponent()  // repository root
            .appendingPathComponent("docs/reference/fixtures/project-grouping/grouping.json")
        return try JSONDecoder().decode(ProjectGroupingFixture.self, from: Data(contentsOf: url))
    }

    static var allCases: [Case] { (try? load().cases) ?? [] }
}

@Suite(.serialized)
@MainActor
struct ProjectGroupingFixtureTests {

    @Test func givenTheSharedFixtureShouldLoadItsCases() throws {
        #expect(try !ProjectGroupingFixture.load().cases.isEmpty)
    }

    @Test(arguments: ProjectGroupingFixture.allCases)
    func givenTheSharedFixtureShouldGroupLikeEveryClient(_ fixture: ProjectGroupingFixture.Case) {
        let ids = Dictionary(uniqueKeysWithValues: fixture.computers.map { ($0.id, UUID()) })
        let names = Dictionary(uniqueKeysWithValues: ids.map { ($0.value, $0.key) })
        let protocols = Dictionary(uniqueKeysWithValues: fixture.computers.map { (ids[$0.id]!, $0.protocol) })
        let checkouts = fixture.checkouts.map { checkout -> ProjectCheckout in
            let machineId = ids[checkout.computer]!
            let project = ProjectState(
                projectRoot: checkout.root, service: FixtureWorkspaceService(), registry: nil,
                endpoint: .machine(machineId), host: UnavailableProjectHost())
            for report in checkout.reports { project.applyIdentity(report) }
            let name = fixture.computers.first { $0.id == checkout.computer }!.name
            return ProjectCheckout(project: project, location: CheckoutLocation(machineId: machineId, name: name))
        }
        let actual = ProjectGrouping.groups(checkouts).map { group in
            ProjectGroupingFixture.ExpectedProject(
                key: group.checkouts.count == 1 && group.id == group.checkouts[0].project.key.id ? nil : group.id,
                title: group.name,
                remoteKey: group.remoteKey,
                noRemote: group.isLocalOnly,
                checkouts: group.checkouts.map { checkout in
                    let machineId = checkout.location.machineId!
                    return ProjectGroupingFixture.ExpectedCheckout(
                        computer: names[machineId]!,
                        root: checkout.project.projectRoot,
                        branchTitle: checkout.project.identity?.branchTitle,
                        gitIdentityError: checkout.project.identity?.gitIdentityError,
                        fetchesBase: WorktreeLocationPicker.fetchesBase(
                            checkout.project.identity,
                            speaksProjectPlacement: DaemonProtocol.speaksProjectPlacement(protocols[machineId] ?? nil)),
                        upstreamRef: checkout.project.identity?.upstream?.upstreamRef)
                })
        }
        #expect(actual == fixture.expect)
    }
}
