#if os(macOS)
import Foundation

/// Sparkle's question at one step, answered once: by the person at this Mac, or by an update another
/// machine asked for.
@MainActor
final class UpdateAnswer {
    enum Choice { case proceed, cancel }

    private let reply: (Choice) -> Void
    /// Asking the app to quit can be repeated.
    private let repeats: Bool
    private(set) var isUsed = false

    init(repeats: Bool = false, _ reply: @escaping (Choice) -> Void) {
        self.repeats = repeats
        self.reply = reply
    }

    /// Whether this is the first answer, which the caller then gives.
    func take() -> Bool {
        guard repeats || !isUsed else { return false }
        isUsed = true
        return true
    }

    func send(_ choice: Choice) {
        if take() { reply(choice) }
    }
}

/// Installs the newest release when another machine asked for it (C5): it answers what Sparkle would ask
/// the person, reports every phase to the daemon, and gives up with one plain sentence. It takes over a
/// check or download the person already started. Sparkle still checks every signature.
///
/// It knows none of Sparkle's types: `UpdateUserDriver` tells it each step.
@MainActor
final class RequestedUpdate {
    enum Step: Equatable {
        /// May PurePoint check for updates by itself? `proceed` says no, for now.
        case permission
        case checking
        case found(version: String)
        case downloading
        case extracting
        /// `proceed` quits the app and installs; `cancel` leaves it as it is.
        case ready
        /// The installer waits for the app to quit; `proceed` asks it to again.
        case installing
        /// Nothing newer to install; `proceed` acknowledges it, as the next does.
        case upToDate
        case failed(String)
    }

    struct Environment {
        /// Tells the daemon; false when it says to stop, nil when it can't be reached.
        var report: (_ id: String, UpdateState.Phase, _ version: String?, _ message: String?) async -> Bool?
        /// Why this app can't be replaced at all, nil when it can.
        var blocked: () -> String?
        /// What replacing it now would lose (C12).
        var unsaved: () -> String?
        /// Whether Sparkle can start a check.
        var isFree: () -> Bool
        var check: () -> Void
        /// Takes Sparkle's windows and alerts down: nobody has to answer them any more.
        var takeOver: () -> Void
        /// The update is over, or the app is about to quit for it.
        var ended: () -> Void
        var version: String
        /// What to call this Mac.
        var computer: () -> String
        var now: () -> ContinuousClock.Instant = { .now }
    }

    private enum Stage {
        /// Until Sparkle can start a check.
        case waiting
        case fetching
        case installing
        case quitting
    }

    /// C6: a download that receives nothing for this long is started again, twice at most.
    static let stalled: Duration = .seconds(30)
    static let retries = 2
    /// How long another session, and unpacking, may take.
    static let limit: Duration = .seconds(600)
    static let quitAgain: Duration = .seconds(15)
    static let quitLimit: Duration = .seconds(60)
    /// C14: how often a download that moves is reported again.
    static let heartbeat: Duration = .seconds(20)

    private let environment: Environment
    /// The running update; nil when none is.
    private(set) var id: String?
    /// The last update asked for: it can be asked twice, as an event and as the app opens.
    private var lastId: String?
    private var stage = Stage.waiting
    private var since: ContinuousClock.Instant
    private var lastData: ContinuousClock.Instant
    private var lastReport: ContinuousClock.Instant
    private var lastQuit: ContinuousClock.Instant
    private var retried = 0
    private var version: String?
    private var current: (step: Step, answer: UpdateAnswer)?
    /// The update is over, and what is left of its session still ends without the person.
    private var isDraining = false
    private var reports: Task<Bool?, Never>?
    private var ticking: Task<Void, Never>?

    init(_ environment: Environment) {
        self.environment = environment
        let now = environment.now()
        (since, lastData, lastReport, lastQuit) = (now, now, now, now)
    }

    /// Whether Sparkle's steps are this update's, and nothing is shown.
    var owns: Bool {
        if id != nil { return true }
        if isDraining, environment.isFree() { isDraining = false }
        return isDraining
    }

    /// Installs the newest release as `id`.
    func begin(_ id: String) async {
        guard id != lastId else { return }
        lastId = id
        if self.id != nil {
            self.id = id
            _ = send(phase)
            return
        }
        if let reason = environment.blocked() ?? environment.unsaved() {
            _ = await environment.report(id, .failed, nil, reason)
            return
        }
        guard await environment.report(id, .downloading, nil, nil) == true, lastId == id, self.id == nil else { return }
        self.id = id
        isDraining = false
        (retried, version, reports) = (0, nil, nil)
        lastReport = environment.now()
        environment.takeOver()
        adopt()
        ticking?.cancel()
        ticking = Task { [weak self] in
            while let self, self.id != nil {
                self.tick()
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
            }
        }
    }

    /// Goes on from where Sparkle already was.
    private func adopt() {
        guard let current else { return wait() }
        guard current.answer.isUsed else { return handle(current.step, current.answer) }
        // The person answered already: what follows says how.
        switch current.step {
        case .ready, .installing: quit()
        default: wait()
        }
    }

    // MARK: - What Sparkle says

    func step(_ step: Step, _ answer: UpdateAnswer) {
        current = (step, answer)
        if id != nil {
            handle(step, answer)
        } else if owns {
            switch step {
            case .permission, .upToDate, .failed: answer.send(.proceed)
            case .checking, .found, .downloading, .ready: answer.send(.cancel)
            case .extracting, .installing: break
            }
        }
    }

    /// Part of the download arrived.
    func dataArrived() {
        lastData = environment.now()
    }

    /// Sparkle's session is over.
    func sessionEnded() {
        current = nil
        guard id != nil else { return isDraining = false }
        if stage != .waiting { finish(.failed, message: "The update stopped before it was installed.") }
    }

    private func handle(_ step: Step, _ answer: UpdateAnswer) {
        switch step {
        case .permission:
            wait()
            answer.send(.proceed)
        case .checking, .downloading:
            fetch()
        case .found(let version):
            self.version = version
            // Checking took a while: something may have been left unsaved since.
            if let reason = environment.unsaved() {
                finish(.failed, message: reason)
                return answer.send(.cancel)
            }
            fetch()
            answer.send(.proceed)
        case .extracting:
            stage = .installing
            since = environment.now()
            _ = send(.installing)
        case .ready:
            stage = .installing
            Task { await restart(answer) }
        case .installing:
            if stage != .quitting { quit() }
        case .upToDate:
            answer.send(.proceed)
            version = environment.version
            finish(.done)
        case .failed(let reason):
            answer.send(.proceed)
            finish(.failed, message: reason)
        }
    }

    private func wait() {
        stage = .waiting
        since = environment.now()
    }

    private func fetch() {
        stage = .fetching
        lastData = environment.now()
    }

    /// Everything is in place: quit for the installer, unless that would lose something by now.
    private func restart(_ answer: UpdateAnswer) async {
        guard id != nil else { return answer.send(.cancel) }
        if let reason = environment.unsaved() {
            answer.send(.cancel)
            return finish(.failed, message: reason)
        }
        let accepted = await send(.restarting, endsIfRefused: false).value
        // It ended while the daemon answered.
        guard id != nil else { return answer.send(.cancel) }
        guard accepted == true else {
            answer.send(.cancel)
            return end()
        }
        if let reason = environment.unsaved() {
            answer.send(.cancel)
            return finish(.failed, message: reason)
        }
        quit(reporting: false)
        environment.ended()
        answer.send(.proceed)
    }

    private func quit(reporting: Bool = true) {
        stage = .quitting
        since = environment.now()
        lastQuit = since
        if reporting { _ = send(.restarting) }
    }

    // MARK: - Time

    /// Once a second while an update runs.
    func tick() {
        guard id != nil else { return }
        let now = environment.now()
        switch stage {
        case .waiting:
            if environment.isFree() {
                current = nil
                fetch()
                environment.check()
            } else if now - since > Self.limit {
                finish(.failed, message: "Another update on \(environment.computer()) didn't finish. Open PurePoint there.")
            } else if now - lastReport >= Self.heartbeat {
                _ = send(.downloading)
            }
        case .fetching:
            if now - lastData > Self.stalled {
                let answer = current?.answer
                if retried < Self.retries {
                    retried += 1
                    wait()
                    answer?.send(.cancel)
                } else {
                    finish(
                        .failed,
                        message: "The download stopped. Check the internet connection of \(environment.computer()).")
                    answer?.send(.cancel)
                }
            } else if now - lastReport >= Self.heartbeat, lastData > lastReport {
                _ = send(.downloading)
            }
        case .installing:
            if now - since > Self.limit {
                finish(.failed, message: "Installing the update took longer than 10 minutes.")
            }
        case .quitting:
            if now - since > Self.quitLimit {
                finish(
                    .failed,
                    message: "PurePoint on \(environment.computer()) didn't quit. The update installs once it does.")
            } else if now - lastQuit >= Self.quitAgain {
                lastQuit = now
                if case .installing? = current?.step { current?.answer.send(.proceed) }
            }
        }
    }

    // MARK: - Reports

    private var phase: UpdateState.Phase {
        switch stage {
        case .waiting, .fetching: .downloading
        case .installing: .installing
        case .quitting: .restarting
        }
    }

    /// Reports in order. Told to stop, the update ends without another word, unless the caller sees to
    /// that. An installation Sparkle has already begun stays, and finishes when this app quits.
    private func send(
        _ phase: UpdateState.Phase, message: String? = nil, endsIfRefused: Bool = true
    ) -> Task<Bool?, Never> {
        lastReport = environment.now()
        let (before, id, version) = (reports, id ?? "", version)
        let task = Task { [weak self, environment] in
            _ = await before?.value
            let accepted = await environment.report(id, phase, version, message)
            if accepted == false, endsIfRefused, let self, self.id == id {
                self.cancelCurrent()
                self.end()
            }
            return accepted
        }
        reports = task
        return task
    }

    private func cancelCurrent() {
        switch current?.step {
        case .checking, .found, .downloading, .ready: current?.answer.send(.cancel)
        default: break
        }
    }

    private func finish(_ phase: UpdateState.Phase, message: String? = nil) {
        _ = send(phase, message: message)
        end()
    }

    private func end() {
        id = nil
        isDraining = true
        environment.ended()
    }
}
#endif
