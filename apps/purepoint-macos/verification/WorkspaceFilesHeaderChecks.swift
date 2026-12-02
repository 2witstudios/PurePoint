import AppKit
import SwiftUI

// Git and filesystem data are synthetic. The inspector and compact chat are production views.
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
    func fetchWorkingTreeChanges(worktreePath: String) async throws -> [FileDiff] {
        [FileDiff(filename: "change.swift"), FileDiff(filename: "second.swift")]
    }
    func fetchWorkingTreeFileDiff(worktreePath: String, file: FileDiff) async throws -> FileDiff { file }
}

struct FileDiff: Identifiable {
    let filename: String
    var id: String { filename }
    let hunks = [
        Hunk(
            header: "",
            lines: FileIOService.lines.map {
                DiffLine(type: .context, content: $0, oldLineNo: nil, newLineNo: nil)
            })
    ]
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
    let rootNodes: [FileTreeNode] = (0..<150).map { index in
        let name = "file-\(index).swift"
        return FileTreeNode(
            relativePath: name, absolutePath: "/fixture/\(name)", name: name, isDirectory: false,
            children: [])
    }
    func load(worktreePath: String, host: any ProjectHost) {}
    func refresh() {}
    func stopWatching() {}
    func collapseNode(_ node: FileTreeNode) {}
    func expandNode(_ node: FileTreeNode) {}
}

enum FileIOService {
    static let lines = (1...80).map { "let fixtureLine\($0) = \($0)" }
    struct Contents { let isBinary = false; let content = FileIOService.lines.joined(separator: "\n") }
    static func fileModificationDate(at path: String, host: any ProjectHost) async -> Date? { nil }
    static func readFile(at path: String, limit: Int, host: any ProjectHost) async throws -> Contents { Contents() }
}

struct EditorLanguage {
    static func detect(from filename: String) -> Self { Self() }
}

struct InlineCodeView: NSViewRepresentable {
    let hunks: [Hunk]
    let language: EditorLanguage
    func makeNSView(context: Context) -> NSTextView {
        let view = NSTextView()
        view.isEditable = false
        view.backgroundColor = .systemPink
        return view
    }
    func updateNSView(_ view: NSTextView, context: Context) {
        view.string = hunks.flatMap(\.lines).map(\.content).joined(separator: "\n")
    }
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSTextView, context: Context) -> CGSize? {
        proposal.width.map { CGSize(width: $0, height: CGFloat(hunks.flatMap(\.lines).count) * 16) }
    }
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
                .frame(width: 240)
                .frame(maxHeight: .infinity)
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

    precondition(abs(sidebar.width - 240) < 1, "Expected the minimum sidebar width")

    var labelLeading = sidebar.minX + 10
    let font = NSFont.systemFont(ofSize: 11)
    func textWidth(_ text: String) -> CGFloat {
        ceil((text as NSString).size(withAttributes: [.font: font]).width)
    }
    let modeTargets = WorkspaceFilesState.Mode.allCases.map { mode in
        let width = textWidth(mode.rawValue)
        defer { labelLeading += width + 14 + (mode == .changes ? 4 + textWidth("2") : 0) }
        return (label: mode.rawValue, x: labelLeading + width / 2)
    }
    let targets = modeTargets + [(label: "Hide Workspace Sidebar", x: sidebar.maxX - 16)]

    // Hit-test at the window frame, including the AppKit title bar. In this
    // inactive test window AppKit can consume mouse-downs during activation.
    let frameView = host.superview!
    func checkHeaderTargets() {
        for target in targets {
            let location = NSPoint(x: target.x, y: sidebar.maxY - PaneTabBar.height / 2)
            let point = frameView.superview?.convert(location, from: nil) ?? location
            let hit = frameView.hitTest(point)
            precondition(
                hit.map { $0 !== host && $0.isDescendant(of: host) && inspector.isDescendant(of: $0) } == true,
                "\(target.label) in \(state.mode.rawValue) should hit the inspector header, got \(String(describing: hit))"
            )
        }
    }

    func descendants(of view: NSView) -> [NSView] {
        [view] + view.subviews.flatMap { descendants(of: $0) }
    }

    func fileScrollView() -> NSScrollView {
        descendants(of: host).compactMap { $0 as? NSScrollView }.first!
    }

    func scroll(_ view: NSScrollView, to offset: CGFloat) {
        view.contentView.scroll(to: NSPoint(x: 0, y: offset))
        view.reflectScrolledClipView(view.contentView)
        settle()
    }

    func snapshot(_ name: String) -> NSBitmapImageRep {
        let strip = NSRect(x: sidebar.minX, y: sidebar.maxY - 90, width: sidebar.width, height: 90)
        let rect = host.convert(strip, from: nil)
        let bitmap = host.bitmapImageRepForCachingDisplay(in: rect)!
        host.cacheDisplay(in: rect, to: bitmap)
        if let prefix = ProcessInfo.processInfo.environment["PP_WORKSPACE_FILES_EVIDENCE"] {
            try! bitmap.representation(using: .png, properties: [:])!
                .write(to: URL(fileURLWithPath: "\(prefix)-\(name).png"))
        }
        return bitmap
    }

    func topPixels(_ image: NSBitmapImageRep, height: CGFloat) -> Data {
        let rows = Int(height * CGFloat(image.pixelsHigh) / 90)
        return Data(bytes: image.bitmapData!, count: rows * image.bytesPerRow)
    }

    func isPreviewVisible(_ image: NSBitmapImageRep, depth: CGFloat) -> Bool {
        let y = Int(depth * CGFloat(image.pixelsHigh) / 90)
        let pixel = image.colorAt(x: image.pixelsWide / 2, y: y)!.usingColorSpace(.deviceRGB)!
        return pixel.redComponent > 0.8 && pixel.greenComponent < 0.5
    }

    state.mode = .files
    state.loadTreeIfNeeded()
    state.togglePreview("file-0.swift")
    settle()
    let files = fileScrollView()
    let headerHeight = PaneTabBar.height + 1  // Include the divider.
    let filesHeader = topPixels(snapshot("files-top"), height: headerHeight)
    for offset: CGFloat in [75, 530, 2000] {
        scroll(files, to: offset)
        let image = snapshot("files-\(Int(offset))")
        precondition(
            topPixels(image, height: headerHeight) == filesHeader,
            "Files content drew above the selector divider at offset \(offset)")
        precondition(
            isPreviewVisible(image, depth: 45) == (offset < 1000),
            "Expected to scroll through an expanded preview and into tree rows")
        checkHeaderTargets()
    }
    func scrollToEnd(_ view: NSScrollView) {
        // Lazy rows can change the estimated document height as they are realized.
        for _ in 0..<5 {
            scroll(view, to: view.documentView!.frame.maxY - view.contentView.bounds.height)
            if abs(view.documentVisibleRect.maxY - view.documentView!.bounds.maxY) < 1 { return }
        }
        preconditionFailure("Did not reach end of tree")
    }
    scrollToEnd(files)
    precondition(
        topPixels(snapshot("files-bottom"), height: headerHeight) == filesHeader,
        "File rows drew above the selector divider near the bottom")
    checkHeaderTargets()

    state.togglePreview("file-149.swift")
    settle()
    scrollToEnd(files)
    let bottomPreview = snapshot("files-bottom-preview")
    precondition(
        topPixels(bottomPreview, height: headerHeight) == filesHeader && isPreviewVisible(bottomPreview, depth: 45),
        "The final file's preview must scroll below the selector divider")
    checkHeaderTargets()

    state.mode = .changes
    state.toggleFile(state.files[0])
    settle()
    let changes = fileScrollView()
    let pinnedHeaderHeight = headerHeight + 30
    let pinnedHeader = topPixels(snapshot("changes-top"), height: pinnedHeaderHeight)
    scroll(changes, to: 500)
    let diff = snapshot("changes-scrolled")
    precondition(
        topPixels(diff, height: pinnedHeaderHeight) == pinnedHeader && isPreviewVisible(diff, depth: 75),
        "The expanded diff must scroll beneath its pinned header")
    checkHeaderTargets()
    state.toggleFile(state.files[0])
    settle()
    precondition(!descendants(of: changes).contains { $0 is NSTextView }, "Diff did not collapse")

    state.mode = .pointGuard
    settle()
    checkHeaderTargets()
    state.mode = .files
    settle()
    precondition(
        state.expandedPreviews.contains("file-0.swift"),
        "Files must retain its expansion after switching modes")
    checkHeaderTargets()
    print("Workspace inspector checks passed (240pt, long tree, native preview, pinned diff and all mode selectors)")
}
