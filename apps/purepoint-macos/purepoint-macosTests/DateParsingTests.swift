import Foundation
import Testing
@testable import PurePoint

struct DateParsingTests {
    // 2026-03-01T09:00:00Z
    private static let reference = Date(timeIntervalSince1970: 1_772_355_600)

    @Test func givenFractionalSecondsShouldParse() throws {
        let date = try #require(DateParsing.iso8601("2026-03-01T09:00:00.250Z"))
        #expect(abs(date.timeIntervalSince(Self.reference) - 0.25) < 0.001)
    }

    @Test func givenNoFractionalSecondsShouldParse() {
        #expect(DateParsing.iso8601("2026-03-01T09:00:00Z") == Self.reference)
    }

    @Test func givenTimezoneOffsetShouldNormalizeToUTC() {
        #expect(DateParsing.iso8601("2026-03-01T11:00:00+02:00") == Self.reference)
        #expect(DateParsing.iso8601("2026-03-01T04:00:00.000-05:00") == Self.reference)
    }

    @Test(arguments: ["", "not a date", "2026-03-01", "1772355600"])
    func givenGarbageShouldReturnNil(_ input: String) {
        #expect(DateParsing.iso8601(input) == nil)
    }
}
