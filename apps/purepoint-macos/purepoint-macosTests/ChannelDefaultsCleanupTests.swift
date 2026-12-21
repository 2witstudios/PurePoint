import Foundation
import Testing

@testable import PurePoint

/// The project channel was removed: launch deletes the drafts and read marks it saved.
@MainActor
struct ChannelDefaultsCleanupTests {
    @Test func givenSavedChannelKeysShouldRemoveOnlyThoseKeys() throws {
        let suite = "pp-channel-defaults-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        defaults.set("hello", forKey: "channel./repo.draft")
        defaults.set("dark", forKey: "appearance")

        AppState.removeChannelDefaults(defaults)

        #expect(defaults.object(forKey: "channel./repo.draft") == nil)
        #expect(defaults.string(forKey: "appearance") == "dark")
    }
}
