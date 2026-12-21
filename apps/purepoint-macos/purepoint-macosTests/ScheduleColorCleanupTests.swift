import Foundation
import Testing

@testable import PurePoint

/// Schedules were removed: launch deletes the event colors the Schedule calendar saved.
@MainActor
struct ScheduleColorCleanupTests {
    @Test func givenSavedScheduleColorsShouldRemoveOnlyThoseKeys() throws {
        let suite = "pp-schedule-colors-\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        defaults.set(3, forKey: "scheduleColor:nightly")
        defaults.set(6, forKey: "scheduleColor:weekly")
        defaults.set("dark", forKey: "appearance")

        AppState.removeScheduleColors(from: defaults)

        #expect(defaults.object(forKey: "scheduleColor:nightly") == nil)
        #expect(defaults.object(forKey: "scheduleColor:weekly") == nil)
        #expect(defaults.string(forKey: "appearance") == "dark")
    }
}
