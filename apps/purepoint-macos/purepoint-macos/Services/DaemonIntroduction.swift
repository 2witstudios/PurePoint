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
    /// Who may hear it: thirdhand, signed for delivery by PurePoint's team.
    static let listener = """
        anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
        and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
        and certificate leaf[subject.OU] = "M96WTV3CKX" and identifier "dev.purepoint.thirdhand"
        """

    private struct State: @unchecked Sendable {
        var daemon: DaemonProcess?
        var connection: xpc_connection_t?
        var watchesApp = false
        var pause = firstPause
    }

    private static let firstPause: TimeInterval = 1
    private static let longestPause: TimeInterval = 60
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let queue = DispatchQueue(label: "purepoint.daemon.introduction")

    /// Whether a daemon this app started from `binary` is introduced: only the engine in this app's
    /// bundle, and only if it is the one that `answers`.
    static func isDue(from binary: String, bundled: String?, answers: Bool) -> Bool {
        answers && binary == bundled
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
        queue.async { self.send() }
    }

    /// On `queue`. Nothing to do while a connection stands: that thirdhand was told.
    private func send() {
        let daemon = state.withLock { $0.connection == nil ? $0.daemon : nil }
        guard let daemon, let token = daemon.token else { return }
        guard kill(daemon.pid, 0) == 0 else {
            state.withLock { if $0.daemon == daemon { $0.daemon = nil } }
            return
        }
        let connection = xpc_connection_create_mach_service(Self.service, queue, 0)
        guard xpc_connection_set_peer_code_signing_requirement(connection, Self.listener) == 0 else {
            DaemonLog.logger.error("thirdhand's signature can't be required; not introducing the daemon")
            // Released only once it was activated and cancelled.
            xpc_connection_set_event_handler(connection) { _ in }
            xpc_connection_activate(connection)
            xpc_connection_cancel(connection)
            return
        }
        xpc_connection_set_event_handler(connection) { [self] event in
            // It ended, or isn't there. One that ended is told again; one that isn't there, the next time
            // the person turns to this app.
            guard xpc_get_type(event) == XPC_TYPE_ERROR else { return }
            forget(connection)
            if xpc_equal(event, XPC_ERROR_CONNECTION_INTERRUPTED) { sendLater() }
        }
        state.withLock { $0.connection = connection }
        xpc_connection_activate(connection)
        xpc_connection_send_message_with_reply(connection, Self.message(token: token), queue) { [self] reply in
            guard xpc_get_type(reply) == XPC_TYPE_DICTIONARY else { return }
            state.withLock { $0.pause = Self.firstPause }
            if xpc_dictionary_get_bool(reply, "vouched") {
                DaemonLog.logger.info("thirdhand vouches for the daemon")
            } else {
                let why = xpc_dictionary_get_string(reply, "why").map { String(cString: $0) } ?? "no reason given"
                DaemonLog.logger.error("thirdhand doesn't vouch for the daemon: \(why, privacy: .public)")
            }
        }
    }

    private func forget(_ connection: xpc_connection_t) {
        let was = state.withLock { state in
            guard state.connection === connection else { return false }
            state.connection = nil
            return true
        }
        if was { xpc_connection_cancel(connection) }
    }

    /// Waits longer each time it ends without an answer, so one that fails at this isn't started forever.
    private func sendLater() {
        let pause = state.withLock { state in
            defer { state.pause = min(state.pause * 2, Self.longestPause) }
            return state.pause
        }
        queue.asyncAfter(deadline: .now() + pause) { self.send() }
    }
}
#endif
