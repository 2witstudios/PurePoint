#if os(macOS)
import CryptoKit
import Darwin
import Foundation
import os

/// The file an engine runs from, as the filesystem identifies it. Paths and
/// modification times cannot tell engines apart: an install renames a new file over
/// `~/.pu/bin/pu-engine`, so a daemon started from the old one still reports that
/// path, and installs keep the build's modification time.
nonisolated struct EngineFileIdentity: Equatable, Sendable {
    let device: UInt64
    let inode: UInt64
    /// SHA-256 of the file's contents, read only when the device and inode differ
    /// and the file can still be opened. A daemon whose file was replaced on disk
    /// has none: its image can no longer be read, and is by definition not current.
    var contentDigest: String?

    func isSameFile(as other: EngineFileIdentity) -> Bool {
        device == other.device && inode == other.inode
    }

    /// The same file, or a copy of it (the bundle's engine installed to `~/.pu/bin`).
    func isSameEngine(as other: EngineFileIdentity) -> Bool {
        if isSameFile(as: other) { return true }
        guard let contentDigest, let otherDigest = other.contentDigest else { return false }
        return contentDigest == otherDigest
    }
}

/// What a health probe of the local daemon found.
nonisolated enum DaemonHealth: Equatable, Sendable {
    case healthy(pid: Int, protocolVersion: Int)
    /// Alive, but turned the connection away at its connection limit: it said
    /// nothing about its version.
    case busy
    /// Nothing listens: no socket file, or the connection was refused.
    case absent
    /// No answer: the connection closed or the probe timed out.
    case unreachable
}

/// How the app waits for the local daemon before and after starting one (PERF-LAUNCH-5).
nonisolated enum DaemonStartupPolicy {
    /// How often a just-started daemon is probed. A cold daemon binds its socket within
    /// tens of milliseconds and a refused probe costs well under one, so a short fixed
    /// interval sees it healthy at most one interval late.
    static let launchPollInterval: Duration = .milliseconds(25)
    /// How long a just-started daemon has to answer.
    static let startupBudget: Duration = .seconds(3)
    /// Pause between probes of a daemon that may be alive but did not answer.
    static let retryDelay: Duration = .milliseconds(250)

    /// Whether to probe again before deciding a daemon must be started. A probe nobody
    /// answered is retried, so one slow answer from a busy daemon is not mistaken for a dead
    /// one (which would kill its agents). When nothing listens and no daemon process is
    /// alive, waiting cannot change that: launch at once. A live daemon process whose listen
    /// queue is full also refuses connections, so it gets the same retries.
    static func shouldProbeAgain(
        after health: DaemonHealth, attempt: Int, of attempts: Int, daemonProcessAlive: Bool
    ) -> Bool {
        guard attempt + 1 < attempts else { return false }
        switch health {
        case .healthy, .busy: return false
        case .absent: return daemonProcessAlive
        case .unreachable: return true
        }
    }

    /// The delay before the next probe of a just-started daemon, nil once the budget is spent.
    static func nextPoll(afterElapsed elapsed: Duration) -> Duration? {
        elapsed < startupBudget ? launchPollInterval : nil
    }

    /// What one look at the daemon came to.
    nonisolated enum Pass: Equatable, Sendable {
        /// The one that runs was judged and kept.
        case kept
        /// This app's was started and answers.
        case started
        /// This app's was started, but another answers: one that took the daemon lock first, such as an
        /// old one a service or a `pu` command started at that moment. Nothing has judged it yet.
        case overtaken
    }

    /// Looks again while another daemon got in first, so an old one is replaced whoever started it.
    /// Bounded: something that keeps starting its own must not be fought forever. True if a daemon was
    /// started.
    static func settle(attempts: Int = 5, _ pass: (_ attempt: Int) async throws -> Pass) async throws -> Bool {
        for attempt in 0..<attempts {
            switch try await pass(attempt) {
            case .kept: return attempt > 0
            case .started: return true
            case .overtaken: continue
            }
        }
        return true
    }

    nonisolated enum LaunchOutcome: Equatable, Sendable {
        /// A daemon answers; `ownedPid` is set only if it is the process this app started.
        case alive(ownedPid: Int?)
        case keepPolling
    }

    /// What a probe of a just-started daemon means. Only claim ownership if the daemon
    /// answering is the one started, otherwise a racing app instance's daemon would be shut
    /// down on quit. A BUSY daemon is alive but cannot be ours (ours would be brand new), so
    /// it is attached to without ownership.
    static func launchOutcome(of health: DaemonHealth, launchedPid: Int? = nil) -> LaunchOutcome {
        switch health {
        case .healthy(let pid, _): .alive(ownedPid: pid == launchedPid ? pid : nil)
        case .busy: .alive(ownedPid: nil)
        case .absent, .unreachable: .keepPolling
        }
    }
}

/// A file as last seen on disk: a digest read at one stamp holds while the stamp does. An
/// install renames a new file into place (new inode) and a rewrite changes size or mtime.
nonisolated struct EngineFileStamp: Hashable, Sendable {
    let path: String
    let device: UInt64
    let inode: UInt64
    let size: Int64
    /// Modification time in nanoseconds since the epoch.
    let modified: Int64

    static func read(atPath path: String) -> EngineFileStamp? {
        var info = stat()
        guard stat(path, &info) == 0 else { return nil }
        return EngineFileStamp(
            path: path,
            device: UInt64(UInt32(bitPattern: info.st_dev)),
            inode: UInt64(info.st_ino),
            size: Int64(info.st_size),
            modified: Int64(info.st_mtimespec.tv_sec) * 1_000_000_000 + Int64(info.st_mtimespec.tv_nsec))
    }
}

/// Engine content digests by file stamp, so a copied 37MB engine is hashed once per
/// version rather than on every `ensureDaemon`.
nonisolated struct EngineDigestCache: Sendable {
    private var digests: [String: (stamp: EngineFileStamp, digest: String)] = [:]

    func digest(for stamp: EngineFileStamp) -> String? {
        guard let entry = digests[stamp.path], entry.stamp == stamp else { return nil }
        return entry.digest
    }

    mutating func store(_ digest: String, for stamp: EngineFileStamp) {
        digests[stamp.path] = (stamp, digest)
    }
}

nonisolated enum DaemonStartDecision: Equatable, Sendable {
    /// Use the daemon that is running.
    case attach
    /// Nothing listens: start one and stop nothing. A daemon writes its PID file before it
    /// binds its socket, so a live pid here may be a daemon still starting (another app
    /// instance's, or one with a long initialization). Ours exits on the daemon lock if so,
    /// and the launch poll attaches to the other once it answers.
    case start
    /// A daemon accepted connections but never answered, through every retry: it is wedged.
    /// Stop the process the PID file names, then start one.
    case launch
    /// A daemon is running but is not the engine this app ships: stop it, start ours.
    case restart(DaemonRestartReason)
}

nonisolated enum DaemonRestartReason: Equatable, Sendable {
    case protocolMismatch(daemon: Int, app: Int)
    case executableMismatch
}

nonisolated enum DaemonCompatibility {
    /// Decide what to do with the local daemon on `ensureDaemon`.
    ///
    /// - `expectedEngine`: the engine the daemon must run, nil when there is none to
    ///   hold it to; then only the protocol is checked. On launch this is the app
    ///   bundle's `pu-engine`: a development app has none, and its engine (from PATH or
    ///   `~/.cargo/bin`) is only held to by a restart after that file changes.
    /// - `runningEngine`: the file the daemon's image was mapped from, nil when it
    ///   could not be read. Restarting stops every agent the daemon runs, so an
    ///   unknown image with a matching protocol is attached to, not killed.
    static func decide(
        health: DaemonHealth,
        appProtocolVersion: Int,
        expectedEngine: EngineFileIdentity?,
        runningEngine: EngineFileIdentity?
    ) -> DaemonStartDecision {
        switch health {
        case .absent:
            return .start
        case .unreachable:
            return .launch
        case .busy:
            return .attach
        case .healthy(_, let protocolVersion):
            if protocolVersion != appProtocolVersion {
                return .restart(.protocolMismatch(daemon: protocolVersion, app: appProtocolVersion))
            }
            guard let expectedEngine, let runningEngine else { return .attach }
            return runningEngine.isSameEngine(as: expectedEngine) ? .attach : .restart(.executableMismatch)
        }
    }

    /// What to stop before starting a daemon after `decision`.
    nonisolated enum StopAction: Equatable, Sendable {
        case none
        /// The PID file names no live daemon: remove it.
        case clearStalePidFile
        /// Stop this daemon process.
        case stop(pid_t)
    }

    /// Only a daemon that answered (restart) or is wedged (`.launch`) is stopped, never one
    /// that merely has not bound its socket yet (`.start`): stopping a daemon stops every
    /// agent it runs. `isLiveDaemon` tells whether a pid is a running pu-engine.
    static func stopAction(
        for decision: DaemonStartDecision, reportedPid: pid_t?, pidFilePid: pid_t?,
        isLiveDaemon: (pid_t) -> Bool
    ) -> StopAction {
        switch decision {
        case .attach:
            return .none
        case .restart:
            guard let reportedPid, reportedPid > 0, isLiveDaemon(reportedPid) else { return .none }
            return .stop(reportedPid)
        case .start, .launch:
            guard let pidFilePid else { return .none }
            guard pidFilePid > 0, isLiveDaemon(pidFilePid) else { return .clearStalePidFile }
            return decision == .launch ? .stop(pidFilePid) : .none
        }
    }

    /// Whether the engine at `path` is the one in this app or the one it installs in `home`.
    static func isInstalledEngine(_ path: String, bundled: String, home: String) -> Bool {
        func real(_ path: String) -> String { URL(fileURLWithPath: path).resolvingSymlinksInPath().path }
        return [bundled, home + "/.pu/bin/pu-engine"].map(real).contains(real(path))
    }

    /// True if `pid` is a pu-engine. A daemon killed outright leaves its PID file
    /// behind, and the pid may since have been reused by an unrelated process.
    ///
    /// By the name it was started under, not by its file's path: an update moves the old app aside and
    /// deletes it, and macOS then has no path for a daemon that still runs from it.
    static func isEngine(pid: pid_t) -> Bool {
        var name = [CChar](repeating: 0, count: 2 * Int(MAXCOMLEN) + 1)
        guard proc_name(pid, &name, UInt32(name.count)) > 0 else { return false }
        return String(cString: name) == "pu-engine"
    }

    // MARK: - Reading identities

    /// Identity of the file at `path` now.
    static func fileIdentity(atPath path: String) -> EngineFileIdentity? {
        var info = stat()
        guard stat(path, &info) == 0 else { return nil }
        return EngineFileIdentity(device: UInt64(UInt32(bitPattern: info.st_dev)), inode: UInt64(info.st_ino))
    }

    /// The running process's executable as mapped into memory, with the path it was
    /// mapped from. The first file-backed region of a process is its main image, and
    /// its device and inode stay those of the file the process started from even after
    /// another file is renamed over that path.
    static func runningImage(pid: pid_t) -> (identity: EngineFileIdentity, path: String)? {
        var info = proc_regionwithpathinfo()
        let size = Int32(MemoryLayout<proc_regionwithpathinfo>.size)
        var address: UInt64 = 0
        for _ in 0..<16 {
            guard proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, address, &info, size) == size else { return nil }
            let path = withUnsafeBytes(of: info.prp_vip.vip_path) { bytes in
                String(decoding: bytes.prefix(while: { $0 != 0 }), as: UTF8.self)
            }
            if !path.isEmpty {
                let stat = info.prp_vip.vip_vi.vi_stat
                return (
                    EngineFileIdentity(device: UInt64(stat.vst_dev), inode: stat.vst_ino),
                    path
                )
            }
            let next = info.prp_prinfo.pri_address + info.prp_prinfo.pri_size
            guard next > address else { return nil }
            address = next
        }
        return nil
    }

    private static let digestCache = OSAllocatedUnfairLock(initialState: EngineDigestCache())

    /// `contentDigest`, reused while the file's stamp is unchanged.
    static func cachedContentDigest(atPath path: String) -> String? {
        guard let stamp = EngineFileStamp.read(atPath: path) else { return nil }
        if let digest = digestCache.withLock({ $0.digest(for: stamp) }) { return digest }
        guard let digest = contentDigest(atPath: path) else { return nil }
        // Changed while it was read: what was hashed may be neither version.
        guard EngineFileStamp.read(atPath: path) == stamp else { return digest }
        digestCache.withLock { $0.store(digest, for: stamp) }
        return digest
    }

    static func contentDigest(atPath path: String) -> String? {
        guard let handle = FileHandle(forReadingAtPath: path) else { return nil }
        defer { try? handle.close() }
        var hasher = SHA256()
        do {
            // nil or empty at end of file.
            while let chunk = try handle.read(upToCount: 1 << 20), !chunk.isEmpty {
                hasher.update(data: chunk)
            }
        } catch {
            return nil
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    /// The expected engine's and the daemon `pid`'s identities, with content digests
    /// read only when they are different files and the daemon's file is still the one
    /// at its path (so reading that path reads the running image).
    static func identities(
        expectedEnginePath: String?, daemonPid: Int
    ) -> (expected: EngineFileIdentity?, running: EngineFileIdentity?) {
        guard let expectedEnginePath, var expected = fileIdentity(atPath: expectedEnginePath) else {
            return (nil, nil)
        }
        guard let image = runningImage(pid: pid_t(daemonPid)) else { return (expected, nil) }
        var running = image.identity
        if !running.isSameFile(as: expected), fileIdentity(atPath: image.path)?.isSameFile(as: running) == true {
            expected.contentDigest = cachedContentDigest(atPath: expectedEnginePath)
            running.contentDigest = cachedContentDigest(atPath: image.path)
            // Replaced between the two reads: what was hashed is not the running image.
            if fileIdentity(atPath: image.path)?.isSameFile(as: running) != true { running.contentDigest = nil }
        }
        return (expected, running)
    }
}
#endif
