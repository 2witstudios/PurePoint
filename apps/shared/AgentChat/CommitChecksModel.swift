import Foundation
import Observation

// A project's commit checks: commands that must pass before Git commits or pushes. The project's
// `.pu/config.yaml` lists them; each machine says which are on.

nonisolated struct CommitChecks: Decodable, Equatable, Sendable {
    enum Phase: String, Codable, CaseIterable, Sendable {
        case beforeCommit = "before_commit"
        case beforePush = "before_push"

        var title: String {
            switch self {
            case .beforeCommit: "Before commit"
            case .beforePush: "Before push"
            }
        }
    }

    enum Hooks: String, Decodable, Sendable {
        case installed
        case customHooksPath = "custom_hooks_path"
        case notInstalled = "not_installed"
    }

    struct Check: Decodable, Equatable, Sendable {
        let phase: Phase
        /// Empty when the project's file names none.
        let command: String
        let timeoutSecs: Int
        let enabled: Bool
        /// Why it can't run. While on, it blocks the commit or push.
        let error: String?
        /// One that can't run can only be turned off.
        var canSwitch: Bool { !command.isEmpty && (enabled || error == nil) }

        private enum CodingKeys: String, CodingKey {
            case phase, command, enabled, error
            case timeoutSecs = "timeout_secs"
        }

        /// How long it may take: "10 min", "90 sec".
        var limit: String { timeoutSecs % 60 == 0 ? "\(timeoutSecs / 60) min" : "\(timeoutSecs) sec" }
    }

    let hooks: Hooks
    let checks: [Check]

    /// Why Git doesn't run the checks that are on. While none is, there is nothing to install.
    var problem: String? {
        guard checks.contains(where: \.enabled) else { return nil }
        return switch hooks {
        case .installed: nil
        case .customHooksPath: "Not installed: this project has its own Git hooks folder."
        case .notInstalled: "Not installed: Git won't run these."
        }
    }

    func checks(_ phase: Phase) -> [Check] { checks.filter { $0.phase == phase } }
}

nonisolated enum CommitChecksRequest: Equatable, Sendable {
    case get
    case set(CommitChecks.Phase, command: String, enabled: Bool)
}

/// One project's checks as Settings shows and switches them.
@MainActor
@Observable
final class CommitChecksState {
    private(set) var checks: CommitChecks?
    private(set) var error: String?
    private(set) var isChanging = false

    @ObservationIgnored private let ask: (CommitChecksRequest) async throws -> CommitChecks

    init(ask: @escaping (CommitChecksRequest) async throws -> CommitChecks) { self.ask = ask }

    func load() async { await send(.get) }

    func set(_ check: CommitChecks.Check, enabled: Bool) async {
        guard !isChanging else { return }
        isChanging = true
        defer { isChanging = false }
        await send(.set(check.phase, command: check.command, enabled: enabled))
    }

    private func send(_ request: CommitChecksRequest) async {
        do {
            checks = try await ask(request)
            error = nil
        } catch {
            if !Task.isCancelled { self.error = error.localizedDescription }
        }
    }
}
