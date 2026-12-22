import Foundation
import Security
import Testing

@testable import PurePoint

/// Point Guard was removed: launch deletes what it saved on this device, and nothing else.
struct PointGuardCleanupTests {
    @Test func givenSavedPointGuardDefaultsShouldRemoveOnlyThose() throws {
        let suite = "pp-point-guard-cleanup-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let removed = [
            "pointguard.clientId", "pointguard.drafts", "PP_pointGuardPlays", "PP_pointGuardShowConversations",
            "PurePointPointGuardFolders",
        ]
        for key in removed { defaults.set("saved", forKey: key) }
        // The automatic agent names setting stays.
        defaults.set(false, forKey: "PP_usePointGuardNames")

        PointGuardCleanup.removeDefaults(defaults)

        for key in removed { #expect(defaults.object(forKey: key) == nil, "\(key)") }
        #expect(defaults.object(forKey: "PP_usePointGuardNames") as? Bool == false)
    }

    @Test func givenSavedPointGuardFilesShouldRemoveOnlyItsFolders() throws {
        let files = FileManager.default
        let support = files.temporaryDirectory.appendingPathComponent("pp-point-guard-cleanup-\(UUID().uuidString)")
        defer { try? files.removeItem(at: support) }
        for folder in ["PurePoint/PointGuard/state", "PurePoint.PointGuard", "PurePoint/Other"] {
            try files.createDirectory(at: support.appendingPathComponent(folder), withIntermediateDirectories: true)
        }

        PointGuardCleanup.removeFiles(in: support)
        // A second launch finds nothing to do.
        PointGuardCleanup.removeFiles(in: support)

        #expect(!files.fileExists(atPath: support.appendingPathComponent("PurePoint/PointGuard").path))
        #expect(!files.fileExists(atPath: support.appendingPathComponent("PurePoint.PointGuard").path))
        #expect(files.fileExists(atPath: support.appendingPathComponent("PurePoint/Other").path))
    }

    #if os(macOS)
    @Test func givenABundleSealCacheShouldRemoveOnlyIt() throws {
        let files = FileManager.default
        let caches = files.temporaryDirectory.appendingPathComponent("pp-bundle-seal-\(UUID().uuidString)")
        defer { try? files.removeItem(at: caches) }
        for folder in ["bundle-seal", "Other"] {
            try files.createDirectory(at: caches.appendingPathComponent(folder), withIntermediateDirectories: true)
        }

        PointGuardCleanup.removeBundleSealCache(in: caches)
        // A second launch finds nothing to do.
        PointGuardCleanup.removeBundleSealCache(in: caches)

        #expect(!files.fileExists(atPath: caches.appendingPathComponent("bundle-seal").path))
        #expect(files.fileExists(atPath: caches.appendingPathComponent("Other").path))
    }
    #endif

    @Test func givenSavedPairingsShouldRemoveEveryOneOfTheService() throws {
        let service = "PurePoint.PointGuard.Tests.\(UUID().uuidString)"
        for account in ["ws://127.0.0.1:1/a", "ws://127.0.0.1:2/b"] {
            let item: [String: Any] = [
                kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
                kSecAttrAccount as String: account, kSecValueData as String: Data("secret".utf8),
            ]
            try #require(SecItemAdd(item as CFDictionary, nil) == errSecSuccess)
        }

        PointGuardCleanup.removePairings(service: service)

        let query: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service]
        #expect(SecItemCopyMatching(query as CFDictionary, nil) == errSecItemNotFound)
    }
}
