import Foundation
import Observation

/// How much agents in each role may do with the apps on one computer (Settings › Computer use). A
/// level chosen here is written into the role's file, which stays the only place that says it.
@MainActor
@Observable
final class ComputerRolesState {
    /// What went wrong last.
    struct Failure: Equatable {
        let title: String
        let message: String
        /// It was a choice that failed: the person makes it again themselves.
        var isChange = false
    }

    /// Nil until they are read.
    private(set) var roles: [ListedRole]?
    private(set) var failure: Failure?
    /// A change is on its way: no other may start.
    private(set) var isChanging = false
    private(set) var projects: [RoleProject] = []

    @ObservationIgnored private let send: (DaemonRequest) async throws -> DaemonResponse
    /// Counts readings, so one that a newer one overtook doesn't show.
    @ObservationIgnored private var asked = 0

    init(send: @escaping (DaemonRequest) async throws -> DaemonResponse) { self.send = send }

    func load(_ projects: [RoleProject]) async {
        self.projects = projects
        await read()
    }

    /// The person has read what went wrong.
    func dismissFailure() async {
        failure = nil
        await read()
    }

    /// `trust` nil: what the computer allows.
    func choose(_ trust: ComputerTrust?, for listed: ListedRole) async {
        await change(
            .roleTrustSet(
                projectRoot: listed.projectRoot, name: listed.role.name, digest: listed.role.digest, trust: trust))
    }

    /// Approves the role as it was shown.
    func approve(_ listed: ListedRole) async {
        await change(
            .roleApprove(projectRoot: listed.projectRoot, name: listed.role.name, digest: listed.role.digest))
    }

    private func change(_ request: DaemonRequest) async {
        guard !isChanging else { return }
        isChanging = true
        defer { isChanging = false }
        do {
            _ = try await list(request)
            failure = nil
        } catch {
            failure = Failure(title: "That wasn’t saved", message: error.localizedDescription, isChange: true)
        }
        // Also after a refusal: the file may have changed meanwhile.
        await read()
    }

    private func read() async {
        asked += 1
        let mine = asked
        var answers: [(project: RoleProject, roles: [RoleInfo])] = []
        var problem: String?
        for project in projects {
            do {
                answers.append((project, try await list(.roleList(projectRoot: project.root))))
            } catch {
                if error is CancellationError { return }
                problem = problem ?? error.localizedDescription
            }
        }
        guard mine == asked else { return }
        roles = answers.isEmpty && problem != nil ? nil : ListedRole.all(answers)
        if let problem { failure = Failure(title: "Couldn’t read all your roles", message: problem) }
    }

    private func list(_ request: DaemonRequest) async throws -> [RoleInfo] {
        let response = try await send(request)
        guard case .roleList(let roles) = response else { throw AgentControlFailure(response) }
        return roles
    }
}
