import Foundation
import Observation

/// How much agents may do with the apps on one computer, and the person's rules there
/// (Settings › Computer use). Only what that computer's daemon answered is ever shown as chosen.
@MainActor
@Observable
final class ComputerUseState {
    /// What went wrong last, and what to do again.
    struct Failure: Equatable {
        enum Step: Equatable { case load, choose(ComputerTrust), neverAsk(Bool), add(NewComputerRule), remove(id: String) }
        let step: Step
        let message: String
        /// A change was refused or lost, so what is shown still counts.
        var isChange: Bool { step != .load }
    }

    /// Nil until the daemon has answered.
    private(set) var current: ComputerUse?
    private(set) var failure: Failure?
    /// A change is on its way: no other may start.
    private(set) var isChanging = false

    /// Tools are being started to ask whether they can be held to a level.
    private(set) var isAsking = false

    @ObservationIgnored private let send: (DaemonRequest) async throws -> DaemonResponse
    /// Counts requests, so an answer that a newer one overtook doesn't show.
    @ObservationIgnored private var asked = 0

    /// How much agents in each role may do there.
    let roles: ComputerRolesState

    init(send: @escaping (DaemonRequest) async throws -> DaemonResponse) {
        self.send = send
        roles = ComputerRolesState(send: send)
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

    func load() async {
        guard !isChanging else { return }
        await run(.load)
        await askTools()
    }

    /// Reads it again and again while it is on screen: a phone, a terminal or a card in a chat changes it
    /// too.
    func follow(every pause: Duration = .seconds(15)) async {
        await load()
        while !Task.isCancelled {
            try? await Task.sleep(for: pause)
            guard !Task.isCancelled else { return }
            if !isChanging, !isAsking { await run(.load) }
        }
    }

    /// Nobody starts a tool at Off, so whether it can be held isn't known until it is asked here.
    private func askTools() async {
        guard !isAsking, let tools = current?.toAsk, !tools.isEmpty else { return }
        isAsking = true
        for tool in tools { _ = try? await send(.ownToolTry(name: tool.name)) }
        isAsking = false
        if !isChanging { await run(.load) }
    }

    func choose(_ trust: ComputerTrust) async { await change(.choose(trust)) }
    func neverAsk(_ on: Bool) async { await change(.neverAsk(on)) }
    /// Why it wasn't added, for the form that asked; nil when it was.
    func add(_ rule: NewComputerRule) async -> String? {
        guard !isChanging else { return "Another change is being saved. Try again in a moment." }
        await change(.add(rule))
        guard let refused = failure, refused.step == .add(rule) else { return nil }
        failure = nil
        return refused.message
    }
    func remove(ruleId: String) async { await change(.remove(id: ruleId)) }

    /// What failed, once more.
    func retry() async {
        guard let step = failure?.step else { return }
        if step == .load { await load() } else { await change(step) }
    }

    private func change(_ step: Failure.Step) async {
        guard !isChanging else { return }
        isChanging = true
        await run(step)
        isChanging = false
        await askTools()
    }

    private func run(_ step: Failure.Step) async {
        asked += 1
        let mine = asked
        let request: DaemonRequest =
            switch step {
            case .load: .computerTrust
            case .choose(let trust): .computerTrustSet(trust)
            case .neverAsk(let on): .neverAskSet(on)
            case .add(let rule): .computerRuleAdd(rule)
            case .remove(let id): .computerRuleRemove(id: id)
            }
        do {
            let response = try await send(request)
            guard case .computerTrust(let answer) = response else { throw AgentControlFailure(response) }
            guard mine == asked else { return }
            if current != answer { current = answer }
            // What a change failed with stays on screen until the next one, whatever is read meanwhile.
            if let last = failure, step != .load || !last.isChange { failure = nil }
        } catch {
            guard mine == asked, !(error is CancellationError) else { return }
            // Its last time was used, or somebody else took it back: what was wanted is so.
            if case .remove = step, (error as? AgentControlFailure)?.code == "RULE_GONE" {
                failure = nil
                return await run(.load)
            }
            if step == .load, failure?.isChange == true { return }
            failure = Failure(step: step, message: error.localizedDescription)
        }
    }
}
