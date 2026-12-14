import Foundation
import os
import XCTest

@testable import PurePoint

/// The perf log and recorder behind the `dev.purepoint.perf` signposts (PERF-MEASURE-2).
final class AppPerfTests: XCTestCase {
    private var folder: URL!

    override func setUpWithError() throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent("app-perf-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: folder)
    }

    // MARK: - Names

    func testGivenTheGoalsReportShouldNameEveryIntervalAndTheReloadEvent() {
        XCTAssertEqual(
            AppPerf.Name.allCases.map(\.rawValue),
            [
                "nav.switch", "nav.terminal.firstPaint", "nav.terminal.content", "nav.terminal.spinner",
                "nav.chat.content", "chat.keystroke", "nav.files.content", "nav.worktree.review",
                "sidebar.reload", "launch.sidebar", "launch.firstTerminal", "launch.pointGuard",
                "launch.daemonHealthy",
            ])
        for name in AppPerf.Name.allCases {
            XCTAssertEqual("\(name.signpostName)", name.rawValue)
        }
    }

    // MARK: - Recorder

    func testGivenAnEndedIntervalShouldLogItsDurationBuildAndLoad() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)
        recorder.updateLoad(PerfLoad(projects: 15, sidebarRows: 100, liveAgents: 5, streamingAgents: 2))

        let token = recorder.begin(.navSwitch)
        clock.advance(milliseconds: 42.26)
        recorder.end(token)

        let records = try read(log)
        XCTAssertEqual(records.count, 1)
        let record = try XCTUnwrap(records.first)
        XCTAssertEqual(record.name, "nav.switch")
        XCTAssertEqual(record.ms, 42.3)
        XCTAssertEqual(record.build, "0.2.0 (200) test")
        XCTAssertEqual(record.config, PerfBuild.configuration)
        XCTAssertEqual(record.projects, 15)
        XCTAssertEqual(record.sidebarRows, 100)
        XCTAssertEqual(record.liveAgents, 5)
        XCTAssertEqual(record.streamingAgents, 2)
        XCTAssertEqual(record.ts, "2026-12-06T10:00:00.042Z", "stamped when the interval ends")
    }

    func testGivenAPendingIntervalShouldOnlyBeClaimedForItsKey() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)

        recorder.beginPending(.navSwitch, key: "ag-target")
        XCTAssertNil(recorder.claim(.navSwitch, key: "ag-other"))
        clock.advance(milliseconds: 7)
        let token = try XCTUnwrap(recorder.claim(.navSwitch, key: "ag-target"))
        XCTAssertNil(recorder.claim(.navSwitch, key: "ag-target"), "a claimed interval ends once")
        recorder.end(token)

        XCTAssertEqual(try read(log).map(\.ms), [7])
    }

    func testGivenANewerNavigationShouldDropTheUnclaimedEarlierOne() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)

        recorder.beginPending(.navFilesContent)
        clock.advance(milliseconds: 100)
        recorder.beginPending(.navFilesContent)
        clock.advance(milliseconds: 3)
        recorder.end(try XCTUnwrap(recorder.claim(.navFilesContent, key: "/any/root")))

        XCTAssertEqual(try read(log).map(\.ms), [3])
    }

    func testGivenAPendingIntervalNobodyClaimedForLongShouldNotCountIt() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)

        recorder.beginPending(.navSwitch, key: "ag-chat")
        clock.advance(milliseconds: Double(PerfRecorder.pendingLifetime) / 1_000_000 + 1)

        XCTAssertNil(recorder.claim(.navSwitch, key: "ag-chat"))
        XCTAssertEqual(try read(log), [])
    }

    func testGivenBeginOnceShouldOnlyOpenTheFirstInterval() {
        let (recorder, _) = makeRecorder(clock: ManualClock())

        XCTAssertNotNil(recorder.beginOnce(.launchDaemonHealthy))
        XCTAssertNil(recorder.beginOnce(.launchDaemonHealthy))
    }

    func testGivenLaunchMilestonesShouldLogTimeSinceProcessStartOnce() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)
        recorder.beginLaunch()

        clock.advance(milliseconds: 250)
        recorder.reachLaunchMilestone(.launchSidebar)
        clock.advance(milliseconds: 100)
        recorder.reachLaunchMilestone(.launchSidebar)
        recorder.reachLaunchMilestone(.launchFirstTerminal)

        let records = try read(log)
        XCTAssertEqual(records.map(\.name), ["launch.sidebar", "launch.firstTerminal"])
        // The process started 500ms before the wall clock's origin.
        XCTAssertEqual(records.map(\.ms), [750, 850])
    }

    func testGivenTheUserNavigatedFirstShouldNotLogTheAbandonedMilestones() throws {
        let clock = ManualClock()
        let (recorder, log) = makeRecorder(clock: clock)
        recorder.beginLaunch()
        recorder.reachLaunchMilestone(.launchSidebar)

        recorder.abandonLaunchMilestones([.launchSidebar, .launchFirstTerminal])
        XCTAssertFalse(recorder.isLaunchMilestonePending(.launchFirstTerminal))
        XCTAssertTrue(recorder.isLaunchMilestonePending(.launchPointGuard))
        clock.advance(milliseconds: 60_000)
        recorder.reachLaunchMilestone(.launchFirstTerminal)

        XCTAssertEqual(try read(log).map(\.name), ["launch.sidebar"])
    }

    func testGivenNoLaunchShouldNotLogMilestones() throws {
        let (recorder, log) = makeRecorder(clock: ManualClock())

        recorder.reachLaunchMilestone(.launchPointGuard)

        XCTAssertEqual(try read(log), [])
    }

    func testGivenAnObserverShouldReportEveryRecordEvenWithoutALog() throws {
        let clock = ManualClock()
        let recorder = PerfRecorder(
            signposter: .disabled, log: nil, build: "test", processStart: Date(), now: { clock.nanoseconds })
        let seen = Recorded()
        recorder.observe { name, milliseconds in seen.append("\(name.rawValue)=\(milliseconds)") }

        let token = recorder.begin(.navWorktreeReview)
        clock.advance(milliseconds: 12)
        recorder.end(token)
        recorder.event(.sidebarReload, milliseconds: 2)

        XCTAssertEqual(seen.values, ["nav.worktree.review=12.0", "sidebar.reload=2.0"])
    }

    func testGivenAnEventShouldLogItsCost() throws {
        let (recorder, log) = makeRecorder(clock: ManualClock())

        recorder.event(.sidebarReload, milliseconds: 1.26)

        let records = try read(log)
        XCTAssertEqual(records.map(\.name), ["sidebar.reload"])
        XCTAssertEqual(records.map(\.ms), [1.3])
    }

    // MARK: - Log

    func testGivenRecordsShouldAppendOneJSONObjectPerLine() throws {
        let log = PerfLog(url: folder.appendingPathComponent("perf/macos.jsonl"))
        log.append(record("nav.switch"))
        log.append(record("sidebar.reload"))
        log.flush()

        let text = try String(contentsOf: log.url, encoding: .utf8)
        let lines = text.split(separator: "\n")
        XCTAssertEqual(lines.count, 2)
        XCTAssertTrue(text.hasSuffix("\n"))
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(lines[0].utf8)) as? [String: Any])
        XCTAssertEqual(
            Set(object.keys),
            ["ts", "name", "ms", "build", "config", "projects", "sidebarRows", "liveAgents", "streamingAgents"])
    }

    func testGivenAnExistingLogShouldAppendRatherThanReplace() throws {
        let url = folder.appendingPathComponent("macos.jsonl")
        let first = PerfLog(url: url)
        first.append(record("launch.sidebar"))
        first.flush()
        let second = PerfLog(url: url)
        second.append(record("launch.firstTerminal"))
        second.flush()

        XCTAssertEqual(try PerfLogReader.records(at: url).map(\.name), ["launch.sidebar", "launch.firstTerminal"])
    }

    func testGivenALogPastItsLimitShouldRotateKeepingOneOlderFile() throws {
        let url = folder.appendingPathComponent("macos.jsonl")
        let lineSize = try JSONEncoder().encode(record("nav.switch")).count + 1
        let log = PerfLog(url: url, maxBytes: lineSize * 3)

        for _ in 0..<8 { log.append(record("nav.switch")) }
        log.flush()

        let current = try PerfLogReader.records(at: url)
        let older = try PerfLogReader.records(at: log.rotatedURL)
        XCTAssertEqual(current.count, 2)
        XCTAssertEqual(older.count, 3)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path + ".2"))
        let bytes = try XCTUnwrap(FileManager.default.attributesOfItem(atPath: url.path)[.size] as? Int)
        XCTAssertLessThanOrEqual(bytes, lineSize * 3)
    }

    func testGivenTheCallerShouldNotWaitForTheWrite() throws {
        let url = folder.appendingPathComponent("macos.jsonl")
        let log = PerfLog(url: url)
        let writer = DispatchSemaphore(value: 0)
        // Hold the log's queue: an append that wrote on the caller's thread would block here.
        log.enqueueForTesting { writer.wait() }

        log.append(record("nav.switch"))

        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
        writer.signal()
        log.flush()
        XCTAssertEqual(try PerfLogReader.records(at: url).count, 1)
    }

    // MARK: - Build

    func testGivenThisProcessShouldKnowWhenItStarted() throws {
        let start = try XCTUnwrap(PerfBuild.processStartDate())
        XCTAssertLessThan(start, Date())
        XCTAssertGreaterThan(start, Date().addingTimeInterval(-24 * 60 * 60))
    }

    // MARK: - Helpers

    private func makeRecorder(clock: ManualClock) -> (PerfRecorder, PerfLog) {
        let log = PerfLog(url: folder.appendingPathComponent("macos.jsonl"))
        let origin = Date(timeIntervalSince1970: 1_796_551_200)  // 2026-12-06T10:00:00Z
        let recorder = PerfRecorder(
            signposter: .disabled, log: log, build: "0.2.0 (200) test",
            processStart: origin.addingTimeInterval(-0.5),
            now: { clock.nanoseconds },
            wallClock: { origin.addingTimeInterval(Double(clock.nanoseconds) / 1_000_000_000) })
        return (recorder, log)
    }

    private func read(_ log: PerfLog) throws -> [PerfRecord] {
        log.flush()
        guard FileManager.default.fileExists(atPath: log.url.path) else { return [] }
        return try PerfLogReader.records(at: log.url)
    }

    private func record(_ name: String) -> PerfRecord {
        PerfRecord(
            ts: "2026-12-06T10:00:00.000Z", name: name, ms: 1, build: "test", config: "Debug",
            projects: 15, sidebarRows: 100, liveAgents: 5, streamingAgents: 2)
    }
}

private nonisolated enum PerfLogReader {
    static func records(at url: URL) throws -> [PerfRecord] {
        try String(contentsOf: url, encoding: .utf8).split(separator: "\n").map {
            try JSONDecoder().decode(PerfRecord.self, from: Data($0.utf8))
        }
    }
}

private nonisolated final class ManualClock: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0

    var nanoseconds: UInt64 { lock.withLock { value } }

    func advance(milliseconds: Double) {
        lock.withLock { value += UInt64((milliseconds * 1_000_000).rounded()) }
    }
}

private nonisolated final class Recorded: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String] = []

    var values: [String] { lock.withLock { items } }

    func append(_ value: String) {
        lock.withLock { items.append(value) }
    }
}
