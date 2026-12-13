import SwiftUI

struct DetailView: View {
    @Binding var selection: SidebarSelection?
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(\.titlebarClearance) private var titlebarClearance

    var body: some View {
        Group {
            if let selection {
                selectedContent(selection)
            } else {
                placeholderContent
            }
        }
        // A view without a top strip of its own starts below the traffic lights instead.
        .padding(.top, drawsTopStrip ? 0 : titlebarClearance.height)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Workspaces and the dashboard open with a pane tab strip, which moves its own contents
    /// aside for the traffic lights.
    private var drawsTopStrip: Bool {
        switch selection {
        case .workspace, .nav(.dashboard): true
        default: false
        }
    }

    private var placeholderContent: some View {
        VStack(spacing: 12) {
            Image(systemName: "sidebar.left")
                .font(.system(size: 40))
                .foregroundStyle(.tertiary)
            Text("Select an item")
                .font(.title3)
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private func selectedContent(_ selection: SidebarSelection) -> some View {
        switch selection {
        // Every workspace renders as a grid. A one-pane workspace is a grid of one, which
        // is why selecting its row drops the user straight into the terminal.
        case .workspace(let id):
            if registry.workspace(id: id)?.isPointGuard == true {
                PointGuardView(selection: $selection)
            } else if registry.workspace(id: id) != nil {
                if let rootPath = appState.fileRoot(forWorkspace: id, registry: registry) {
                    WorkspaceFilesLayout(rootPath: rootPath, host: appState.host(forWorkspace: id, registry: registry)) {
                        PaneGridView(workspaceId: id)
                    }
                } else {
                    PaneGridView(workspaceId: id)
                }
            } else {
                placeholderView(icon: "rectangle.split.2x2", title: "Workspace not found")
            }

        case .nav(let item):
            switch item {
            case .dashboard:
                PointGuardView(selection: $selection)
            case .agents:
                AgentsHubView()
            case .schedule:
                ScheduleView()
            }

        case .environment(let machineId):
            let machine = appState.machines.first { $0.id == machineId }
            placeholderView(icon: "desktopcomputer", title: machine?.machine.name ?? appState.localMachineName)

        case .worktree(let id, let projectId):
            if let project = appState.projectState(forWorktreeId: id, inProject: projectId),
                let wt = project.worktrees.first(where: { $0.id == id })
            {
                WorktreeDetailView(worktree: wt, project: project)
            } else {
                placeholderView(icon: "arrow.triangle.branch", title: "Worktree not found")
            }

        case .channel(let projectId):
            if let project = appState.projectState(forId: projectId) {
                ProjectChannelView(project: project)
            } else {
                placeholderView(icon: "bubble.left.and.bubble.right", title: "Project channel")
            }
        case .project(let projectId):
            if let project = appState.projectState(forId: projectId) {
                ProjectDetailView(project: project, selection: $selection)
            } else {
                placeholderView(icon: "folder.fill", title: "Project")
            }
        case .projectGroup(_, let checkout):
            // A project shows the checkout pinned when it was selected (RF-6), never whichever
            // is primary now; one that left the project says so.
            if let project = appState.projectState(forId: checkout) {
                ProjectDetailView(project: project, selection: $selection)
            } else {
                placeholderView(
                    icon: "folder.fill",
                    title: appState.pinnedCheckoutUnavailableReason(checkout) ?? "Project")
            }
        }
    }

    private func placeholderView(icon: String, title: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: icon)
                .font(.system(size: 40))
                .foregroundStyle(.secondary)
            Text(title)
                .font(.title3)
                .foregroundStyle(.primary)
        }
    }
}
