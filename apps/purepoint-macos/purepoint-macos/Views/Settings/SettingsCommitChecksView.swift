import SwiftUI

/// Settings › Commit checks: what each open project runs before Git commits or pushes.
struct SettingsCommitChecksView: View {
    @Environment(AppState.self) private var appState

    var body: some View {
        let state = appState.triggerSettingsState
        let roots = appState.libraryProjectRoots
        VStack(alignment: .leading, spacing: 16) {
            #if os(iOS)
                LibraryMachineBar()
            #endif
            Text("They must pass before Git commits or pushes. Each computer turns on its own.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if roots.isEmpty { Text("Open a project to see its checks.").foregroundStyle(.secondary) }
            ForEach(state.projects) { project in
                SettingsCard(title: project.name) {
                    SettingsCardSection { CommitChecksView(state: project.checks) }
                }
            }
        }
        .font(.system(size: 12.5))
        .task(id: LoadKey(roots: roots, daemon: state.socketPath)) { await state.load(projectRoots: roots) }
    }

    private struct LoadKey: Equatable {
        let roots: [String]
        let daemon: String
    }
}
