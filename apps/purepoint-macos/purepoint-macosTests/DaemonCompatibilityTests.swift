#if os(macOS)
import Foundation
import XCTest

@testable import PurePoint

final class DaemonCompatibilityTests: XCTestCase {
    private let app = DaemonProtocol.version
    private let bundled = EngineFileIdentity(device: 1, inode: 100)

    private func decide(
        _ health: DaemonHealth, bundled: EngineFileIdentity?, running: EngineFileIdentity?
    ) -> DaemonStartDecision {
        DaemonCompatibility.decide(
            health: health, appProtocolVersion: app, expectedEngine: bundled, runningEngine: running)
    }

    // MARK: - Restart decision

    func testGivenDaemonSpeakingAnotherProtocolShouldRestart() {
        let decision = decide(.healthy(pid: 7, protocolVersion: app - 1), bundled: bundled, running: bundled)
        XCTAssertEqual(decision, .restart(.protocolMismatch(daemon: app - 1, app: app)))
    }

    func testGivenSameProtocolButStaleInstalledEngineShouldRestart() {
        // A daemon `pu` started from ~/.pu/bin before the update replaced that file:
        // its image is the old inode, which can no longer be read.
        let stale = EngineFileIdentity(device: 1, inode: 200, contentDigest: nil)
        var current = bundled
        current.contentDigest = "new"
        let decision = decide(.healthy(pid: 7, protocolVersion: app), bundled: current, running: stale)
        XCTAssertEqual(decision, .restart(.executableMismatch))
    }

    func testGivenSameProtocolButDifferentEngineContentsShouldRestart() {
        let other = EngineFileIdentity(device: 1, inode: 300, contentDigest: "cargo-build")
        let current = EngineFileIdentity(device: 1, inode: 100, contentDigest: "bundle")
        let decision = decide(.healthy(pid: 7, protocolVersion: app), bundled: current, running: other)
        XCTAssertEqual(decision, .restart(.executableMismatch))
    }

    func testGivenSameProtocolAndSameFileShouldAttach() {
        let decision = decide(.healthy(pid: 7, protocolVersion: app), bundled: bundled, running: bundled)
        XCTAssertEqual(decision, .attach)
    }

    func testGivenSameProtocolAndCopyOfBundledEngineShouldAttach() {
        // `pu` started the current ~/.pu/bin copy of this app's engine.
        let copy = EngineFileIdentity(device: 1, inode: 400, contentDigest: "same")
        let current = EngineFileIdentity(device: 1, inode: 100, contentDigest: "same")
        let decision = decide(.healthy(pid: 7, protocolVersion: app), bundled: current, running: copy)
        XCTAssertEqual(decision, .attach)
    }

    func testGivenNoBundledEngineAndSameProtocolShouldAttach() {
        let cargo = EngineFileIdentity(device: 1, inode: 500)
        XCTAssertEqual(decide(.healthy(pid: 7, protocolVersion: app), bundled: nil, running: cargo), .attach)
    }

    func testGivenNoBundledEngineAndOtherProtocolShouldRestart() {
        let decision = decide(.healthy(pid: 7, protocolVersion: app + 1), bundled: nil, running: nil)
        XCTAssertEqual(decision, .restart(.protocolMismatch(daemon: app + 1, app: app)))
    }

    func testGivenUnreadableDaemonImageAndSameProtocolShouldAttach() {
        XCTAssertEqual(decide(.healthy(pid: 7, protocolVersion: app), bundled: bundled, running: nil), .attach)
    }

    func testGivenBusyDaemonShouldAttachWithoutRestarting() {
        XCTAssertEqual(decide(.busy, bundled: bundled, running: nil), .attach)
    }

    func testGivenDaemonThatNeverAnsweredShouldReplaceIt() {
        XCTAssertEqual(decide(.unreachable, bundled: bundled, running: nil), .launch)
    }

    func testGivenNothingListeningShouldStartOneWithoutStoppingAnything() {
        XCTAssertEqual(decide(.absent, bundled: bundled, running: nil), .start)
    }

    // MARK: - What to stop before starting (review S1)

    func testGivenNothingListeningAndALiveDaemonInThePidFileShouldNotStopIt() {
        // A daemon writes its PID file before it binds its socket, so a starting daemon
        // looks exactly like this for its whole initialization.
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .start, reportedPid: nil, pidFilePid: 42, isLiveDaemon: { _ in true }),
            .none)
    }

    func testGivenNothingListeningAndADeadPidInThePidFileShouldOnlyClearTheFile() {
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .start, reportedPid: nil, pidFilePid: 42, isLiveDaemon: { _ in false }),
            .clearStalePidFile)
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .start, reportedPid: nil, pidFilePid: nil, isLiveDaemon: { _ in true }),
            .none)
    }

    func testGivenWedgedDaemonShouldStopTheProcessThePidFileNames() {
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .launch, reportedPid: nil, pidFilePid: 42, isLiveDaemon: { _ in true }),
            .stop(42))
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .launch, reportedPid: nil, pidFilePid: 42, isLiveDaemon: { _ in false }),
            .clearStalePidFile)
    }

    func testGivenRestartShouldStopOnlyTheDaemonThatAnswered() {
        let restart = DaemonStartDecision.restart(.executableMismatch)
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: restart, reportedPid: 7, pidFilePid: 42, isLiveDaemon: { _ in true }),
            .stop(7))
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: restart, reportedPid: 7, pidFilePid: 42, isLiveDaemon: { $0 != 7 }),
            .none)
        XCTAssertEqual(
            DaemonCompatibility.stopAction(for: .attach, reportedPid: 7, pidFilePid: 42, isLiveDaemon: { _ in true }),
            .none)
    }

    // MARK: - Probing before a launch (PERF-LAUNCH-5)

    func testGivenNoDaemonSocketOrRefusedConnectionShouldLaunchWithoutProbingAgain() {
        // No daemon process is alive: nothing will start listening by waiting.
        XCTAssertFalse(
            DaemonStartupPolicy.shouldProbeAgain(after: .absent, attempt: 0, of: 3, daemonProcessAlive: false))
    }

    func testGivenRefusedConnectionFromALiveDaemonProcessShouldProbeAgainBeforeReplacingIt() {
        // A daemon whose listen queue is full refuses connections; it must not be killed for one refusal.
        XCTAssertTrue(
            DaemonStartupPolicy.shouldProbeAgain(after: .absent, attempt: 0, of: 3, daemonProcessAlive: true))
        XCTAssertFalse(
            DaemonStartupPolicy.shouldProbeAgain(after: .absent, attempt: 2, of: 3, daemonProcessAlive: true))
    }

    func testGivenUnansweredProbeShouldProbeAgainUntilAttemptsRunOut() {
        XCTAssertTrue(
            DaemonStartupPolicy.shouldProbeAgain(after: .unreachable, attempt: 0, of: 3, daemonProcessAlive: false))
        XCTAssertFalse(
            DaemonStartupPolicy.shouldProbeAgain(after: .unreachable, attempt: 2, of: 3, daemonProcessAlive: false))
    }

    func testGivenBusyDaemonShouldTreatItAsAliveWithoutProbingAgain() {
        XCTAssertFalse(
            DaemonStartupPolicy.shouldProbeAgain(after: .busy, attempt: 0, of: 3, daemonProcessAlive: true))
        XCTAssertEqual(DaemonStartupPolicy.launchOutcome(of: .busy), .alive(ownedPid: nil))
    }

    func testGivenJustLaunchedDaemonShouldPollEvery25To50Milliseconds() {
        let interval = DaemonStartupPolicy.launchPollInterval
        XCTAssertGreaterThanOrEqual(interval, .milliseconds(25))
        XCTAssertLessThanOrEqual(interval, .milliseconds(50))
        // A daemon that binds within 100ms is seen healthy within the 150ms budget.
        XCTAssertLessThanOrEqual(.milliseconds(100) + interval, .milliseconds(150))
    }

    func testGivenJustLaunchedDaemonShouldKeepPollingUntilTheStartupBudgetRunsOut() {
        XCTAssertEqual(
            DaemonStartupPolicy.nextPoll(afterElapsed: .zero), DaemonStartupPolicy.launchPollInterval)
        XCTAssertEqual(
            DaemonStartupPolicy.nextPoll(afterElapsed: .milliseconds(2_900)), DaemonStartupPolicy.launchPollInterval)
        XCTAssertNil(DaemonStartupPolicy.nextPoll(afterElapsed: DaemonStartupPolicy.startupBudget))
    }

    func testGivenJustLaunchedDaemonAnsweringShouldOwnItOnlyIfItIsTheProcessStarted() {
        XCTAssertEqual(
            DaemonStartupPolicy.launchOutcome(of: .healthy(pid: 42, protocolVersion: app), launchedPid: 42),
            .alive(ownedPid: 42))
        XCTAssertEqual(
            DaemonStartupPolicy.launchOutcome(of: .healthy(pid: 7, protocolVersion: app), launchedPid: 42),
            .alive(ownedPid: nil))
        XCTAssertEqual(DaemonStartupPolicy.launchOutcome(of: .absent, launchedPid: 42), .keepPolling)
        XCTAssertEqual(DaemonStartupPolicy.launchOutcome(of: .unreachable, launchedPid: 42), .keepPolling)
    }

    // MARK: - Engine digest cache

    func testGivenUnchangedFileShouldReuseItsDigest() {
        var cache = EngineDigestCache()
        let stamp = EngineFileStamp(path: "/e", device: 1, inode: 2, size: 3, modified: 4)
        cache.store("abc", for: stamp)
        XCTAssertEqual(cache.digest(for: stamp), "abc")
    }

    func testGivenFileReplacedOrRewrittenShouldNotReuseItsDigest() {
        var cache = EngineDigestCache()
        let stamp = EngineFileStamp(path: "/e", device: 1, inode: 2, size: 3, modified: 4)
        cache.store("abc", for: stamp)
        XCTAssertNil(cache.digest(for: EngineFileStamp(path: "/e", device: 1, inode: 9, size: 3, modified: 4)))
        XCTAssertNil(cache.digest(for: EngineFileStamp(path: "/e", device: 1, inode: 2, size: 5, modified: 4)))
        XCTAssertNil(cache.digest(for: EngineFileStamp(path: "/e", device: 1, inode: 2, size: 3, modified: 8)))
        XCTAssertNil(cache.digest(for: EngineFileStamp(path: "/f", device: 1, inode: 2, size: 3, modified: 4)))
    }

    // MARK: - Telling an engine

    /// As Sparkle replaces the app: a daemon taken for dead then would never be stopped, and stay for good.
    func testGivenAnEngineWhoseAppAnUpdateMovedAndDeletedShouldStillTellIt() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let app = dir.appendingPathComponent("PurePoint.app")
        try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        // Both before one runs: macOS may keep a running app's folder from being changed.
        for name in ["pu-engine", "another"] {
            let program = app.appendingPathComponent(name)
            try FileManager.default.copyItem(atPath: "/bin/sleep", toPath: program.path)
            // macOS 27 kills a copy of its own programs that still has Apple's signature.
            let sign = try Process.run(
                URL(fileURLWithPath: "/usr/bin/codesign"), arguments: ["-f", "-s", "-", program.path])
            sign.waitUntilExit()
            XCTAssertEqual(sign.terminationStatus, 0)
        }
        func start(_ name: String) throws -> Process {
            try Process.run(app.appendingPathComponent(name), arguments: ["60"])
        }
        let engine = try start("pu-engine")
        defer { engine.terminate() }
        let other = try start("another")
        defer { other.terminate() }
        XCTAssertTrue(DaemonCompatibility.isEngine(pid: engine.processIdentifier))

        let aside = dir.appendingPathComponent("old.app")
        try FileManager.default.moveItem(at: app, to: aside)
        try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
        try Data().write(to: app.appendingPathComponent("pu-engine"))
        try FileManager.default.removeItem(at: aside)

        XCTAssertTrue(DaemonCompatibility.isEngine(pid: engine.processIdentifier))
        XCTAssertFalse(DaemonCompatibility.isEngine(pid: other.processIdentifier))
        engine.terminate()
        engine.waitUntilExit()
        XCTAssertFalse(DaemonCompatibility.isEngine(pid: engine.processIdentifier))
    }

    // MARK: - Reading identities

    func testGivenRunningProcessShouldReadItsImageAsTheFileItStartedFrom() throws {
        let image = try XCTUnwrap(DaemonCompatibility.runningImage(pid: getpid()))
        let onDisk = try XCTUnwrap(DaemonCompatibility.fileIdentity(atPath: image.path))
        XCTAssertTrue(image.identity.isSameFile(as: onDisk))
    }

    func testGivenCopiedFileShouldBeADifferentFileWithTheSameContents() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let original = dir.appendingPathComponent("pu-engine")
        let copy = dir.appendingPathComponent("pu-engine-copy")
        try Data(repeating: 7, count: 3 << 20).write(to: original)
        try FileManager.default.copyItem(at: original, to: copy)

        var a = try XCTUnwrap(DaemonCompatibility.fileIdentity(atPath: original.path))
        var b = try XCTUnwrap(DaemonCompatibility.fileIdentity(atPath: copy.path))
        XCTAssertFalse(a.isSameFile(as: b))
        a.contentDigest = DaemonCompatibility.contentDigest(atPath: original.path)
        b.contentDigest = DaemonCompatibility.contentDigest(atPath: copy.path)
        XCTAssertNotNil(a.contentDigest)
        XCTAssertTrue(a.isSameEngine(as: b))
    }

    // MARK: - Protocol version

    /// The app's protocol version must be the engine's. The engine's is read from
    /// its source so a bump on either side without the other fails here.
    func testGivenEngineSourceShouldSpeakTheSameProtocolVersionAsTheApp() throws {
        let repo = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // purepoint-macosTests
            .deletingLastPathComponent()  // purepoint-macos
            .deletingLastPathComponent()  // apps
            .deletingLastPathComponent()
        let source = try String(
            contentsOf: repo.appendingPathComponent("crates/pu-core/src/protocol/mod.rs"), encoding: .utf8)
        let line = try XCTUnwrap(
            source.split(separator: "\n").first { $0.hasPrefix("pub const PROTOCOL_VERSION: u32 = ") })
        let value = line.dropFirst("pub const PROTOCOL_VERSION: u32 = ".count).prefix { $0.isNumber }
        XCTAssertEqual(Int(value), DaemonProtocol.version)
    }
}
#endif
