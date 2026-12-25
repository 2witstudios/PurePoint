import CoreGraphics
import Foundation

/// The view-free half of answering workspace commands: pane geometry, the split guard and
/// the snapshot an agent reads. `WorkspaceRegistry.answer(_:projectId:)` applies commands.
nonisolated enum WorkspaceCommandSupport {
    /// Agents may not split a workspace that already has this many panes.
    static let maxAgentPanes = 3
    /// The narrowest pane an agent split may leave (right split), in points.
    static let minPaneWidth: CGFloat = 480
    /// The shortest pane an agent split may leave (below split), in points.
    static let minPaneHeight: CGFloat = 240

    /// Each pane's region as fractions (0–1) of the workspace, from the split ratios.
    static func frames(of root: PaneSplitNode) -> [Int: CGRect] {
        var frames: [Int: CGRect] = [:]
        func walk(_ node: PaneSplitNode, _ rect: CGRect) {
            switch node {
            case .leaf(let id):
                frames[id] = rect
            case .split(let axis, let ratio, let first, let second):
                let ratio = min(max(ratio, 0), 1)
                switch axis {
                case .vertical:  // left | right
                    let w = rect.width * ratio
                    walk(first, CGRect(x: rect.minX, y: rect.minY, width: w, height: rect.height))
                    walk(second, CGRect(x: rect.minX + w, y: rect.minY, width: rect.width - w, height: rect.height))
                case .horizontal:  // top / bottom
                    let h = rect.height * ratio
                    walk(first, CGRect(x: rect.minX, y: rect.minY, width: rect.width, height: h))
                    walk(second, CGRect(x: rect.minX, y: rect.minY + h, width: rect.width, height: rect.height - h))
                }
            }
        }
        walk(root, CGRect(x: 0, y: 0, width: 1, height: 1))
        return frames
    }

    /// Leaf ids in reading order: top to bottom, then left to right.
    static func readingOrder(of root: PaneSplitNode) -> [Int] {
        let frames = Self.frames(of: root)
        func key(_ value: CGFloat) -> Int { Int((value * 10_000).rounded()) }
        return root.allLeafIds.sorted { a, b in
            let (fa, fb) = (frames[a] ?? .zero, frames[b] ?? .zero)
            if key(fa.minY) != key(fb.minY) { return fa.minY < fb.minY }
            return fa.minX < fb.minX
        }
    }

    /// The answer when the split tree has no room for another pane next to `leafId`.
    static func noRoom(_ leafId: Int) -> String {
        "This workspace has no room for another pane; open a tab in p\(leafId) instead."
    }

    /// Why an agent may not split `leafId` on `side`, or nil when it may. `containerSize` is
    /// the workspace's size in points; unknown (nil) applies only the pane-count rule.
    static func splitRefusal(
        _ workspace: Workspace, leafId: Int, side: PaneSide, containerSize: CGSize?
    ) -> String? {
        if workspace.paneCount >= maxAgentPanes {
            return "This workspace already has \(workspace.paneCount) panes; open a tab in one of them instead."
        }
        if !workspace.root.canSplit(axis: side.axis) { return noRoom(leafId) }
        guard let size = containerSize, size.width > 0, size.height > 0,
            let frame = frames(of: workspace.root)[leafId]
        else { return nil }
        switch side {
        case .right:
            let width = frame.width * size.width / 2
            if width < minPaneWidth {
                return "Splitting p\(leafId) would leave panes \(Int(width))pt wide, under the "
                    + "\(Int(minPaneWidth))pt minimum; open a tab in p\(leafId) instead."
            }
        case .below:
            let height = frame.height * size.height / 2
            if height < minPaneHeight {
                return "Splitting p\(leafId) would leave panes \(Int(height))pt tall, under the "
                    + "\(Int(minPaneHeight))pt minimum; open a tab in p\(leafId) instead."
            }
        }
        return nil
    }

    /// The workspace as an agent reads it. `agentName` resolves an agent id to its name.
    static func snapshot(
        _ workspace: Workspace, name: String, onScreen: Bool, personIn: String?,
        agentName: (String) -> String?
    ) -> WorkspaceLayoutSnapshot {
        let frames = Self.frames(of: workspace.root)
        let panes = readingOrder(of: workspace.root).compactMap { leafId -> PaneSnapshot? in
            guard let pane = workspace.panes[leafId] else { return nil }
            let frame = frames[leafId] ?? .zero
            return PaneSnapshot(
                id: leafId, x: Double(frame.minX), y: Double(frame.minY),
                width: Double(frame.width), height: Double(frame.height),
                focused: leafId == workspace.focusedLeafId,
                tabs: pane.tabs.map { tab($0, shown: $0.id == pane.activeTabId, agentName: agentName) })
        }
        return WorkspaceLayoutSnapshot(
            id: workspace.id, name: name, onScreen: onScreen, personIn: personIn, panes: panes)
    }

    static func tab(_ surface: Surface, shown: Bool, agentName: (String) -> String?) -> TabSnapshot {
        var tab = TabSnapshot(
            id: surface.id, shown: shown, content: .empty, title: "Empty",
            openedBy: surface.openedBy, openedAtMs: surface.openedAtMs)
        switch surface.content {
        case .empty:
            break
        case .agent(let agentId):
            tab.content = .agent
            tab.agentId = agentId
            tab.title = agentName(agentId) ?? agentId
        case .file(let path):
            tab.content = .file
            tab.path = path
            tab.title = path.map { ($0 as NSString).lastPathComponent } ?? "Files"
        case .browser(_, let url):
            tab.content = .page
            tab.url = url
            tab.title = url ?? "Page"
        case .simulator(let simId, let name):
            tab.content = .simulator
            tab.simId = simId
            tab.title = name ?? "Simulator"
        }
        return tab
    }

    /// "1 tab", "2 tabs".
    static func tabs(_ count: Int) -> String { count == 1 ? "1 tab" : "\(count) tabs" }
}
