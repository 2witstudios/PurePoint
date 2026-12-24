import Foundation
import Testing
@testable import PurePoint

struct LibraryListTests {
    private let section = LibrarySection(
        kind: .prompts, error: "One project could not be read",
        groups: [
            LibraryGroup(
                id: "prompts",
                rows: [
                    LibraryRow(id: .prompt("a"), title: "Review-PR", description: "Reads a change", note: "Global"),
                    LibraryRow(id: .prompt("b"), title: "tidy", description: "Cleans up", note: "review-app"),
                ]),
            LibraryGroup(id: "empty", rows: []),
        ])

    @Test func findShouldMatchNamesAndDescriptionsWhateverTheCase() {
        #expect(section.finding("review")?.rows.map(\.title) == ["Review-PR"], "a project's name is neither")
        #expect(section.finding("  CLEANS ")?.rows.map(\.title) == ["tidy"])
    }

    @Test func findShouldHideWhatHoldsNothingItFound() {
        #expect(section.finding("e")?.groups.map(\.id) == ["prompts"])
        #expect(section.finding("nowhere") == nil)
    }

    @Test func anEmptyFindShouldChangeNothing() {
        #expect(section.finding(" ") == section)
    }

    #if os(macOS)
        @Test func findShouldKeepASkillsFilesWithTheirSkill() {
            let skills = LibrarySection(
                kind: .skills,
                groups: [
                    LibraryGroup(
                        id: "user", title: "Yours",
                        rows: [
                            LibraryRow(id: .skill("/s/a"), title: "alpha"),
                            LibraryRow(id: .skillFile("/s/a", path: "references/beta.md"), title: "references/beta.md"),
                            LibraryRow(id: .skill("/s/b"), title: "beta"),
                        ])
                ])
            #expect(skills.finding("alpha")?.rows.map(\.title) == ["alpha", "references/beta.md"])
            #expect(skills.finding("beta")?.rows.map(\.title) == ["beta"])
        }

        @Test func theSectionsShouldBeInTheirOrder() {
            #expect(LibraryKind.allCases.map(\.title) == ["Skills", "Prompts", "Agents", "Swarms", "Trigger presets"])
        }
    #else
        @Test func theIPadShouldHaveNoSkills() {
            #expect(LibraryKind.allCases.map(\.title) == ["Prompts", "Agents", "Swarms", "Trigger presets"])
        }
    #endif

    @Test func aNarrowPageShouldShrinkTheListFirstThenStopAt220() {
        #expect(LibraryLayout.columnWidth(in: 1200) == 300)
        #expect(LibraryLayout.columnWidth(in: 660) == 300)
        #expect(LibraryLayout.columnWidth(in: 620) == 260, "the right side keeps 360")
        #expect(LibraryLayout.columnWidth(in: 400) == 220)
    }
}
