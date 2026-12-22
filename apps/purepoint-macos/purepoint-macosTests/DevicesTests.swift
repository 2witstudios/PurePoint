import XCTest

@testable import PurePoint

/// Settings › Devices.
final class DevicesTests: XCTestCase {
    @MainActor func testDevicesIsASettingsSection() {
        XCTAssertEqual(SettingsSection.devices.title, "Devices")
        XCTAssertEqual(SettingsSection.allCases.first { $0 != .general }, .devices)
    }
}
