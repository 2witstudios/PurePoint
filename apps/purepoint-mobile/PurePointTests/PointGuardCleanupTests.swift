import XCTest
@testable import PurePoint

/// Point Guard was removed: launch deletes what its chat saved on this iPhone, and nothing else.
final class PointGuardCleanupTests: XCTestCase {
    func testGivenSavedChatDefaultsShouldRemoveOnlyThose() throws {
        let suite = "point-guard-cleanup-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let removed = ["pg.hostSessions", "pg.hostCanceledIds", "pg.drafts"]
        for key in removed { defaults.set(["host": "saved"], forKey: key) }
        defaults.set("computer", forKey: "PP_mesh_last_machine")

        PointGuardCleanup.removeDefaults(defaults)

        for key in removed { XCTAssertNil(defaults.object(forKey: key), key) }
        XCTAssertEqual(defaults.string(forKey: "PP_mesh_last_machine"), "computer")
    }

    func testGivenSavedChatFilesShouldRemoveOnlyItsFolder() throws {
        let files = FileManager.default
        let support = files.temporaryDirectory.appendingPathComponent("point-guard-cleanup-\(UUID().uuidString)")
        defer { try? files.removeItem(at: support) }
        for folder in ["PiMobile/recovery", "Other"] {
            try files.createDirectory(at: support.appendingPathComponent(folder), withIntermediateDirectories: true)
        }

        PointGuardCleanup.removeFiles(in: support)
        // A second launch finds nothing to do.
        PointGuardCleanup.removeFiles(in: support)

        XCTAssertFalse(files.fileExists(atPath: support.appendingPathComponent("PiMobile").path))
        XCTAssertTrue(files.fileExists(atPath: support.appendingPathComponent("Other").path))
    }
}
