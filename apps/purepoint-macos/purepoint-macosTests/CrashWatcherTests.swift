#if os(macOS)
import Foundation
import Testing

@testable import PurePoint

struct CrashWatcherTests {
    private let now = Date(timeIntervalSince1970: 1_000_000)

    private func pause(_ ago: [TimeInterval], opened: Bool = true) -> TimeInterval {
        CrashWatcher.Crashes(before: ago.map { now.addingTimeInterval(-$0) }, opened: opened, now: now).pause(now: now)
    }

    @Test func givenTheThirdCrashInTenMinutesShouldStayClosed() {
        #expect(pause([]) == 0)
        #expect(pause([700]) == 0)
        // It was opened again twice, so the next crash is the third.
        #expect(pause([120]) == 480)
        #expect(pause([120, 60], opened: false) == 480)
        #expect(pause([700, 60], opened: false) == 0)
        // A clock that was set back.
        #expect(pause([-50]) == 0)
    }

    /// Runs the shell with `said` in its pipe, and with a stand-in for `open`.
    private func opens(_ said: String, app: String? = nil) throws -> Bool {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let opened = folder.appendingPathComponent("opened")
        let (shell, pipe) = (Process(), Pipe())
        shell.executableURL = URL(fileURLWithPath: "/bin/sh")
        let script = CrashWatcher.script.replacingOccurrences(of: "exec /usr/bin/open", with: "echo > '\(opened.path)'; :")
        shell.arguments = ["-c", script, "sh", app ?? folder.path]
        shell.standardInput = pipe
        try shell.run()
        try pipe.fileHandleForWriting.write(contentsOf: Data(said.utf8))
        try pipe.fileHandleForWriting.close()
        shell.waitUntilExit()
        return FileManager.default.fileExists(atPath: opened.path)
    }

    @Test func givenAnAppThatEndsShouldOpenItOnlyIfItDidNotQuit() throws {
        #expect(try opens(""))
        #expect(try opens("daemon 99999999\n"))
        #expect(try !opens("daemon 99999999\nquits\n"))
        #expect(try !opens("", app: "/nowhere/PurePoint.app"))
    }

    @Test func givenADaemonThatStillStopsItsAgentsShouldWaitForIt() throws {
        let daemon = Process()
        daemon.executableURL = URL(fileURLWithPath: "/bin/sleep")
        daemon.arguments = ["2"]
        try daemon.run()
        let began = ContinuousClock.now
        #expect(try opens("daemon \(daemon.processIdentifier)\n"))
        #expect(ContinuousClock.now - began > .seconds(1.5))
    }
}
#endif
