#if os(macOS)
import Foundation
import os.log

nonisolated private let logger = Logger(subsystem: "com.purepoint.macos", category: "CLIInstaller")

nonisolated enum CLIInstaller {
    private static let home = FileManager.default.homeDirectoryForCurrentUser
    private static let installDir = home.appendingPathComponent(".pu/bin")

    /// The one install per launch, off the main thread: copying the binaries takes a
    /// moment after an update. Started on first use.
    private static let installation = Task.detached(priority: .userInitiated) { installIfNeeded() }

    /// Begin installing; called as the app finishes launching so ~/.pu/bin is current
    /// before anything starts or judges a daemon.
    static func start() {
        _ = installation
    }

    /// Wait for this launch's install, starting it if nothing has yet.
    static func waitUntilInstalled() async {
        await installation.value
    }

    /// Copy the bundled `pu` and `pu-engine` to ~/.pu/bin. PurePoint's skills reach every
    /// agent through ~/.agents/skills, which the daemon keeps.
    private static func installIfNeeded() {
        guard let macosDir = Bundle.main.executableURL?.deletingLastPathComponent() else { return }

        // `pu` auto-starts only the engine beside it (or in ~/.pu/bin), so the
        // two are installed together.
        installBinary(named: "pu", from: macosDir)
        installBinary(named: "pu-engine", from: macosDir)
    }

    private static func installBinary(named name: String, from macosDir: URL) {
        let bundled = macosDir.appendingPathComponent(name)
        guard FileManager.default.isExecutableFile(atPath: bundled.path) else { return }

        let target = installDir.appendingPathComponent(name)

        if FileManager.default.isExecutableFile(atPath: target.path),
            isUpToDate(source: bundled, target: target)
        {
            return
        }

        try? FileManager.default.createDirectory(at: installDir, withIntermediateDirectories: true)
        installAtomically(bundled, to: target)
    }

    /// Copy to a temporary file, then rename it over `target`. Writing the target in
    /// place would modify the image of a daemon running from it, which macOS kills;
    /// rename swaps the directory entry, so a running process keeps its old file.
    private static func installAtomically(_ source: URL, to target: URL) {
        let fileManager = FileManager.default
        let temporary = target.deletingLastPathComponent().appendingPathComponent(
            ".\(target.lastPathComponent).tmp.\(ProcessInfo.processInfo.processIdentifier)")
        try? fileManager.removeItem(at: temporary)
        do {
            try fileManager.copyItem(at: source, to: temporary)
            try fileManager.setAttributes([.posixPermissions: 0o755], ofItemAtPath: temporary.path)
            guard rename(temporary.path, target.path) == 0 else {
                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
            }
        } catch {
            try? fileManager.removeItem(at: temporary)
            logger.error(
                "failed to install \(target.lastPathComponent, privacy: .public): \(error.localizedDescription, privacy: .public)"
            )
        }
    }

    private static func isUpToDate(source: URL, target: URL) -> Bool {
        guard let sourceAttrs = try? FileManager.default.attributesOfItem(atPath: source.path),
            let targetAttrs = try? FileManager.default.attributesOfItem(atPath: target.path),
            let sourceDate = sourceAttrs[.modificationDate] as? Date,
            let targetDate = targetAttrs[.modificationDate] as? Date
        else { return false }
        return targetDate >= sourceDate
    }
}
#endif
