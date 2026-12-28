#if os(macOS)
import Foundation

nonisolated enum DaemonLifecycle {
    private static let launcher = DaemonLauncher()

    /// Ensure the daemon is running. If not, start it and wait for readiness.
    static func ensureDaemon() async throws {
        // The first call is the launch's: `launch.daemonHealthy` ends when it reports health OK.
        let healthy = AppPerf.beginOnce(.launchDaemonHealthy)
        try await launcher.ensureDaemon()
        AppPerf.end(healthy)
    }

    /// After `enginePath` changed on disk: restart the daemon unless it already runs
    /// that engine (an `ensureDaemon` may have restarted it onto the new file first).
    /// Returns true if a daemon was started.
    static func replaceDaemon(ifNotRunning enginePath: String) async throws -> Bool {
        try await launcher.replaceDaemon(ifNotRunning: enginePath)
    }

    /// Replace the daemon by one this app starts from its own engine, agents running or not: the last
    /// step of an update another machine asked for (C5), and what the person can choose where the daemon
    /// was there before this app.
    static func restart() async throws {
        try await launcher.restart()
    }

    /// Whether the running daemon's engine is this app's or the copy it keeps in `~/.pu/bin`, both of
    /// which an update of the app replaces.
    static func runsInstalledEngine() async -> Bool {
        guard let bundled = bundledBinary(),
            case .healthReport(let pid, _, _, _)? = try? await DaemonEndpoint.local.makeClient().send(.health),
            let running = DaemonCompatibility.runningImage(pid: pid_t(pid))
        else { return false }
        return DaemonCompatibility.isInstalledEngine(
            running.path, bundled: bundled, home: FileManager.default.homeDirectoryForCurrentUser.path)
    }

    /// True if this app instance launched the daemon it is talking to.
    /// Used to avoid shutting down a daemon we merely attached to (e.g. a
    /// second app instance quitting must not kill the shared daemon).
    static func didLaunchDaemon() async -> Bool {
        await launcher.ownsRunningDaemon()
    }

    /// The engine shipped inside this app, nil when the app has none (development).
    static func bundledBinary() -> String? {
        guard let bundlePath = Bundle.main.executableURL?
            .deletingLastPathComponent()
            .appendingPathComponent("pu-engine").path,
            FileManager.default.isExecutableFile(atPath: bundlePath)
        else { return nil }
        return bundlePath
    }

    static func findBinary() -> String? {
        // 1. Check app bundle (production path)
        if let bundlePath = bundledBinary() { return bundlePath }

        // 2. Search PATH (standalone/development)
        let pathEnv = ProcessInfo.processInfo.environment["PATH"] ?? "/usr/local/bin:/usr/bin:/bin"
        for dir in pathEnv.split(separator: ":") {
            let candidate = "\(dir)/pu-engine"
            if FileManager.default.isExecutableFile(atPath: candidate) {
                return candidate
            }
        }

        // 3. Cargo bin (development fallback)
        let devPath = "\(FileManager.default.homeDirectoryForCurrentUser.path)/.cargo/bin/pu-engine"
        if FileManager.default.isExecutableFile(atPath: devPath) {
            return devPath
        }

        return nil
    }
}

/// Serializes daemon lifecycle operations so concurrent callers don't race.
///
/// Actor isolation alone is not enough: the actor is reentrant at every `await`,
/// so N projects opening at launch would each see "no daemon yet" while the first
/// launch is still polling health, and each start its own pu-engine. Every
/// operation therefore runs as the single in-flight `Task`, and concurrent callers
/// await that task instead of starting another.
private actor DaemonLauncher {
    private let puDir = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent(".pu")
    private var pidPath: String { puDir.appendingPathComponent("daemon.sock.pid").path }
    /// PID of the daemon this app instance launched, if it is the one that won
    /// the daemon lock.
    private var launchedPid: Int?
    /// The running operation; its value is whether it started a daemon.
    private var inFlight: Task<Bool, Error>?

    func ensureDaemon() async throws {
        _ = try await serialized(coalesce: true) {
            try await $0.ensureDaemonNow(expectedEngine: DaemonLifecycle.bundledBinary())
        }
    }

    /// Not coalesced: an operation already running judged the engine before it
    /// changed, so this one checks again once that finishes.
    func replaceDaemon(ifNotRunning enginePath: String) async throws -> Bool {
        try await serialized(coalesce: false) { try await $0.ensureDaemonNow(expectedEngine: enginePath) }
    }

    func restart() async throws {
        _ = try await serialized(coalesce: false) {
            try await $0.ensureDaemonNow(expectedEngine: DaemonLifecycle.bundledBinary(), replacesMatching: true)
        }
    }

    /// True only if the daemon answering right now is the one this instance
    /// launched. Checked live rather than remembered: the daemon may have been
    /// replaced since (restarted by the CLI or another app instance), and
    /// shutting down a replacement would stop its owner's agents.
    func ownsRunningDaemon() async -> Bool {
        guard let launchedPid else { return false }
        if case .healthy(let pid, _) = await probe(timeout: 1.0) { return pid == launchedPid }
        return false
    }

    /// Run `operation` as the only lifecycle operation in flight. With `coalesce`,
    /// a caller arriving while another operation runs just awaits that one.
    private func serialized(
        coalesce: Bool,
        _ operation: @escaping @Sendable (DaemonLauncher) async throws -> Bool
    ) async throws -> Bool {
        while let running = inFlight {
            let outcome = await running.result
            // The owner clears inFlight only once it is back on the actor; clear a
            // finished task here too so this loop cannot spin on it meanwhile.
            if inFlight == running { inFlight = nil }
            if coalesce { return try outcome.get() }
        }
        let task = Task { try await operation(self) }
        inFlight = task
        defer { if inFlight == task { inFlight = nil } }
        return try await task.value
    }

    /// Attach to the running daemon if it speaks this app's protocol and runs
    /// `expectedEngine` (when given); otherwise, or with `replacesMatching`, stop it and start
    /// ours. Returns true if a daemon was started.
    private func ensureDaemonNow(expectedEngine: String?, replacesMatching: Bool = false) async throws -> Bool {
        // `pu` auto-starts the engine in ~/.pu/bin, so that copy must be this
        // app's before any daemon is started or judged.
        await CLIInstaller.waitUntilInstalled()
        return try await DaemonStartupPolicy.settle { attempt in
            try await judgeDaemon(expectedEngine: expectedEngine, replacesMatching: replacesMatching && attempt == 0)
        }
    }

    private func judgeDaemon(expectedEngine: String?, replacesMatching: Bool) async throws -> DaemonStartupPolicy.Pass {
        let health = await checkHealth(attempts: 3)
        var expected: EngineFileIdentity?
        var running: EngineFileIdentity?
        if case .healthy(let pid, _) = health {
            (expected, running) = DaemonCompatibility.identities(
                expectedEnginePath: expectedEngine, daemonPid: pid)
        }
        var decision = DaemonCompatibility.decide(
            health: health,
            appProtocolVersion: DaemonProtocol.version,
            expectedEngine: expected,
            runningEngine: running)
        if replacesMatching, decision == .attach, case .healthy = health { decision = .restart(.executableMismatch) }
        print("[Daemon] health=\(health), decision=\(decision)")

        if decision == .attach { return .kept }
        var reported: pid_t?
        if case .healthy(let pid, _) = health { reported = pid_t(pid) }
        let action = DaemonCompatibility.stopAction(
            for: decision, reportedPid: reported, pidFilePid: pidFilePid(), isLiveDaemon: Self.isLiveDaemon)
        switch action {
        case .none:
            break
        case .clearStalePidFile:
            try? FileManager.default.removeItem(atPath: pidPath)
        case .stop(let pid):
            await stopDaemon(pid)
        }
        return try await launchDaemon(binaryPath: DaemonLifecycle.findBinary()) ? .started : .overtaken
    }

    // MARK: - Private

    /// The pid the PID file names, if any.
    private func pidFilePid() -> pid_t? {
        (try? String(contentsOfFile: pidPath, encoding: .utf8))
            .flatMap { pid_t($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
    }

    /// True if `pid` is a running pu-engine.
    private static func isLiveDaemon(_ pid: pid_t) -> Bool {
        pid > 0 && kill(pid, 0) == 0 && isDaemonProcess(pid)
    }

    /// Stop the daemon `pid` (`DaemonCompatibility.stopAction` chose it). The socket is left
    /// alone: only the daemon holding `daemon.sock.lock` may unlink or rebind it, so deleting
    /// it here could strand a live daemon that is merely slow to answer.
    private func stopDaemon(_ pid: pid_t) async {
        // SIGTERM (IPC shutdown removed — fire-and-forget raced with the signal)
        kill(pid, SIGTERM)

        // Poll for death (up to 3s, 100ms intervals)
        for _ in 0..<30 {
            try? await Task.sleep(nanoseconds: 100_000_000)
            if kill(pid, 0) != 0 { return }
        }

        kill(pid, SIGKILL)
        try? await Task.sleep(nanoseconds: 200_000_000)
    }

    /// True if `pid` is a pu-engine. A daemon killed outright leaves its PID file
    /// behind, and the pid may since have been reused by an unrelated process.
    private static func isDaemonProcess(_ pid: pid_t) -> Bool {
        var buffer = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard proc_pidpath(pid, &buffer, UInt32(buffer.count)) > 0 else { return false }
        return URL(fileURLWithPath: String(cString: buffer)).lastPathComponent == "pu-engine"
    }

    /// Returns whether the daemon that answers is the one started here.
    private func launchDaemon(binaryPath: String?) async throws -> Bool {
        guard let binaryPath else {
            throw DaemonLifecycleError.binaryNotFound
        }
        print("[Daemon] launching: \(binaryPath)")

        // A daemon with the account's home, as it has to be, isn't the one this app would talk to then.
        guard let account = UserAccount.current(), account.isHome(puDir.deletingLastPathComponent()) else {
            throw DaemonLifecycleError.anotherHome
        }

        // Its errors go to a log file, for diagnostics.
        try? FileManager.default.createDirectory(at: puDir, withIntermediateDirectories: true)
        // O_APPEND, never a plain write from offset 0: during an update relaunch
        // the old daemon may still be writing, and without O_APPEND each process
        // keeps its own offset and overwrites the other's lines.
        let logFile = puDir.appendingPathComponent("daemon.log")
        let logFd = open(logFile.path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0o644)
        defer { if logFd >= 0 { close(logFd) } }
        let process = try DaemonProcess.start(
            binaryPath, environment: account.daemonEnvironment(inherited: ProcessInfo.processInfo.environment),
            log: logFd)

        // Poll every 25ms until it answers or the startup budget is spent. If another
        // pu-engine already holds the daemon lock (running, or still starting), ours exits at
        // once and this attaches to that one, without owning it.
        let launched = Int(process.pid)
        let clock = ContinuousClock()
        let start = clock.now
        while let delay = DaemonStartupPolicy.nextPoll(afterElapsed: clock.now - start) {
            try await Task.sleep(for: delay)
            switch DaemonStartupPolicy.launchOutcome(of: await probe(timeout: 2.0), launchedPid: launched) {
            case .alive(let ownedPid):
                launchedPid = ownedPid
                if ownedPid != nil { CrashWatcher.shared.note(daemon: process.pid) }
                if DaemonIntroduction.isDue(
                    from: binaryPath, bundled: DaemonLifecycle.bundledBinary(), answers: ownedPid != nil)
                {
                    DaemonIntroduction.shared.introduce(process)
                }
                return ownedPid != nil
            case .keepPolling:
                continue
            }
        }

        throw DaemonLifecycleError.startupTimeout
    }

    /// Probe the daemon, retrying a check nobody answered so one slow answer from a busy
    /// daemon is not mistaken for a dead one (which would kill its agents). A daemon refusing
    /// connections as BUSY is alive. When nothing listens and no daemon process is alive,
    /// this returns at once so the launch is not delayed (`DaemonStartupPolicy`).
    private func checkHealth(attempts: Int) async -> DaemonHealth {
        var health = DaemonHealth.unreachable
        for attempt in 0..<attempts {
            if attempt > 0 { try? await Task.sleep(for: DaemonStartupPolicy.retryDelay) }
            health = await probe(timeout: 2.0)
            let again = DaemonStartupPolicy.shouldProbeAgain(
                after: health, attempt: attempt, of: attempts,
                daemonProcessAlive: health == .absent && pidFileNamesLiveDaemon())
            if !again { return health }
        }
        return health
    }

    /// True if the PID file names a running pu-engine.
    private func pidFileNamesLiveDaemon() -> Bool {
        pidFilePid().map(Self.isLiveDaemon) ?? false
    }

    private func probe(timeout: TimeInterval) async -> DaemonHealth {
        await withTaskGroup(of: DaemonHealth.self) { group in
            group.addTask {
                do {
                    switch try await DaemonEndpoint.local.makeClient().send(.health) {
                    case .healthReport(let pid, _, let protocolVersion, _):
                        return .healthy(pid: pid, protocolVersion: protocolVersion)
                    case .error(let code, _, _) where code == "BUSY": return .busy
                    default: return .unreachable
                    }
                } catch DaemonClientError.notRunning {
                    return .absent
                } catch {
                    return .unreachable
                }
            }
            group.addTask {
                try? await Task.sleep(nanoseconds: UInt64(timeout * 1_000_000_000))
                return .unreachable
            }
            let first = await group.next() ?? .unreachable
            group.cancelAll()
            return first
        }
    }
}

enum DaemonLifecycleError: Error, LocalizedError {
    case binaryNotFound
    case startupTimeout
    case anotherHome

    var errorDescription: String? {
        switch self {
        case .binaryNotFound: "Could not find pu-engine binary. Install it or add it to PATH."
        case .startupTimeout: "Daemon did not become healthy within 3 seconds."
        case .anotherHome:
            "PurePoint was started with another home folder than your account's. Quit it and open it from the Finder."
        }
    }
}
#endif
