#if os(macOS)
import Foundation
import Testing
import XPC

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

    @Test func givenATokenShouldSayItAsAgreedWithThirdhand() {
        let message = DaemonIntroduction.message(token: Data(0..<32))
        #expect(xpc_dictionary_get_count(message) == 2)
        #expect(xpc_dictionary_get_int64(message, "version") == 1)
        var length = 0
        let bytes = xpc_dictionary_get_data(message, "daemon", &length)
        #expect(bytes.map { Data(bytes: $0, count: length) } == Data(0..<32))
    }

    private func until(_ done: () -> Bool) async throws {
        for _ in 0..<500 where !done() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }
}
#endif
