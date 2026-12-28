#if os(macOS)
import Foundation
import os

/// Opens this app again after it crashed, however it was opened, since nobody may be at this Mac and
/// its agents can be reached only while the app runs (HAND-5.3).
///
/// A shell waits at the end of a pipe from the app. An app that quits, for an update or a logout too,
/// says so there first; one that crashed or was forced to quit can't. The shell ends with the app either way.
nonisolated final class CrashWatcher: Sendable {
    static let shared = CrashWatcher()

    /// What the app is opened with then.
    static let argument = "--after-crash"

    /// The daemon stops its agents once the app is gone. The next app would join it as it ends, so it is
    /// waited for. macOS mustn't ask whether to open the windows again: nobody may answer.
    static let script = """
        daemon=
        while read -r word pid; do
            case $word in
            quits) exit 0 ;;
            daemon) daemon=$pid ;;
            esac
        done
        tries=0
        while [ -n "$daemon" ] && [ $tries -lt 40 ] && kill -0 "$daemon" 2>/dev/null; do
            sleep 0.5
            tries=$((tries + 1))
        done
        [ ! -d "$1" ] || exec /usr/bin/open "$1" --args \(argument) -ApplePersistenceIgnoreState YES
        """

    /// The times it was opened again. The third crash in ten minutes stays: it would only go on.
    struct Crashes {
        static let key = "PP_openedAfterCrash"
        static let most = 3
        static let within: TimeInterval = 600
        private(set) var times: [Date]

        init(before: [Date], opened: Bool, now: Date) {
            times = before.filter { $0 <= now && now.timeIntervalSince($0) < Self.within } + (opened ? [now] : [])
        }

        /// How long the next crash would be one too many.
        func pause(now: Date) -> TimeInterval {
            guard times.count >= Self.most - 1 else { return 0 }
            return max(0, times[times.count - (Self.most - 1)].addingTimeInterval(Self.within).timeIntervalSince(now))
        }
    }

    private struct State {
        var pipe: FileHandle?
        var daemon: pid_t?
        var quits = false
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    /// Once, as the app starts.
    func start(
        app: URL = Bundle.main.bundleURL, arguments: [String] = CommandLine.arguments, defaults: UserDefaults = .standard
    ) {
        let now = Date()
        let crashes = Crashes(
            before: defaults.array(forKey: Crashes.key) as? [Date] ?? [], opened: arguments.contains(Self.argument),
            now: now)
        defaults.set(crashes.times, forKey: Crashes.key)
        // Lost in a crash that comes at once, the count would never reach its end.
        defaults.synchronize()
        atexit { CrashWatcher.shared.quits() }
        let pause = crashes.pause(now: now)
        if pause == 0 { return watch(app) }
        DaemonLog.logger.warning("PurePoint crashed again soon, so for \(Int(pause)) s it isn't opened after a crash")
        DispatchQueue.global().asyncAfter(deadline: .now() + pause) { self.watch(app) }
    }

    /// The daemon that this app started, and that ends after it.
    func note(daemon: pid_t) {
        state.withLock {
            $0.daemon = daemon
            Self.say("daemon \(daemon)", to: $0.pipe)
        }
    }

    /// The person quit, or an update or a logout did.
    func quits() {
        state.withLock {
            $0.quits = true
            Self.say("quits", to: $0.pipe)
        }
    }

    private func watch(_ app: URL) {
        let shell = Process()
        let pipe = Pipe()
        let end = pipe.fileHandleForWriting
        // With a copy of this end, a program that the app started would keep the crash from the shell.
        // And a shell that somebody ended mustn't take the app with it.
        _ = fcntl(end.fileDescriptor, F_SETFD, FD_CLOEXEC)
        _ = fcntl(end.fileDescriptor, F_SETNOSIGPIPE, 1)
        shell.executableURL = URL(fileURLWithPath: "/bin/sh")
        shell.arguments = ["-c", Self.script, "sh", app.path]
        shell.environment = ["PATH": "/usr/bin:/bin"]
        shell.standardInput = pipe
        shell.standardOutput = FileHandle.nullDevice
        shell.standardError = FileHandle.nullDevice
        do {
            try shell.run()
        } catch {
            DaemonLog.background(error, context: "watching for a crash")
            return
        }
        state.withLock {
            $0.pipe = end
            if let daemon = $0.daemon { Self.say("daemon \(daemon)", to: end) }
            if $0.quits { Self.say("quits", to: end) }
        }
    }

    private static func say(_ line: String, to pipe: FileHandle?) {
        try? pipe?.write(contentsOf: Data("\(line)\n".utf8))
    }
}
#endif
