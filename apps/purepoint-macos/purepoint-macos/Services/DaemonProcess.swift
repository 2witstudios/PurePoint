#if os(macOS)
import Darwin
import Foundation
import os

/// The home and shell of the user this app runs as, from their account. `HOME` says whatever whoever
/// started the app put there.
nonisolated struct UserAccount: Equatable, Sendable {
    let name: String
    let home: String
    let shell: String

    static func current() -> UserAccount? {
        guard let entry = getpwuid(getuid())?.pointee, let name = entry.pw_name, let home = entry.pw_dir,
            let shell = entry.pw_shell
        else { return nil }
        return UserAccount(name: String(cString: name), home: String(cString: home), shell: String(cString: shell))
    }

    /// Whether `folder` is this account's home, whichever way it is written.
    func isHome(_ folder: URL) -> Bool {
        folder.resolvingSymlinksInPath().path == URL(fileURLWithPath: home).resolvingSymlinksInPath().path
    }

    /// The environment of the daemon, made here: with this app's own, whoever started the app could
    /// send the daemon to a home of their choice. The daemon asks a login shell for what agents need.
    /// Kept are the language, and the agent for SSH keys, which only `launchd` knows.
    func daemonEnvironment(inherited: [String: String]) -> [String: String] {
        var environment = inherited.filter { name, _ in
            name == "SSH_AUTH_SOCK" || name == "LANG" || name.hasPrefix("LC_")
        }
        environment["HOME"] = home
        environment["USER"] = name
        environment["LOGNAME"] = name
        environment["SHELL"] = shell
        environment["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
        environment["TMPDIR"] = Self.temporaryFolder()
        return environment
    }

    private static func temporaryFolder() -> String {
        var buffer = [CChar](repeating: 0, count: Int(PATH_MAX))
        let length = confstr(_CS_DARWIN_USER_TEMP_DIR, &buffer, buffer.count)
        return length > 0 && length <= buffer.count ? String(cString: buffer) : "/tmp/"
    }
}

/// A daemon this app started.
nonisolated struct DaemonProcess: Equatable, Sendable {
    let pid: pid_t
    /// The kernel's name for this process running this program, an `audit_token_t`. Nil if it
    /// couldn't be read.
    let token: Data?

    /// Starts `binary`, its errors going to `log` (a file descriptor, or -1 for nowhere).
    ///
    /// It starts suspended, so its token is read before its ID could be another's, as Apple's DTS
    /// describes it: https://developer.apple.com/forums/thread/842442
    static func start(_ binary: String, environment: [String: String], log: Int32) throws -> DaemonProcess {
        var actions: posix_spawn_file_actions_t?
        posix_spawn_file_actions_init(&actions)
        defer { posix_spawn_file_actions_destroy(&actions) }
        posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
        posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0)
        if log >= 0 {
            posix_spawn_file_actions_adddup2(&actions, log, 2)
        } else {
            posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0)
        }

        var attributes: posix_spawnattr_t?
        posix_spawnattr_init(&attributes)
        defer { posix_spawnattr_destroy(&attributes) }
        // As `Process` does it: a group of its own, no file but those above, and no signal blocked or ignored.
        var (none, all) = (sigset_t(), sigset_t())
        sigemptyset(&none)
        sigfillset(&all)
        posix_spawnattr_setsigmask(&attributes, &none)
        posix_spawnattr_setsigdefault(&attributes, &all)
        posix_spawnattr_setpgroup(&attributes, 0)
        posix_spawnattr_setflags(
            &attributes,
            Int16(
                POSIX_SPAWN_START_SUSPENDED | POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETPGROUP
                    | POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF))

        // With their types written out, since Swift 6.3 takes them for others.
        var arguments: [UnsafeMutablePointer<CChar>?] = [strdup(binary), strdup("--managed"), nil]
        var variables: [UnsafeMutablePointer<CChar>?] = environment.map { strdup("\($0.key)=\($0.value)") }
        variables.append(nil)
        defer { (arguments + variables).forEach { free($0) } }
        var pid: pid_t = 0
        let status = posix_spawn(&pid, binary, &actions, &attributes, &arguments, &variables)
        guard status == 0 else { throw POSIXError(POSIXErrorCode(rawValue: status) ?? .EIO) }

        reapOnceEnded(pid)
        let token = auditToken(of: pid)
        kill(pid, SIGCONT)
        return DaemonProcess(pid: pid, token: token)
    }

    private static let watched = OSAllocatedUnfairLock<[pid_t: any DispatchSourceProcess]>(initialState: [:])

    /// Takes note of its end, without which its ID would stay taken and seem alive.
    private static func reapOnceEnded(_ pid: pid_t) {
        let source = DispatchSource.makeProcessSource(identifier: pid, eventMask: .exit, queue: .global())
        source.setEventHandler {
            var status: Int32 = 0
            waitpid(pid, &status, 0)
            watched.withLock { $0.removeValue(forKey: pid) }?.cancel()
        }
        watched.withLock { $0[pid] = source }
        source.activate()
    }

    private static func auditToken(of pid: pid_t) -> Data? {
        var task = mach_port_t(MACH_PORT_NULL)
        guard task_name_for_pid(mach_task_self_, pid, &task) == KERN_SUCCESS else { return nil }
        defer { mach_port_deallocate(mach_task_self_, task) }
        var token = audit_token_t()
        var count = mach_msg_type_number_t(MemoryLayout<audit_token_t>.size / MemoryLayout<natural_t>.size)
        let status = withUnsafeMutablePointer(to: &token) { token in
            token.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(task, task_flavor_t(TASK_AUDIT_TOKEN), $0, &count)
            }
        }
        guard status == KERN_SUCCESS else { return nil }
        return withUnsafeBytes(of: token) { Data($0) }
    }
}
#endif
