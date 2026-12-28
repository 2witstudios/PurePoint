import Foundation
import Observation

extension WhoseAgent {
    /// What it is and where, with its ID: an agent can name itself.
    var about: String {
        var parts = [terminal == true ? WhoseWords.terminal : WhoseWords.agent, project.map(Roles.plainText) ?? WhoseWords.home]
        if let from { parts.append(WhoseWords.from.replacingOccurrences(of: "<name>", with: Roles.plainText(from))) }
        if let saidOn { parts.append(WhoseWords.saidOn.replacingOccurrences(of: "<name>", with: Roles.plainText(saidOn))) }
        return (parts + [id]).joined(separator: " · ")
    }
}

extension WhoseAgents {
    var why: String { lost ? WhoseWords.lost : WhoseWords.unknown }

    /// The button's words while `mine` are chosen.
    func answer(_ mine: Int) -> String {
        if mine == 0 { return WhoseWords.none }
        return mine == agents.count ? WhoseWords.all : WhoseWords.chosen
    }
}

/// "Which of these are yours?": it waits in Settings, and never comes up by itself.
@MainActor
@Observable
final class WhoseAgentsState {
    /// Nil until the daemon has answered.
    private(set) var current: WhoseAgents?
    /// Why the last answer wasn't taken.
    private(set) var failure: String?
    private(set) var isSaving = false
    /// Nothing is chosen for the person.
    var chosen: Set<String> = []

    @ObservationIgnored private let send: (DaemonRequest) async throws -> DaemonResponse
    /// Counts requests, so an answer that a newer one overtook doesn't show.
    @ObservationIgnored private var asked = 0

    init(send: @escaping (DaemonRequest) async throws -> DaemonResponse) {
        self.send = send
    }

    #if os(macOS)
    convenience init() {
        let client = DaemonEndpoint.local.makeClient()
        self.init {
            try await DaemonLifecycle.ensureDaemon()
            return try await client.send($0)
        }
    }
    #endif

    /// What there is to ask, or to take back; nil while there is nothing.
    var open: WhoseAgents? { current.flatMap { $0.agents.isEmpty && ($0.notMine ?? []).isEmpty ? nil : $0 } }

    /// Reads it again and again while it is on screen: an agent can become unknown, or be answered for
    /// elsewhere.
    func follow(every pause: Duration = .seconds(15)) async {
        failure = nil
        while !Task.isCancelled {
            // What can't be read is tried again; the page says itself that the daemon doesn't answer.
            if !isSaving { _ = await run(.agentsWhose) }
            try? await Task.sleep(for: pause)
        }
    }

    /// Those that are chosen are the person's, and the others that were shown aren't.
    func answer() async {
        guard let ids = open?.agents.map(\.id), !ids.isEmpty else { return }
        await say(mine: ids.filter(chosen.contains), notMine: ids.filter { !chosen.contains($0) })
    }

    /// One of which the person said that it isn't theirs is, after all.
    func takeBack(_ agent: WhoseAgent) async { await say(mine: [agent.id], notMine: []) }

    private func say(mine: [String], notMine: [String]) async {
        guard !isSaving else { return }
        isSaving = true
        let refused = await run(.agentsSayWhose(mine: mine, notMine: notMine))
        // One that is asked about again later isn't chosen already.
        if refused == nil { chosen.subtract(mine + notMine) }
        // One of them may be gone.
        if refused != nil { _ = await run(.agentsWhose) }
        failure = refused
        isSaving = false
    }

    /// Why it wasn't answered; nil when it was.
    private func run(_ request: DaemonRequest) async -> String? {
        asked += 1
        let mine = asked
        do {
            let response = try await send(request)
            guard case .agentsWhose(let answer) = response else { throw AgentControlFailure(response) }
            if mine == asked, current != answer { current = answer }
            return nil
        } catch {
            return error.localizedDescription
        }
    }
}
