import XCTest

@testable import PurePoint

final class SidebarWidthTests: XCTestCase {
    func testDragTracksThePointerBeforeSettling() {
        XCTAssertEqual(SidebarWidth.preview(93, capacity: 360), 93)
        XCTAssertEqual(SidebarWidth.settle(93, capacity: 360), 52)
        XCTAssertEqual(SidebarWidth.settle(115, capacity: 360), 120)
        XCTAssertEqual(SidebarWidth.settle(412, capacity: 360), 360)
    }

    func testWindowConstraintDoesNotRequireThePreferenceToBeOverwritten() {
        XCTAssertEqual(SidebarWidth.capacity(windowWidth: 501), 200)
        XCTAssertEqual(SidebarWidth.visible(preference: 320, capacity: 200), 200)
        XCTAssertEqual(SidebarWidth.visible(preference: 320, capacity: 100), 52)
        XCTAssertEqual(SidebarWidth.visible(preference: 320, capacity: 360), 320)
    }
}
