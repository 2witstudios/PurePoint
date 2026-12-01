#if os(macOS)
import CryptoKit
import Darwin
import Foundation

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
    case unreachable
}

nonisolated enum DaemonStartDecision: Equatable, Sendable {
    /// Use the daemon that is running.
    case attach
    /// No daemon answered: start one.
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
            expected.contentDigest = contentDigest(atPath: expectedEnginePath)
            running.contentDigest = contentDigest(atPath: image.path)
            // Replaced between the two reads: what was hashed is not the running image.
            if fileIdentity(atPath: image.path)?.isSameFile(as: running) != true { running.contentDigest = nil }
        }
        return (expected, running)
    }
}
#endif
