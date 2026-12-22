import Foundation
import Security

/// Point Guard was removed: launch deletes what its chat and pairing saved on this device.
/// Never `~/.pi/agent`, which belongs to the person's own Pi.
nonisolated enum PointGuardCleanup {
    static let pairingService = "PurePoint.PointGuard.Pairing"

    /// Deletes everything, off the main thread; with nothing left it only looks.
    static func run() {
        Task.detached(priority: .utility) {
            removeDefaults(.standard)
            if let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
                removeFiles(in: support)
            }
            removePairings()
        }
    }

    static func removeDefaults(_ defaults: UserDefaults) {
        let removed: Set = ["PP_pointGuardPlays", "PP_pointGuardShowConversations", "PurePointPointGuardFolders"]
        for key in defaults.dictionaryRepresentation().keys where key.hasPrefix("pointguard.") || removed.contains(key) {
            defaults.removeObject(forKey: key)
        }
    }

    /// The bridge's state and the chat's unsent messages, under Application Support.
    static func removeFiles(in applicationSupport: URL) {
        for folder in ["PurePoint/PointGuard", "PurePoint.PointGuard"] {
            try? FileManager.default.removeItem(at: applicationSupport.appendingPathComponent(folder, isDirectory: true))
        }
    }

    /// The pairing secrets kept in the Keychain, one per bridge address.
    static func removePairings(service: String = pairingService) {
        var query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        #if os(macOS)
        // The Mac deletes one match per call without this; iOS deletes them all and rejects it.
        query[kSecMatchLimit as String] = kSecMatchLimitAll
        #endif
        _ = SecItemDelete(query as CFDictionary)
    }
}
