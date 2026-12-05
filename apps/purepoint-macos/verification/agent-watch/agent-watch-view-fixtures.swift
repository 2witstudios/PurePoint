// Dependency fixtures for isolated native component typechecking. This is not a whole-app build.
import SwiftUI
import Observation
@Observable @MainActor final class ProjectState {
    var projectRoot = "/tmp/project"
    var projectName = "purepoint"
    var allAgents: [AgentModel] = []
    var rootAgents: [AgentModel] = []
    var worktrees: [WorktreeModel] = []
    var worktreeMigrationMessage: String?
    let channel = ChannelState(projectRoot: "/tmp/project")
    let host: any ProjectHost = LocalProjectHost.shared
    let git = GitService.shared
    var projectId: String { projectRoot }
    var isRemote: Bool { false }
}
enum SidebarSelection: Hashable { case channel(String); case worktree(String, projectId: String? = nil) }
struct GHUnavailableView: View { var body: some View { EmptyView() } }
nonisolated enum PaneSplitNode { enum Axis { case vertical, horizontal } }
@MainActor final class SyntaxHighlightManager {
    init(textView: NSTextView) {}
    func setLanguage(_ language: EditorLanguage) {}
    func invalidate() {}
}
/// DiffListView aligns its header with the pane tab bar height.
enum PaneTabBar { static let height: CGFloat = 30 }
