import Foundation
import Observation

/// What a machine's page says about updating it (C8), the same on Mac, iPad and Windows
/// (docs/reference/fixtures/machine-update/page.json).
nonisolated enum MachineUpdatePage {
    enum Words {
        static let downloading = "Downloading…"
        static let installing = "Installing…"
        static let restarting = "Restarting…"
        static let done = "Updated to <version>"
        static let current = "Already up to date"
        static let failed = "Couldn't update. <reason>"
        static let again = "Try Again"
        static let starting = "Starting the update…"
        static let started = "Update started. The version on <name> can't report progress."
        static let silent = "<name> hasn't answered for 3 minutes, so whether it updated isn't known."
        static let installs = "<name> installs the latest release, then restarts PurePoint."
        static let agentOne = "1 agent will stop. You can resume it afterwards."
        static let agentMany = "<count> agents will stop. You can resume them afterwards."
        static let terminalOne = "1 terminal will close."
        static let terminalMany = "<count> terminals will close."
        static let unknownRuns = "Agents and terminals running there will stop."
        static let unsavedFileOne = "A file open in PurePoint on <name> has unsaved changes. Save it there, then try again."
        static let unsavedFileMany =
            "<count> files open in PurePoint on <name> have unsaved changes. Save them there, then try again."
        static let unsavedKey =
            "PurePoint on <name> shows a recovery key that hasn't been saved. Save it there, then try again."
    }

    /// What an update stops on a machine: sessions that can be resumed, and ones that end (C13).
    struct Running: Equatable, Sendable {
        var agents = 0
        var terminals = 0

        init(agents: Int = 0, terminals: Int = 0) {
            (self.agents, self.terminals) = (agents, terminals)
        }

        /// Nil from a machine too old to say.
        init?(_ stats: MachineStats) {
            guard let agents = stats.agentsResumable, let terminals = stats.agentsEnding else { return nil }
            self.init(agents: agents, terminals: terminals)
        }
    }

    /// The question's text before `name` updates; `running` is nil when it didn't say.
    static func question(_ running: Running?, name: String) -> String {
        var parts = [Words.installs.replacingOccurrences(of: "<name>", with: name)]
        if let running {
            if running.agents > 0 { parts.append(counted(running.agents, Words.agentOne, Words.agentMany)) }
            if running.terminals > 0 { parts.append(counted(running.terminals, Words.terminalOne, Words.terminalMany)) }
        } else {
            parts.append(Words.unknownRuns)
        }
        return parts.joined(separator: " ")
    }

    /// Why the app on `name` can't be replaced now (C12), nil when nothing would be lost. It says how
    /// many files and never which: another machine shows it.
    static func unsaved(files: Int, recoveryKey: Bool, name: String) -> String? {
        var parts: [String] = []
        if recoveryKey { parts.append(Words.unsavedKey) }
        if files > 0 { parts.append(counted(files, Words.unsavedFileOne, Words.unsavedFileMany)) }
        guard !parts.isEmpty else { return nil }
        return parts.joined(separator: " ").replacingOccurrences(of: "<name>", with: name)
    }

    private static func counted(_ count: Int, _ one: String, _ many: String) -> String {
        count == 1 ? one : many.replacingOccurrences(of: "<count>", with: "\(count)")
    }

    struct Shown: Equatable, Sendable {
        var text: String
        var tone = MachinesPage.Tone.off
        /// Progress is under way: Update isn't offered meanwhile.
        var running = false
        /// Offers Try Again.
        var again = false
    }

    /// How long a finished update stays on the page, in seconds.
    static let kept: Int64 = 24 * 60 * 60

    /// What the page says of `update`, nil once it ended more than a day ago.
    static func shown(_ update: UpdateState, now: Int64) -> Shown? {
        if update.phase.isOver, now - update.updatedAt > kept { return nil }
        switch update.phase {
        case .downloading: return Shown(text: Words.downloading, running: true)
        case .installing: return Shown(text: Words.installing, running: true)
        case .restarting: return Shown(text: Words.restarting, running: true)
        case .done:
            guard let version = update.toVersion, version != update.fromVersion else {
                return Shown(text: Words.current, tone: .ok)
            }
            return Shown(text: updated(to: version), tone: .ok)
        case .failed: return failed(update.message ?? "")
        }
    }

    static func updated(to version: String) -> String {
        Words.done.replacingOccurrences(of: "<version>", with: version)
    }

    static func failed(_ reason: String) -> Shown {
        Shown(
            text: Words.failed.replacingOccurrences(of: "<reason>", with: reason)
                .trimmingCharacters(in: .whitespaces),
            tone: .error, again: true)
    }
}

/// The updates asked of other machines, and how each is going, for as long as the app runs: a page left
/// and opened again still says it. A Mac asks through its own daemon, an iPad on its session with the
/// machine.
@MainActor @Observable
final class MachineUpdates {
    enum Ask: Equatable, Sendable { case update, status }

    /// Where an update stands, as far as this app knows.
    private enum Stage: Equatable {
        case asking
        /// The machine, which ran `version`, refused or couldn't be asked. `lost` when its answer never
        /// came, so the update may have run all the same.
        case refused(String, version: String?, lost: Attempt?)
        /// It started on a version that can't report progress (v0.19), which was `version`.
        case unreported(version: String?)
        case known(UpdateState)
        /// It was `known`, and hasn't answered for a while since.
        case silent
    }

    /// One asking, to tell the record it started from an earlier one.
    private struct Attempt: Equatable {
        /// The last record known of the machine before.
        let previous: String?
        /// Unix seconds here.
        let asked: Int64

        /// The clocks of two machines may differ a little.
        func started(_ update: UpdateState) -> Bool {
            update.id != previous && update.startedAt >= asked - 60
        }
    }

    private var stages: [String: Stage] = [:]
    /// The last record heard of each machine.
    @ObservationIgnored private var records: [String: String] = [:]
    /// Counts what was asked of each machine: an answer to anything but the last is old.
    @ObservationIgnored private var asked: [String: Int] = [:]
    @ObservationIgnored private var following: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private let send: (Ask, String) async throws -> DaemonResponse
    @ObservationIgnored private let now: () -> ContinuousClock.Instant
    @ObservationIgnored private let sleep: (Duration) async throws -> Void

    /// How often a running update is asked about: less often once the machine has been silent for
    /// longer than a restart takes, which the page then says.
    static let interval: Duration = .seconds(2)
    static let silentInterval: Duration = .seconds(15)
    static let silentAfter: Duration = .seconds(180)
    /// This Mac's daemon asked the machine, and doesn't know what became of it. Any other error is a no.
    private static let lostAnswer: Set = ["ANSWER_LOST", "TIMEOUT"]

    init(
        send: @escaping (Ask, String) async throws -> DaemonResponse,
        now: @escaping () -> ContinuousClock.Instant = { .now },
        sleep: @escaping (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    ) {
        self.send = send
        self.now = now
        self.sleep = sleep
    }

    /// What `member`'s page says, nil when there is nothing to say. `version` is what it runs now.
    func shown(_ member: String, name: String, version: String? = nil, now: Date = Date()) -> MachineUpdatePage.Shown? {
        typealias Words = MachineUpdatePage.Words
        func named(_ words: String) -> String { words.replacingOccurrences(of: "<name>", with: name) }
        /// It got to another version since: a failure is no longer news.
        func movedOn(from before: String?) -> Bool {
            if let version, let before { return version != before }
            return false
        }
        switch stages[member] {
        case nil: return nil
        case .asking: return .init(text: Words.starting, running: true)
        case .refused(let reason, let before, _): return movedOn(from: before) ? nil : MachineUpdatePage.failed(reason)
        case .unreported(let before):
            if let version, movedOn(from: before) {
                return .init(text: MachineUpdatePage.updated(to: version), tone: .ok)
            }
            return .init(text: named(Words.started))
        case .known(let update):
            if update.phase == .failed, movedOn(from: update.fromVersion) { return nil }
            return MachineUpdatePage.shown(update, now: Int64(now.timeIntervalSince1970))
        case .silent: return .init(text: named(Words.silent), tone: .warn, again: true)
        }
    }

    /// Asks `member`, which runs `version`, to update, and follows it.
    func start(_ member: String, version: String? = nil) async {
        if stages[member] == .asking { return }
        following.removeValue(forKey: member)?.cancel()
        asked[member, default: 0] += 1
        stages[member] = .asking
        let attempt = Attempt(previous: records[member], asked: Int64(Date().timeIntervalSince1970))
        do {
            switch try await send(.update, member) {
            case .updateStatus(_, let update?): apply(update, to: member)
            case .updateStatus(_, nil), .ok: stages[member] = .unreported(version: version)
            case .error(let code, let message, _):
                if Self.lostAnswer.contains(code) {
                    await recover(attempt, of: member, version: version, reason: message)
                } else {
                    stages[member] = .refused(message, version: version, lost: nil)
                }
            default: await recover(attempt, of: member, version: version, reason: MachinesPage.Words.answerUnread)
            }
        } catch {
            await recover(attempt, of: member, version: version, reason: error.localizedDescription)
        }
    }

    /// The answer was lost, for `reason`, and the update may have started all the same, or be over by now.
    private func recover(_ attempt: Attempt, of member: String, version: String?, reason: String) async {
        if case .updateStatus(_, let update?)? = try? await send(.status, member),
            !update.phase.isOver || attempt.started(update) {
            apply(update, to: member)
        } else {
            stages[member] = .refused(reason, version: version, lost: attempt)
        }
    }

    /// Reads how `member`'s last update went, as its page opens. Without an answer the page says what
    /// it said before.
    func check(_ member: String) async {
        guard stages[member] != .asking, following[member] == nil else { return }
        asked[member, default: 0] += 1
        let mine = asked[member]
        guard case .updateStatus(_, let update?)? = try? await send(.status, member) else { return }
        // Asked for one, or read again, meanwhile: that is the newer word, even if it is over by now.
        guard asked[member] == mine else { return }
        // So is a refusal, unless this is how the update went whose answer was lost.
        if case .refused(_, _, let lost) = stages[member], update.phase.isOver, lost?.started(update) != true {
            records[member] = update.id
            return
        }
        apply(update, to: member)
    }

    private func apply(_ update: UpdateState, to member: String) {
        stages[member] = .known(update)
        records[member] = update.id
        guard !update.phase.isOver, following[member] == nil else { return }
        following[member] = Task { [weak self] in await self?.follow(member) }
    }

    /// Asks until the update is over.
    private func follow(_ member: String) async {
        var answered = now()
        var silent = false
        while true {
            do { try await sleep(silent ? Self.silentInterval : Self.interval) } catch { return }
            let reply = try? await send(.status, member)
            guard !Task.isCancelled else { return }
            if case .updateStatus(_, let update?)? = reply {
                answered = now()
                silent = false
                stages[member] = .known(update)
                records[member] = update.id
                guard !update.phase.isOver else { break }
            } else if !silent, now() - answered > Self.silentAfter {
                silent = true
                stages[member] = .silent
            }
        }
        following[member] = nil
    }
}
