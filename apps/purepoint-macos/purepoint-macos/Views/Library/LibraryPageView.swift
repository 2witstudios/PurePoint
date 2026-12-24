import SwiftUI

/// The Agents & skills page, in the workspace's place: every skill, prompt, agent, swarm and trigger
/// preset of one daemon in a column, and the selected one beside it.
struct LibraryPageView: View {
    @Environment(AppState.self) private var appState
    @Environment(\.titlebarClearance) private var titlebarClearance
    @State private var sheet: LibrarySheet.Purpose?

    static let title = "Agents & skills"

    var body: some View {
        let library = appState.libraryState
        let roots = appState.libraryProjectRoots
        GeometryReader { geometry in
            let column = LibraryLayout.columnWidth(in: geometry.size.width)
            HStack(spacing: 0) {
                LibraryColumn(library: library, projectRoots: roots) { sheet = .new($0) }
                    .frame(width: column)
                SettingsLine(vertical: true)
                LibraryDetail(library: library, projectRoots: roots) { sheet = .duplicate($0) }
                    .frame(width: max(LibraryLayout.detailMinimum, geometry.size.width - column - 1))
            }
        }
        // Another machine's page is another page, with its own rows of the same names.
        .id(ObjectIdentifier(library))
        .clipped()
        .padding(.top, titlebarClearance.height)
        .background(Color(nsColor: .windowBackgroundColor))
        .task(id: LoadKey(roots: roots, daemon: ObjectIdentifier(library))) { await library.load(projectRoots: roots) }
        .sheet(item: $sheet) { purpose in
            LibrarySheet(library: library, projectRoots: roots, purpose: purpose)
                .presentedControlDefaults()
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("library-page")
    }

    /// The page reloads when a project opens or closes, and when the iPad's machine changes.
    private struct LoadKey: Equatable {
        let roots: [String]
        let daemon: ObjectIdentifier
    }
}
