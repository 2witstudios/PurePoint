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
    @MainActor static var fixtureFiles = [FileDiff(filename: "change.swift"), FileDiff(filename: "second.swift")]
    init(host: any ProjectHost) {}
    @MainActor
    func fetchWorkingTreeChanges(worktreePath: String) async throws -> [FileDiff] {
        Self.fixtureFiles
    }
    func fetchWorkingTreeFileDiff(worktreePath: String, file: FileDiff) async throws -> FileDiff { file }
}

struct FileDiff: Identifiable {
    let filename: String
    var id: String { filename }
    var hunks: [Hunk] { Self.fixtureHunks }
    private static let fixtureHunks = [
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

final class FixturePreview: NSTextView {
    static let marker = NSColor(srgbRed: 1, green: 0, blue: 0.5, alpha: 1)
    var drawsFixtureMarker = true {
        didSet { needsDisplay = true }
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard drawsFixtureMarker else { return }
        // Paint the probe ourselves, just as the production native preview paints
        // its gutter. TextKit can limit its background to the text container.
        let gutter = NSRect(
            x: bounds.minX + bounds.width * 0.65, y: bounds.minY,
            width: bounds.width * 0.35, height: bounds.height)
        Self.marker.setFill()
        dirtyRect.intersection(gutter).fill()
    }
}

struct InlineCodeView: NSViewRepresentable {
    let hunks: [Hunk]
    let language: EditorLanguage
    func makeNSView(context: Context) -> FixturePreview {
        let view = FixturePreview()
        view.isEditable = false
        view.backgroundColor = .clear
        return view
    }
    func updateNSView(_ view: FixturePreview, context: Context) {
        view.string = hunks.flatMap(\.lines).map(\.content).joined(separator: "\n")
    }
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: FixturePreview, context: Context) -> CGSize? {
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
    var width: CGFloat = 240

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
                .frame(width: width)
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

    // Hit-test at the window frame, including the AppKit title bar. In this
    // inactive test window AppKit can consume mouse-downs during activation.
    let frameView = host.superview!
    func checkHeaderTargets(compact: Bool = false) {
        let sidebar = inspector.convert(inspector.bounds, to: nil)
        var targets = [(label: "Hide Workspace Sidebar", x: sidebar.maxX - 16)]
        if compact {
            targets.append((label: "Workspace mode menu", x: sidebar.minX + 21))
        } else {
            let font = NSFont.systemFont(ofSize: 11)
            func textWidth(_ text: String) -> CGFloat {
                ceil((text as NSString).size(withAttributes: [.font: font]).width)
            }
            var leading = sidebar.minX + 10
            for mode in WorkspaceFilesState.Mode.allCases {
                let width = textWidth(mode.rawValue)
                targets.append((label: mode.rawValue, x: leading + width / 2))
                leading += width + 8
                if mode == .changes, !state.files.isEmpty {
                    leading += 4 + textWidth(state.files.count.formatted())
                }
            }
        }
        for target in targets {
            let location = NSPoint(x: target.x, y: sidebar.maxY - PaneTabBar.height / 2)
            let point = frameView.superview?.convert(location, from: nil) ?? location
            let hit = frameView.hitTest(point)
            if target.label == "Workspace mode menu" {
                let popup = hit as? NSPopUpButton
                precondition(
                    popup?.isDescendant(of: host) == true && popup?.isEnabled == true,
                    "Compact selector must hit the native mode menu")
                continue
            }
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

    func visiblePreview(in scroll: NSScrollView) -> FixturePreview? {
        let sidebar = inspector.convert(inspector.bounds, to: nil)
        for case let preview as FixturePreview in descendants(of: scroll) {
            let frame = preview.convert(preview.bounds, to: nil)
            if frame.minY < sidebar.maxY - PaneTabBar.height, frame.maxY > sidebar.minY,
                preview.bounds.height > sidebar.height
            {
                return preview
            }
        }
        return nil
    }

    func waitForPreview(in scroll: NSScrollView) -> FixturePreview {
        let deadline = ProcessInfo.processInfo.systemUptime + 3
        repeat {
            if let preview = visiblePreview(in: scroll) { return preview }
            settle()
        } while ProcessInfo.processInfo.systemUptime < deadline
        preconditionFailure("Expanded \(state.mode.rawValue) preview did not lay out in the viewport")
    }

    func scrollPreview(fraction: CGFloat, toDepth depth: CGFloat, in view: NSScrollView) {
        let clip = view.contentView
        let deadline = ProcessInfo.processInfo.systemUptime + 3
        repeat {
            guard let preview = visiblePreview(in: view) else {
                if fraction == 1 { return }  // The lazy stack released the preview as it scrolled out.
                settle()
                continue
            }
            let sidebar = inspector.convert(inspector.bounds, to: nil)
            let target = clip.convert(NSPoint(x: sidebar.midX, y: sidebar.maxY - depth), from: nil)
            let bounds = preview.bounds
            let y =
                preview.isFlipped
                ? bounds.minY + fraction * bounds.height : bounds.maxY - fraction * bounds.height
            let anchor = clip.convert(NSPoint(x: bounds.midX, y: y), from: preview)
            if abs(anchor.y - target.y) <= 1 { return }
            scroll(view, to: clip.bounds.minY + anchor.y - target.y)
        } while ProcessInfo.processInfo.systemUptime < deadline
        preconditionFailure("Preview anchor did not settle at fraction \(fraction); clip bounds \(clip.bounds)")
    }

    let evidence = ProcessInfo.processInfo.environment["PP_WORKSPACE_FILES_EVIDENCE"]
    func snapshot(_ name: String) -> NSBitmapImageRep {
        let sidebar = inspector.convert(inspector.bounds, to: nil)
        let strip = NSRect(x: sidebar.minX, y: sidebar.maxY - 90, width: sidebar.width, height: 90)
        let rect = host.convert(strip, from: nil)
        let bitmap = host.bitmapImageRepForCachingDisplay(in: rect)!
        host.cacheDisplay(in: rect, to: bitmap)
        if let prefix = evidence {
            try! bitmap.representation(using: .png, properties: [:])!
                .write(to: URL(fileURLWithPath: "\(prefix)-\(name).png"))
        }
        return bitmap
    }

    func topPixels(_ image: NSBitmapImageRep, height: CGFloat) -> Data {
        let rows = Int(height * CGFloat(image.pixelsHigh) / 90)
        return Data(bytes: image.bitmapData!, count: rows * image.bytesPerRow)
    }

    func previewPixel(_ image: NSBitmapImageRep, depth: CGFloat) -> NSColor {
        let y = Int(depth * CGFloat(image.pixelsHigh) / 90)
        // Sample the fixture's solid gutter, away from the text and scroller.
        return image.colorAt(x: image.pixelsWide * 3 / 4, y: y)!.usingColorSpace(.sRGB)!
    }

    func isPreviewVisible(_ image: NSBitmapImageRep, depth: CGFloat) -> Bool {
        let pixel = previewPixel(image, depth: depth)
        return pixel.redComponent > 0.8 && pixel.greenComponent < 0.5
    }

    func reportPreview(_ name: String, in scroll: NSScrollView, image: NSBitmapImageRep, at depth: CGFloat) {
        guard evidence != nil else { return }
        let sidebar = inspector.convert(inspector.bounds, to: nil)
        let point = NSPoint(x: sidebar.minX + 0.75 * sidebar.width, y: sidebar.maxY - depth)
        let frame = visiblePreview(in: scroll).map { $0.convert($0.bounds, to: nil) }
        let pixel = previewPixel(image, depth: depth)
        let line =
            "\(name): clip \(scroll.contentView.bounds), preview \(String(describing: frame)), "
            + "sample \(point) sRGB \(pixel.redComponent),\(pixel.greenComponent),\(pixel.blueComponent)\n"
        FileHandle.standardError.write(Data(line.utf8))
    }

    func hasTreeRowInk(_ image: NSBitmapImageRep) -> Bool {
        let scale = CGFloat(image.pixelsHigh) / 90
        for y in Int(35 * scale)..<Int(85 * scale) {
            let background = image.colorAt(x: image.pixelsWide * 3 / 4, y: y)
            for x in Int(24 * scale)..<Int(100 * scale) {
                if image.colorAt(x: x, y: y) != background { return true }
            }
        }
        return false
    }

    func headerImage(width: CGFloat, count: Int) -> NSBitmapImageRep {
        let files = (0..<count).map { FileDiff(filename: "sample-\($0).swift") }
        GitService.fixtureFiles = files
        state.files = files
        host.rootView = WorkspaceHeaderFixture(state: state, probes: probes, width: width)
            .environment(appState).defaultAppStorage(defaults)
        settle()
        precondition(abs(inspector.frame.width - width) < 1, "Fixture did not adopt the requested width")
        return snapshot("header-\(Int(width))-\(count)")
    }

    func leadingHeaderPixels(_ image: NSBitmapImageRep, width: CGFloat) -> Data {
        let scale = CGFloat(image.pixelsHigh) / 90
        let bytes = Int(width * scale) * image.bitsPerPixel / 8
        let rows = Int(PaneTabBar.height * scale)
        return (0..<rows).reduce(into: Data()) { result, row in
            result.append(image.bitmapData! + row * image.bytesPerRow, count: bytes)
        }
    }

    let initialFiles = GitService.fixtureFiles
    defer { GitService.fixtureFiles = initialFiles }
    state.mode = .files
    for count in [1, 12, 99_999] {
        let wide = headerImage(width: 360, count: count)
        let narrow = headerImage(width: 240, count: count)
        precondition(
            leadingHeaderPixels(wide, width: 208) == leadingHeaderPixels(narrow, width: 208),
            "Mode labels and count must render as at the wide width, for \(count) changes")
        checkHeaderTargets()
    }
    let smallCount = headerImage(width: 222, count: 1)
    checkHeaderTargets()
    let largeCount = headerImage(width: 222, count: 99_999)
    checkHeaderTargets(compact: true)
    let compact = headerImage(width: 160, count: 12)
    precondition(
        leadingHeaderPixels(largeCount, width: 100) == leadingHeaderPixels(compact, width: 100),
        "A large count should trigger the same compact selector as a tighter width")
    precondition(
        leadingHeaderPixels(smallCount, width: 100) != leadingHeaderPixels(compact, width: 100),
        "A small count should keep the full selector when it fits")
    checkHeaderTargets(compact: true)

    GitService.fixtureFiles = initialFiles
    state.files = initialFiles
    host.rootView = WorkspaceHeaderFixture(state: state, probes: probes)
        .environment(appState).defaultAppStorage(defaults)
    settle()

    state.mode = .files
    state.loadTreeIfNeeded()
    state.togglePreview("file-0.swift")
    settle()
    let files = fileScrollView()
    let firstPreview = waitForPreview(in: files)
    let headerHeight = PaneTabBar.height + 1  // Include the divider.
    let filesHeader = topPixels(snapshot("files-top"), height: headerHeight)
    if evidence != nil {
        // Replay the superseded measurement once so CI retains the geometry and
        // paint behind the old conjunctive failure as well as the new result.
        firstPreview.drawsFixtureMarker = false
        firstPreview.backgroundColor = FixturePreview.marker
        let originalOffset = files.contentView.bounds.minY
        let frame = firstPreview.convert(firstPreview.bounds, to: nil)
        let sidebar = inspector.convert(inspector.bounds, to: nil)
        scroll(files, to: originalOffset + sidebar.maxY - 45 - (frame.maxY - 0.25 * frame.height))
        let legacy = snapshot("files-legacy-probe")
        let moved = firstPreview.convert(firstPreview.bounds, to: nil).maxY > frame.maxY
        reportPreview(
            "legacy probe moved=\(moved) painted=\(isPreviewVisible(legacy, depth: 45))",
            in: files, image: legacy, at: 45)
        firstPreview.backgroundColor = .clear
        firstPreview.drawsFixtureMarker = true
        scroll(files, to: originalOffset)
        _ = waitForPreview(in: files)
    }
    // Align to measured content. The lazy stack can revise its estimated document height
    // as rows enter the viewport, so a fixed offset need not land on the same content.
    for (index, fraction) in [CGFloat(0.25), 0.5].enumerated() {
        let preview = waitForPreview(in: files)
        let previewTop = preview.convert(preview.bounds, to: nil).maxY
        scrollPreview(fraction: fraction, toDepth: 45, in: files)
        let image = snapshot("files-preview-\(index + 1)")
        reportPreview("preview fraction \(fraction)", in: files, image: image, at: 45)
        precondition(
            topPixels(image, height: headerHeight) == filesHeader,
            "Expanded preview drew above the selector divider at fraction \(fraction)")
        precondition(
            visiblePreview(in: files).map { $0.convert($0.bounds, to: nil).maxY > previewTop } == true,
            "Expected the live preview to move after scrolling to fraction \(fraction)")
        precondition(
            isPreviewVisible(image, depth: 45),
            "Expected preview paint inside the viewport after scrolling to fraction \(fraction)")
        checkHeaderTargets()
    }
    scrollPreview(fraction: 1, toDepth: headerHeight - 8, in: files)
    let treeRows = snapshot("files-tree-rows")
    precondition(
        topPixels(treeRows, height: headerHeight) == filesHeader,
        "File rows drew above the selector divider")
    precondition(
        !isPreviewVisible(treeRows, depth: 45) && hasTreeRowInk(treeRows),
        "Expected tree rows after scrolling past the expanded preview")
    checkHeaderTargets()

    func scrollToEnd(_ view: NSScrollView, expectingPreview: Bool = false) {
        // Lazy rows can change the estimated document height as they are realized.
        let deadline = ProcessInfo.processInfo.systemUptime + 3
        repeat {
            scroll(view, to: view.documentView!.frame.maxY - view.contentView.bounds.height)
            if abs(view.documentVisibleRect.maxY - view.documentView!.bounds.maxY) < 1,
                !expectingPreview || visiblePreview(in: view) != nil
            {
                return
            }
        } while ProcessInfo.processInfo.systemUptime < deadline
        preconditionFailure("Did not reach end of tree with expected preview state")
    }
    scrollToEnd(files)
    precondition(
        topPixels(snapshot("files-bottom"), height: headerHeight) == filesHeader,
        "File rows drew above the selector divider near the bottom")
    checkHeaderTargets()

    state.togglePreview("file-149.swift")
    settle()
    scrollToEnd(files, expectingPreview: true)
    let bottomPreview = snapshot("files-bottom-preview")
    precondition(
        topPixels(bottomPreview, height: headerHeight) == filesHeader && isPreviewVisible(bottomPreview, depth: 45),
        "The final file's preview must scroll below the selector divider")
    checkHeaderTargets()

    state.mode = .changes
    state.toggleFile(state.files[0])
    settle()
    let changes = fileScrollView()
    _ = waitForPreview(in: changes)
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
