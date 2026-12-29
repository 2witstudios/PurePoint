#if os(macOS)
import Foundation
import Testing
import XPC
import os

@testable import PurePoint

struct DaemonProcessTests {
    @Test func givenAHomeOfSomebodysChoiceShouldGiveTheDaemonTheAccounts() throws {
        let account = try #require(UserAccount.current())
        let environment = account.daemonEnvironment(inherited: [
            "HOME": "/tmp/theirs", "CFFIXED_USER_HOME": "/tmp/theirs", "PATH": "/tmp/theirs", "SHELL": "/tmp/theirs",
            "TMPDIR": "/tmp/theirs", "PU_MESH_RELAY": "x", "DYLD_INSERT_LIBRARIES": "/tmp/theirs", "ZDOTDIR": "/tmp/theirs",
            "LANG": "de_DE.UTF-8", "LC_ALL": "C", "SSH_AUTH_SOCK": "/keys",
        ])
        #expect(environment["HOME"] == account.home)
        #expect(!environment.values.contains("/tmp/theirs"))
        #expect(
            Set(environment.keys) == [
                "HOME", "USER", "LOGNAME", "SHELL", "PATH", "TMPDIR", "LANG", "LC_ALL", "SSH_AUTH_SOCK",
            ])
        #expect(account.isHome(URL(fileURLWithPath: account.home + "/")))
        #expect(!account.isHome(URL(fileURLWithPath: "/tmp/theirs")))
    }

    /// Runs a script in the daemon's place, which writes what it was given.
    @Test func givenAProgramShouldStartItWithOnlyThatAndKnowItsToken() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let script = folder.appendingPathComponent("pu-engine")
        try Data("#!/bin/sh\necho \"$1 $ONLY ${HOME-none}\" >&2\nexec sleep 30\n".utf8).write(to: script)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)
        let log = folder.appendingPathComponent("log")
        let descriptor = open(log.path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0o600)
        defer { close(descriptor) }

        let process = try DaemonProcess.start(script.path, environment: ["ONLY": "this"], log: descriptor)
        let token = try #require(process.token)
        #expect(token.count == 32)
        // The sixth of its numbers is the process ID.
        #expect(token.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 20, as: Int32.self) } == process.pid)
        #expect(getpgid(process.pid) == process.pid)
        try await until { (try? String(contentsOf: log, encoding: .utf8)) == "--managed this none\n" }

        // Its end is taken note of: nothing is left under its ID.
        kill(process.pid, SIGKILL)
        try await until { kill(process.pid, 0) != 0 }
    }

    @Test func givenAProgramThatIsNotThereShouldSaySo() {
        #expect(throws: POSIXError.self) {
            try DaemonProcess.start("/nowhere/pu-engine", environment: [:], log: -1)
        }
    }

    @Test func givenADaemonThatWasThereOrIsNotOursShouldNotIntroduceIt() {
        #expect(DaemonIntroduction.isDue(from: "/a/pu-engine", bundled: "/a/pu-engine", answers: true))
        #expect(!DaemonIntroduction.isDue(from: "/a/pu-engine", bundled: "/a/pu-engine", answers: false))
        #expect(!DaemonIntroduction.isDue(from: "/b/pu-engine", bundled: "/a/pu-engine", answers: true))
        #expect(!DaemonIntroduction.isDue(from: "/b/pu-engine", bundled: nil, answers: true))
    }

    /// Where it isn't, a restart would stop the agents for nothing.
    @Test(arguments: [(false, true, true), (false, false, false), (true, true, false), (true, false, false)])
    func givenADaemonThatWasThereShouldOfferARestartOnlyWithThirdhandInItsPlace(
        startedDaemon: Bool, isInstalled: Bool, isMissed: Bool
    ) {
        let introduction = DaemonIntroduction(isInstalled: { isInstalled })
        #expect(introduction.isMissed(startedDaemon: startedDaemon) == isMissed)
    }

    @Test func givenATokenShouldSayItAsAgreedWithThirdhand() {
        let message = DaemonIntroduction.message(token: Data(0..<32))
        #expect(xpc_dictionary_get_count(message) == 2)
        #expect(xpc_dictionary_get_int64(message, "version") == 1)
        var length = 0
        let bytes = xpc_dictionary_get_data(message, "daemon", &length)
        #expect(bytes.map { Data(bytes: $0, count: length) } == Data(0..<32))
    }

    /// What the other end answers, or that it doesn't, changes nothing: it could be anybody.
    @Test(arguments: [Bool?.none, false, true])
    func givenAnyAnswerShouldIntroduceItOnceAndNotWait(vouched: Bool?) async throws {
        let daemon = DaemonProcess(pid: getpid(), token: Data(0..<32))
        let heard = OSAllocatedUnfairLock(initialState: [Data]())
        let listener = xpc_connection_create(nil, DispatchQueue(label: "listener"))
        xpc_connection_set_event_handler(listener) { peer in
            guard xpc_get_type(peer) == XPC_TYPE_CONNECTION else { return }
            xpc_connection_set_event_handler(peer) { message in
                guard xpc_get_type(message) == XPC_TYPE_DICTIONARY else { return }
                var length = 0
                let bytes = xpc_dictionary_get_data(message, "daemon", &length)
                let token = bytes.map { Data(bytes: $0, count: length) } ?? Data()
                heard.withLock { $0.append(token) }
                guard let vouched, let reply = xpc_dictionary_create_reply(message) else { return }
                xpc_dictionary_set_bool(reply, "vouched", vouched)
                xpc_connection_send_message(peer, reply)
            }
            xpc_connection_activate(peer)
        }
        xpc_connection_activate(listener)
        defer { xpc_connection_cancel(listener) }
        let endpoint = xpc_endpoint_create(listener)
        let installed = OSAllocatedUnfairLock(initialState: false)
        let tries = OSAllocatedUnfairLock(initialState: 0)
        let introduction = DaemonIntroduction(isInstalled: { installed.withLock { $0 } }) { queue in
            tries.withLock { $0 += 1 }
            let connection = xpc_connection_create_from_endpoint(endpoint)
            xpc_connection_set_target_queue(connection, queue)
            return connection
        }

        let began = ContinuousClock.now
        introduction.introduce(daemon)
        #expect(ContinuousClock.now - began < .seconds(1))
        // Nothing is tried without the app, and what is installed later is found.
        try await Task.sleep(for: .milliseconds(300))
        #expect(tries.withLock { $0 } == 0)
        installed.withLock { $0 = true }
        try await until { heard.withLock { !$0.isEmpty } }
        // Longer than the first pause.
        try await Task.sleep(for: .seconds(1.5))
        #expect(heard.withLock { $0 } == [daemon.token])

        // The daemon that follows it is introduced, though the connection stood.
        let next = DaemonProcess(pid: getpid(), token: Data(32..<64))
        introduction.introduce(next)
        try await until { heard.withLock { $0.count > 1 } }
        #expect(heard.withLock { $0 } == [daemon.token, next.token])
    }

    @Test func givenOneThatGoesAgainAndAgainShouldBeTriedOnceAMinute() {
        var pauses = DaemonIntroduction.Pauses()
        #expect((0..<8).map { _ in pauses.pause(after: 0.1) } == [1, 2, 4, 8, 16, 32, 60, 60])
        // One that held was thirdhand at work, which was updated now, say.
        #expect(pauses.pause(after: 3600) == 1)
        #expect(pauses.pause(after: 0.1) == 2)
    }

    private func until(_ done: () -> Bool) async throws {
        for _ in 0..<500 where !done() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }
}
#endif
