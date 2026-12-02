import AppKit
import SwiftUI

// Git, filesystem and inline previews are inert. The inspector and compact chat are production views.
protocol ProjectHost: Sendable {
    var identity: String { get }
    var isLocal: Bool { get }
}

struct LocalProjectHost: ProjectHost {
    static let shared = Self()
    let identity = "local"
    let isLocal = true
}

struct GitService {
    static let shared = GitService(host: LocalProjectHost.shared)
    init(host: any ProjectHost) {}
    func fetchWorkingTreeChanges(worktreePath: String) async throws -> [FileDiff] { [] }
    func fetchWorkingTreeFileDiff(worktreePath: String, file: FileDiff) async throws -> FileDiff { file }
}

struct FileDiff: Identifiable {
    let filename: String
    var id: String { filename }
    let hunks: [Hunk] = []
    let added = 0
    let removed = 0
    let statusCode = ""
}

struct Hunk { let header: String; let lines: [DiffLine] }
struct DiffLine {
    enum Kind { case context }
    let type: Kind
    let content: String
    let oldLineNo: Int?
    let newLineNo: Int?
}

struct FileTreeNode {
    let relativePath: String
    let absolutePath: String
    let name: String
    let isDirectory: Bool
    let children: [FileTreeNode]
}

struct FileTreeState {
    let rootNodes: [FileTreeNode] = []
    func load(worktreePath: String, host: any ProjectHost) {}
    func refresh() {}
    func stopWatching() {}
    func collapseNode(_ node: FileTreeNode) {}
    func expandNode(_ node: FileTreeNode) {}
}

enum FileIOService {
    struct Contents { let isBinary = false; let content = "" }
    static func fileModificationDate(at path: String, host: any ProjectHost) async -> Date? { nil }
    static func readFile(at path: String, limit: Int, host: any ProjectHost) async throws -> Contents { Contents() }
}

struct EditorLanguage {
    static func detect(from filename: String) -> Self { Self() }
}

struct InlineCodeView: View {
    let hunks: [Hunk]
    let language: EditorLanguage
    var body: some View { EmptyView() }
}

enum PaneTabBar { static let height: CGFloat = 30 }
struct TabBarButton: View {
    let icon: String
    let help: String
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            Image(systemName: icon)
                .frame(width: 24, height: 22)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(help)
    }
}

enum HotkeyAction { case toggleSidebar, toggleWorkspaceSidebar, other }

private struct WorkspaceHeaderFixture: View {
    let state: WorkspaceFilesState
    let probes: Probes

    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                Color.gray.frame(height: PaneTabBar.height)
                Probe(name: "pane body", probes: probes)
            }
            .frame(minWidth: 160, maxWidth: .infinity, maxHeight: .infinity)
            .layoutPriority(1)
            .ignoresSafeArea(.container, edges: .top)

            WorkspaceFilesSidebar(state: state)
                .background(Probe(name: "inspector", probes: probes))
                .frame(minWidth: 240, idealWidth: 360, maxWidth: 640, maxHeight: .infinity)
                .ignoresSafeArea(.container, edges: .top)
        }
        .ignoresSafeArea(.container, edges: .top)
        .background(WindowChromeConfigurator())
    }
}

@MainActor
func checkWorkspaceFilesHeader(appState: AppState, defaults: UserDefaults) {
    let state = WorkspaceFilesState(rootPath: "/fixture")
    let probes = Probes()
    let host = NSHostingView(
        rootView: WorkspaceHeaderFixture(state: state, probes: probes)
            .environment(appState).defaultAppStorage(defaults))
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 1000, height: 600),
        styleMask: [.titled, .closable, .resizable, .fullSizeContentView],
        backing: .buffered, defer: false)
    window.contentView = host
    window.makeKeyAndOrderFront(nil)
    defer { window.orderOut(nil) }

    func settle() {
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        host.layoutSubtreeIfNeeded()
    }

    settle()
    let inspector = probes.views["inspector"]!
    let sidebar = inspector.convert(inspector.bounds, to: nil)
    precondition(abs(sidebar.maxY - host.convert(host.bounds, to: nil).maxY) < 1, "Inspector left the top strip")

    var labelLeading = sidebar.minX + 10
    var targets = WorkspaceFilesState.Mode.allCases.map { mode in
        let width = ceil((mode.rawValue as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 11)]).width)
        defer { labelLeading += width + 14 }
        return (label: mode.rawValue, x: labelLeading + width / 2)
    }
    targets.append((label: "Hide Workspace Sidebar", x: sidebar.maxX - 16))

    // Hit-test at the window frame, including the AppKit title bar. In this
    // inactive test window AppKit can consume mouse-downs during activation.
    let frameView = host.superview!
    for mode in WorkspaceFilesState.Mode.allCases {
        state.mode = mode
        settle()
        for target in targets {
            let location = NSPoint(x: target.x, y: sidebar.maxY - PaneTabBar.height / 2)
            let point = frameView.superview?.convert(location, from: nil) ?? location
            let hit = frameView.hitTest(point)
            precondition(
                hit.map { $0 !== host && $0.isDescendant(of: host) && inspector.isDescendant(of: $0) } == true,
                "\(target.label) in \(mode.rawValue) should hit the inspector header, got \(String(describing: hit))")
        }
    }
    print("Workspace inspector header hit-testing passed in Changes, Files and Point Guard")
}
