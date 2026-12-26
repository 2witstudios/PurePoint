import SwiftUI

/// The Agents & skills page, in the workspace's place: every skill, prompt, agent, swarm and trigger
/// preset of one daemon and the person's own tools in a column, and the selected one beside it.
struct LibraryPageView: View {
    @Environment(AppState.self) private var appState
    @Environment(\.titlebarClearance) private var titlebarClearance
    @State private var sheet: PageSheet?

    private enum PageSheet: Identifiable {
        case item(LibrarySheet.Purpose)
        case newTool, bringInTools

        var id: String {
            switch self {
            case .item(let purpose): purpose.id
            case .newTool: "new-tool"
            case .bringInTools: "bring-in-tools"
            }
        }
    }

    static let title = "Agents & skills"

    var body: some View {
        let library = appState.libraryState
        let roots = appState.libraryProjectRoots
        GeometryReader { geometry in
            let column = LibraryLayout.columnWidth(in: geometry.size.width)
            HStack(spacing: 0) {
                LibraryColumn(library: library, projectRoots: roots) {
                    sheet = $0 == .tools ? .newTool : .item(.new($0))
                } onBringInTools: {
                    sheet = .bringInTools
                }
                    .frame(width: column)
                SettingsLine(vertical: true)
                LibraryDetail(library: library, projectRoots: roots) { sheet = .item(.duplicate($0)) }
                    .frame(width: max(LibraryLayout.detailMinimum, geometry.size.width - column - 1))
            }
        }
        // Another machine's page is another page, with its own rows of the same names.
        .id(ObjectIdentifier(library))
        .clipped()
        .padding(.top, titlebarClearance.height)
        .background(Color(nsColor: .windowBackgroundColor))
        .task(id: LoadKey(roots: roots, daemon: ObjectIdentifier(library))) { await library.load(projectRoots: roots) }
        .task(id: FollowKey(places: appState.toolPlaces, daemon: ObjectIdentifier(library))) {
            await library.tools.follow(appState.toolPlaces)
        }
        .sheet(item: $sheet) { sheet in
            Group {
                switch sheet {
                case .item(let purpose): LibrarySheet(library: library, projectRoots: roots, purpose: purpose)
                case .newTool: NewToolSheet(library: library)
                case .bringInTools: BringInToolsSheet(library: library)
                }
            }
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

    /// Tools are asked for again when a computer comes or goes.
    private struct FollowKey: Equatable {
        let places: [ToolPlace]
        let daemon: ObjectIdentifier
    }
}
