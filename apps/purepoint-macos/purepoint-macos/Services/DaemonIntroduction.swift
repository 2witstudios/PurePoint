#if os(macOS)
import AppKit
import Foundation
@preconcurrency import XPC
import os

/// Tells thirdhand, the tool that uses the apps here for agents, which process is PurePoint's daemon
/// (thirdhand's plan, C14). thirdhand lets that one process ask the person in a chat; every other
/// program that says it is PurePoint gets thirdhand's own window.
///
/// Only a daemon that this app started itself is introduced, from its own bundle and with the home of
/// the person's account. An agent can start a real one too, before the app or with a home of its own,
/// and its signature would be right.
nonisolated final class DaemonIntroduction: Sendable {
    static let shared = DaemonIntroduction()

    static let service = "dev.purepoint.thirdhand.introduce"
    static let version: Int64 = 1
    static let app = "/Applications/thirdhand.app"

    private struct State: @unchecked Sendable {
        var daemon: DaemonProcess?
        var connection: xpc_connection_t?
        var watchesApp = false
        /// Another try is already due.
        var waits = false
        var pauses = Pauses()
        /// When it was tried last.
        var since = DispatchTime.now()
    }

    /// How long to wait before each try. What the other end says never makes one come sooner, so one that
    /// answers and goes, again and again, is tried once a minute like one that isn't there.
    struct Pauses {
        static let first: TimeInterval = 1
        static let longest: TimeInterval = 60
        private var next = first

        /// `stood` is how long the connection held that has just ended.
        mutating func pause(after stood: TimeInterval) -> TimeInterval {
            if stood >= Self.longest { next = Self.first }
            defer { next = min(next * 2, Self.longest) }
            return next
        }
    }

    private let connect: @Sendable () -> xpc_connection_t
    private let isInstalled: @Sendable () -> Bool
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let queue: DispatchQueue

    /// Tests bring an end of their own to connect to.
    init(
        isInstalled: @escaping @Sendable () -> Bool = { FileManager.default.fileExists(atPath: app) },
        connect: (@Sendable (DispatchQueue) -> xpc_connection_t)? = nil
    ) {
        let queue = DispatchQueue(label: "purepoint.daemon.introduction")
        self.queue = queue
        self.isInstalled = isInstalled
        self.connect = {
            connect?(queue) ?? xpc_connection_create_mach_service(DaemonIntroduction.service, queue, 0)
        }
    }

    /// Whether a daemon this app started from `binary` is introduced: only the engine in this app's
    /// bundle, and only if it is the one that `answers`.
    static func isDue(from binary: String, bundled: String?, answers: Bool) -> Bool {
        answers && binary == bundled
    }

    /// Whether thirdhand could be told of the daemon, but isn't, since this app didn't start that one. Only
    /// then does it help to restart it: a thirdhand anywhere else is never told.
    func isMissed(startedDaemon: Bool) -> Bool {
        !startedDaemon && isInstalled()
    }

    static func message(token: Data) -> xpc_object_t {
        let message = xpc_dictionary_create(nil, nil, 0)
        xpc_dictionary_set_int64(message, "version", version)
        token.withUnsafeBytes { xpc_dictionary_set_data(message, "daemon", $0.baseAddress!, $0.count) }
        return message
    }

    /// Introduce `daemon` now, and again to a thirdhand that starts later, for as long as the daemon runs.
    func introduce(_ daemon: DaemonProcess) {
        let watch = state.withLock { state in
            state.daemon = daemon
            defer { state.watchesApp = true }
            return !state.watchesApp
        }
        if watch {
            // thirdhand may have been installed since.
            NotificationCenter.default.addObserver(
                forName: NSApplication.didBecomeActiveNotification, object: nil, queue: nil
            ) { [self] _ in queue.async { self.send() } }
        }
        queue.async { [self] in
            // Over the connection there is, thirdhand was told of the daemon before this one.
            if let before = state.withLock({ $0.connection }) { _ = forget(before) }
            send()
        }
    }

    /// Whether the daemon this app started still runs, and so ends with this app.
    var hasDaemon: Bool {
        state.withLock { $0.daemon.map { kill($0.pid, 0) == 0 } ?? false }
    }

    /// On `queue`. Nothing to do while a connection stands: that thirdhand was told.
    private func send() {
        let daemon = state.withLock { $0.connection == nil ? $0.daemon : nil }
        guard let daemon, let token = daemon.token else { return }
        guard kill(daemon.pid, 0) == 0 else {
            state.withLock { if $0.daemon == daemon { $0.daemon = nil } }
            return
        }
        // macOS writes a line into its log for each try at a service that isn't there. Most Macs have no
        // thirdhand, so there only its app is looked for.
        guard isInstalled() else {
            state.withLock { $0.since = .now() }
            return sendLater()
        }
        let connection = connect()
        // Who listens there isn't checked. What is said is only the daemon's name, and nobody can do more
        // with it than with its process ID; thirdhand checks who says it. Nothing else may go into this
        // message without a check of the receiver, and nothing that comes back is believed.
        xpc_connection_set_event_handler(connection) { [self] event in
            // It ended, or isn't there, as while it is updated. Nobody may be at this Mac, so it is told
            // again without them.
            if xpc_get_type(event) == XPC_TYPE_ERROR, forget(connection) { sendLater() }
        }
        state.withLock {
            $0.connection = connection
            $0.since = .now()
        }
        xpc_connection_activate(connection)
        xpc_connection_send_message_with_reply(connection, Self.message(token: token), queue) { reply in
            // For whoever reads the log, and for nothing else.
            guard xpc_get_type(reply) == XPC_TYPE_DICTIONARY else { return }
            let vouched = xpc_dictionary_get_bool(reply, "vouched")
            let why = xpc_dictionary_get_string(reply, "why").map { String(cString: $0).prefix(300) } ?? "no reason"
            DaemonLog.logger.info(
                "\(Self.service, privacy: .public), whoever that is, answered \(vouched ? "yes" : "no"): \(why, privacy: .public)")
        }
    }

    /// False if it was forgotten already.
    private func forget(_ connection: xpc_connection_t) -> Bool {
        let was = state.withLock { state in
            guard state.connection === connection else { return false }
            state.connection = nil
            return true
        }
        if was { xpc_connection_cancel(connection) }
        return was
    }

    /// Waits longer each time it ends soon, up to a minute. After that it goes on once a minute while the
    /// daemon runs: thirdhand may be back when nobody is at this Mac, and to look costs next to nothing.
    private func sendLater() {
        let pause: TimeInterval? = state.withLock { state in
            guard !state.waits else { return nil }
            state.waits = true
            let stood = DispatchTime.now().uptimeNanoseconds - state.since.uptimeNanoseconds
            return state.pauses.pause(after: TimeInterval(stood) / 1e9)
        }
        guard let pause else { return }
        queue.asyncAfter(deadline: .now() + pause) { [self] in
            state.withLock { $0.waits = false }
            send()
        }
    }
}
#endif
