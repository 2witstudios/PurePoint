import Foundation

/// Point Guard was removed: launch deletes what its chat saved on this iPhone.
enum PointGuardCleanup {
    /// Deletes everything, off the main thread; with nothing left it only looks.
    static func run() {
        Task.detached(priority: .utility) {
            removeDefaults(.standard)
            if let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
                removeFiles(in: support)
            }
        }
    }

    static func removeDefaults(_ defaults: UserDefaults) {
        for key in ["pg.hostSessions", "pg.hostCanceledIds", "pg.drafts"] { defaults.removeObject(forKey: key) }
    }

    /// The chat's unsent attachments and receipts, under Application Support.
    static func removeFiles(in applicationSupport: URL) {
        try? FileManager.default.removeItem(at: applicationSupport.appendingPathComponent("PiMobile", isDirectory: true))
    }
}
