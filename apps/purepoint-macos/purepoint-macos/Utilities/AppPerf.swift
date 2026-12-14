import Foundation
import os

/// Navigation and launch performance instrumentation (Performance budgets, Goals and Audit
/// Part 2.1): `os_signpost` intervals at subsystem `dev.purepoint.perf` for Instruments and
/// `XCTOSSignpostMetric`, and a JSON Lines log of every interval at `~/.pu/perf/macos.jsonl`
/// so real-use p50/p95 can be read without Instruments.
///
/// Shaped like PR #403's `ChatPerf` (`dev.purepoint.chat`) so the two can merge later.
/// Signposts are on in Debug; in Release set `PU_PERF_SIGNPOSTS=1` or
/// `defaults write <bundle id> PUPerfSignposts -bool YES`. The log is on in Debug; in Release
/// set `PU_PERF_LOG=1` or `defaults write <bundle id> PUPerfLog -bool YES`. With both off every
/// call is one branch on `isEnabled`.
nonisolated enum AppPerf {
    /// An interval from the goals report. Raw values are the signpost and log names.
    enum Name: String, CaseIterable, Sendable {
        case navSwitch = "nav.switch"
        case navTerminalFirstPaint = "nav.terminal.firstPaint"
        /// From a click on a workspace to its terminal showing output, first visit or not.
        case navTerminalContent = "nav.terminal.content"
        /// A loading spinner shown over a terminal; its value is the wait before it showed.
        case navTerminalSpinner = "nav.terminal.spinner"
        /// From a click on a chat's workspace to the frame that draws its transcript (PERF-NAV-7).
        case navChatContent = "nav.chat.content"
        /// From a composer keystroke to the frame commit showing it.
        case chatKeystroke = "chat.keystroke"
        case navFilesContent = "nav.files.content"
        case navWorktreeReview = "nav.worktree.review"
        case sidebarReload = "sidebar.reload"
        case launchSidebar = "launch.sidebar"
        case launchFirstTerminal = "launch.firstTerminal"
        case launchPointGuard = "launch.pointGuard"
        case launchDaemonHealthy = "launch.daemonHealthy"

        /// `OSSignposter` takes only static strings.
        var signpostName: StaticString {
            switch self {
            case .navSwitch: "nav.switch"
            case .navTerminalFirstPaint: "nav.terminal.firstPaint"
            case .navTerminalContent: "nav.terminal.content"
            case .navTerminalSpinner: "nav.terminal.spinner"
            case .navChatContent: "nav.chat.content"
            case .chatKeystroke: "chat.keystroke"
            case .navFilesContent: "nav.files.content"
            case .navWorktreeReview: "nav.worktree.review"
            case .sidebarReload: "sidebar.reload"
            case .launchSidebar: "launch.sidebar"
            case .launchFirstTerminal: "launch.firstTerminal"
            case .launchPointGuard: "launch.pointGuard"
            case .launchDaemonHealthy: "launch.daemonHealthy"
            }
        }

        /// Measured from process start rather than from a call site.
        static let launchMilestones: [Name] = [.launchSidebar, .launchFirstTerminal, .launchPointGuard]
    }

    static let signpostsEnabled: Bool = {
        #if DEBUG
        return true
        #else
        return switchedOn(environment: "PU_PERF_SIGNPOSTS", defaultsKey: "PUPerfSignposts")
        #endif
    }()

    static let logEnabled: Bool = {
        let environment = ProcessInfo.processInfo.environment
        if environment["PU_PERF_LOG_PATH"] != nil { return true }
        #if os(macOS)
        // A unit-test host or a UI-test fixture is not real use; keep it out of the real-use log.
        if environment["XCTestConfigurationFilePath"] != nil { return false }
        if environment.keys.contains(where: { $0.hasPrefix("PP_") && $0.hasSuffix("_FIXTURE") }) { return false }
        #if DEBUG
        return true
        #else
        return switchedOn(environment: "PU_PERF_LOG", defaultsKey: "PUPerfLog")
        #endif
        #else
        return false
        #endif
    }()

    /// The one branch every call takes when both outputs are off.
    static let isEnabled = signpostsEnabled || logEnabled

    static let recorder = PerfRecorder(
        signposter: signpostsEnabled
            ? OSSignposter(subsystem: "dev.purepoint.perf", category: .pointsOfInterest) : .disabled,
        log: logEnabled ? PerfLog(url: logURL) : nil,
        build: PerfBuild.current,
        processStart: PerfBuild.processStartDate() ?? Date())

    /// `PU_PERF_LOG_PATH` redirects the log (UI tests, ad hoc runs); otherwise `~/.pu/perf/macos.jsonl`.
    static var logURL: URL {
        if let path = ProcessInfo.processInfo.environment["PU_PERF_LOG_PATH"], !path.isEmpty {
            return URL(fileURLWithPath: path)
        }
        return URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent(".pu/perf/macos.jsonl")
    }

    private static func switchedOn(environment key: String, defaultsKey: String) -> Bool {
        ProcessInfo.processInfo.environment[key] == "1" || UserDefaults.standard.bool(forKey: defaultsKey)
    }

    // MARK: - Call sites

    /// Begins `name` now. Hand the token to whoever sees the end.
    @inline(__always)
    static func begin(_ name: Name) -> PerfRecorder.Token? {
        guard isEnabled else { return nil }
        return recorder.begin(name)
    }

    /// Ends an interval from `begin`, `claim` or `beginOnce`. Nil is a no-op.
    @inline(__always)
    static func end(_ token: PerfRecorder.Token?) {
        guard isEnabled, let token else { return }
        recorder.end(token)
    }

    /// Begins `name` for a later `claim` by the code that sees its end, replacing (dropping)
    /// an earlier unclaimed one. `key` names what must be shown for it to count.
    @inline(__always)
    static func beginPending(_ name: Name, key: String? = nil) {
        guard isEnabled else { return }
        recorder.beginPending(name, key: key)
    }

    /// Takes the pending `name` if it is for `key`.
    @inline(__always)
    static func claim(_ name: Name, key: String? = nil) -> PerfRecorder.Token? {
        guard isEnabled else { return nil }
        return recorder.claim(name, key: key)
    }

    /// Begins `name` only the first time it is asked for in this process.
    @inline(__always)
    static func beginOnce(_ name: Name) -> PerfRecorder.Token? {
        guard isEnabled else { return nil }
        return recorder.beginOnce(name)
    }

    /// Opens the launch intervals. Call as early as the app's own code runs.
    @inline(__always)
    static func beginLaunch() {
        guard isEnabled else { return }
        recorder.beginLaunch()
    }

    /// Ends launch milestone `name` the first time it is reached; later calls do nothing.
    @inline(__always)
    static func reachLaunchMilestone(_ name: Name) {
        guard isEnabled else { return }
        recorder.reachLaunchMilestone(name)
    }

    /// Gives up launch milestones not reached yet: once the user navigates, the time to them
    /// measures the user, not the launch.
    @inline(__always)
    static func abandonLaunchMilestones(_ names: [Name]) {
        guard isEnabled else { return }
        recorder.abandonLaunchMilestones(names)
    }

    /// Marks one occurrence of `name` that took `milliseconds`.
    @inline(__always)
    static func event(_ name: Name, milliseconds: Double) {
        guard isEnabled else { return }
        recorder.event(name, milliseconds: milliseconds)
    }

    /// Runs `work` and marks it as one `name` event with its cost.
    @inline(__always)
    static func measureEvent<T>(_ name: Name, _ work: () throws -> T) rethrows -> T {
        guard isEnabled else { return try work() }
        let started = DispatchTime.now().uptimeNanoseconds
        defer { recorder.event(name, milliseconds: Double(DispatchTime.now().uptimeNanoseconds &- started) / 1_000_000) }
        return try work()
    }

    /// Ends `token` once the frame holding the current changes is committed for display: the
    /// main run loop's Core Animation commit runs at `beforeWaiting`, order 2,000,000.
    @MainActor
    static func endAfterCommit(_ token: PerfRecorder.Token?) {
        guard isEnabled, let token else { return }
        afterNextCommit { recorder.end(token) }
    }

    /// `reachLaunchMilestone` once the frame holding the current changes is committed.
    @MainActor
    static func reachLaunchMilestoneAfterCommit(_ name: Name) {
        guard isEnabled, recorder.isLaunchMilestonePending(name) else { return }
        afterNextCommit { recorder.reachLaunchMilestone(name) }
    }

    @MainActor
    private static func afterNextCommit(_ work: @escaping @Sendable () -> Void) {
        let activities = CFRunLoopActivity.beforeWaiting.rawValue | CFRunLoopActivity.exit.rawValue
        let observer = CFRunLoopObserverCreateWithHandler(nil, activities, false, 2_000_001) { _, _ in work() }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
    }

    /// The load each record is logged with.
    @inline(__always)
    static func updateLoad(_ load: @autoclosure () -> PerfLoad) {
        guard isEnabled else { return }
        recorder.updateLoad(load())
    }
}

/// The reference-load context of a record (Goals and Audit Part 1).
nonisolated struct PerfLoad: Equatable, Sendable {
    var projects = 0
    var sidebarRows = 0
    var liveAgents = 0
    var streamingAgents = 0
}

/// One line of `macos.jsonl`.
nonisolated struct PerfRecord: Codable, Equatable, Sendable {
    let ts: String
    let name: String
    let ms: Double
    let build: String
    let config: String
    let projects: Int
    let sidebarRows: Int
    let liveAgents: Int
    let streamingAgents: Int
}

/// The build a record came from: version, build number, git sha when stamped, and the
/// executable's build time so two local builds of the same version stay apart.
nonisolated enum PerfBuild {
    static let configuration: String = {
        #if DEBUG
        return "Debug"
        #else
        return "Release"
        #endif
    }()

    static let current: String = {
        let info = Bundle.main.infoDictionary ?? [:]
        var parts = [
            "\(info["CFBundleShortVersionString"] as? String ?? "?") (\(info["CFBundleVersion"] as? String ?? "?"))"
        ]
        if let sha = info["PUGitCommit"] as? String, !sha.isEmpty { parts.append(sha) }
        if let executable = Bundle.main.executablePath,
            let built = (try? FileManager.default.attributesOfItem(atPath: executable))?[.modificationDate] as? Date
        {
            parts.append("built " + PerfRecorder.timestamp(built))
        }
        return parts.joined(separator: " ")
    }()

    /// When the kernel started this process, so launch milestones include pre-`main` time.
    static func processStartDate() -> Date? {
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        guard sysctl(&mib, u_int(mib.count), &info, &size, nil, 0) == 0, size > 0 else { return nil }
        let start = info.kp_proc.p_un.__p_starttime
        return Date(timeIntervalSince1970: TimeInterval(start.tv_sec) + TimeInterval(start.tv_usec) / 1_000_000)
    }
}

/// The state behind `AppPerf`: open intervals, launch milestones and the current load.
/// Safe from any thread. Tests make their own with a temporary log.
nonisolated final class PerfRecorder: @unchecked Sendable {
    /// An open interval. `@unchecked`: `OSSignpostIntervalState` is immutable once made.
    struct Token: @unchecked Sendable {
        let name: AppPerf.Name
        let started: UInt64
        fileprivate let state: OSSignpostIntervalState
    }

    /// A pending interval nobody claims within this long belonged to a navigation that never
    /// reached its end (a chat pane, a root that did not change), so it is dropped.
    static let pendingLifetime: UInt64 = 10_000_000_000

    private let signposter: OSSignposter
    private let log: PerfLog?
    private let build: String
    private let processStart: Date
    private let now: @Sendable () -> UInt64
    private let wallClock: @Sendable () -> Date
    private let lock = NSLock()
    private var pending: [AppPerf.Name: (token: Token, key: String?)] = [:]
    private var begun: Set<AppPerf.Name> = []
    private var launch: [AppPerf.Name: Token] = [:]
    private var launchBegun = false
    private var load = PerfLoad()
    private var observer: (@Sendable (AppPerf.Name, Double) -> Void)?

    init(
        signposter: OSSignposter, log: PerfLog?, build: String, processStart: Date,
        now: @escaping @Sendable () -> UInt64 = { DispatchTime.now().uptimeNanoseconds },
        wallClock: @escaping @Sendable () -> Date = { Date() }
    ) {
        self.signposter = signposter
        self.log = log
        self.build = build
        self.processStart = processStart
        self.now = now
        self.wallClock = wallClock
    }

    func begin(_ name: AppPerf.Name) -> Token {
        let state = signposter.beginInterval(name.signpostName, id: signposter.makeSignpostID())
        return Token(name: name, started: now(), state: state)
    }

    func end(_ token: Token) {
        let milliseconds = Double(now() &- token.started) / 1_000_000
        signposter.endInterval(token.name.signpostName, token.state, "\(milliseconds, format: .fixed(precision: 1)) ms")
        write(token.name, milliseconds: milliseconds)
    }

    func beginPending(_ name: AppPerf.Name, key: String? = nil) {
        let token = begin(name)
        lock.withLock { pending[name] = (token, key) }
    }

    func claim(_ name: AppPerf.Name, key: String?) -> Token? {
        let at = now()
        return lock.withLock {
            guard let entry = pending[name] else { return nil }
            if at &- entry.token.started > Self.pendingLifetime {
                pending[name] = nil
                return nil
            }
            guard entry.key == nil || entry.key == key else { return nil }
            pending[name] = nil
            return entry.token
        }
    }

    func beginOnce(_ name: AppPerf.Name) -> Token? {
        guard lock.withLock({ begun.insert(name).inserted }) else { return nil }
        return begin(name)
    }

    func beginLaunch() {
        guard lock.withLock({ () -> Bool in
            defer { launchBegun = true }
            return !launchBegun
        }) else { return }
        let tokens = AppPerf.Name.launchMilestones.map(begin)
        lock.withLock {
            for token in tokens { launch[token.name] = token }
        }
    }

    func reachLaunchMilestone(_ name: AppPerf.Name) {
        guard let token = lock.withLock({ () -> Token? in
            guard begun.insert(name).inserted else { return nil }
            return launch.removeValue(forKey: name)
        }) else { return }
        // The signpost opened when the app's code first ran; the log counts from process start.
        let milliseconds = wallClock().timeIntervalSince(processStart) * 1000
        signposter.endInterval(name.signpostName, token.state, "\(milliseconds, format: .fixed(precision: 1)) ms since process start")
        write(name, milliseconds: milliseconds)
    }

    func abandonLaunchMilestones(_ names: [AppPerf.Name]) {
        lock.withLock {
            for name in names where begun.insert(name).inserted {
                launch[name] = nil
            }
        }
    }

    func isLaunchMilestonePending(_ name: AppPerf.Name) -> Bool {
        lock.withLock { launch[name] != nil && !begun.contains(name) }
    }

    func event(_ name: AppPerf.Name, milliseconds: Double) {
        signposter.emitEvent(name.signpostName, "\(milliseconds, format: .fixed(precision: 2)) ms")
        write(name, milliseconds: milliseconds)
    }

    func updateLoad(_ load: PerfLoad) {
        lock.withLock { self.load = load }
    }

    var currentLoad: PerfLoad { lock.withLock { load } }

    /// Calls `observer` with every interval and event recorded from now on, on the recording
    /// thread. The perf UI-test fixture reports through it.
    func observe(_ observer: @escaping @Sendable (AppPerf.Name, Double) -> Void) {
        lock.withLock { self.observer = observer }
    }

    private func write(_ name: AppPerf.Name, milliseconds: Double) {
        lock.withLock { observer }?(name, milliseconds)
        guard let log else { return }
        let load = currentLoad
        log.append(PerfRecord(
            ts: Self.timestamp(wallClock()), name: name.rawValue, ms: (milliseconds * 10).rounded() / 10,
            build: build, config: PerfBuild.configuration, projects: load.projects,
            sidebarRows: load.sidebarRows, liveAgents: load.liveAgents, streamingAgents: load.streamingAgents))
    }

    private static let timestampStyle = Date.ISO8601FormatStyle(includingFractionalSeconds: true)

    static func timestamp(_ date: Date) -> String {
        date.formatted(timestampStyle)
    }
}

/// Append-only JSON Lines file written on its own serial queue, never the caller's thread.
/// Past `maxBytes` the file moves to `<name>.1` (replacing the previous one) and starts over,
/// so the log never holds more than about twice `maxBytes`.
nonisolated final class PerfLog: @unchecked Sendable {
    static let defaultMaxBytes = 5 * 1024 * 1024

    let url: URL
    private let maxBytes: Int
    private let queue = DispatchQueue(label: "dev.purepoint.perf.log", qos: .utility)
    private let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return encoder
    }()
    private var handle: FileHandle?
    private var size = 0

    init(url: URL, maxBytes: Int = PerfLog.defaultMaxBytes) {
        self.url = url
        self.maxBytes = maxBytes
    }

    var rotatedURL: URL { url.appendingPathExtension("1") }

    func append(_ record: PerfRecord) {
        queue.async { [self] in
            guard var line = try? encoder.encode(record) else { return }
            line.append(0x0A)
            write(line)
        }
    }

    /// Waits for every append queued so far. For tests and orderly shutdown.
    func flush() {
        queue.sync {}
    }

    /// Runs `work` on the log's queue, so a test can hold the writer.
    func enqueueForTesting(_ work: @escaping @Sendable () -> Void) {
        queue.async(execute: work)
    }

    private func write(_ line: Data) {
        if handle == nil { open() }
        if size > 0, size + line.count > maxBytes { rotate() }
        guard let handle else { return }
        do {
            try handle.write(contentsOf: line)
            size += line.count
        } catch {
            try? handle.close()
            self.handle = nil
        }
    }

    private func open() {
        let manager = FileManager.default
        try? manager.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        if !manager.fileExists(atPath: url.path) {
            guard manager.createFile(atPath: url.path, contents: nil) else { return }
        }
        guard let opened = try? FileHandle(forWritingTo: url) else { return }
        size = Int((try? opened.seekToEnd()) ?? 0)
        handle = opened
    }

    private func rotate() {
        try? handle?.close()
        handle = nil
        let manager = FileManager.default
        try? manager.removeItem(at: rotatedURL)
        try? manager.moveItem(at: url, to: rotatedURL)
        size = 0
        open()
    }
}
