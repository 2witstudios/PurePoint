#if os(macOS)
import AppKit

// Dragging a project row reorders whole projects, by project ID, among the projects. The
// order is this client's (D-H18); checkouts inside a project are ordered, not dragged.

@MainActor
extension SidebarOutlineViewController {
    static let projectDragType = NSPasteboard.PasteboardType("com.purepoint.sidebar-project")

    func registerProjectDrag() {
        outlineView.registerForDraggedTypes([Self.projectDragType])
        outlineView.setDraggingSourceOperationMask(.move, forLocal: true)
    }

    func outlineView(_ outlineView: NSOutlineView, pasteboardWriterForItem item: Any) -> NSPasteboardWriting? {
        guard let node = item as? SidebarNode, case .projectGroup(let group) = node.kind,
            // Reordered once a daemon confirms one of its checkouts (PERF-LAUNCH-1).
            !group.checkouts.allSatisfy(\.project.isProvisional)
        else { return nil }
        let pasteboardItem = NSPasteboardItem()
        pasteboardItem.setString(group.id, forType: Self.projectDragType)
        return pasteboardItem
    }

    func outlineView(
        _ outlineView: NSOutlineView, validateDrop info: NSDraggingInfo, proposedItem item: Any?,
        proposedChildIndex index: Int
    ) -> NSDragOperation {
        guard let groupId = info.draggingPasteboard.string(forType: Self.projectDragType) else { return [] }
        var parent = item as? SidebarNode
        var childIndex = index
        // Hovering on or inside a project means "before that project".
        while let node = parent {
            if case .projectGroup = node.kind {
                childIndex = outlineView.childIndex(forItem: node)
                parent = nil
                outlineView.setDropItem(nil, dropChildIndex: childIndex)
                break
            }
            parent = outlineView.parent(forItem: node) as? SidebarNode
            if parent == nil { return [] }
        }
        guard childIndex != NSOutlineViewDropOnItemIndex,
            SidebarTree.projectDrop(groupId: groupId, parent: parent, childIndex: childIndex, roots: projectNodes)
                != nil
        else { return [] }
        return .move
    }

    func outlineView(
        _ outlineView: NSOutlineView, acceptDrop info: NSDraggingInfo, item: Any?, childIndex index: Int
    ) -> Bool {
        guard let groupId = info.draggingPasteboard.string(forType: Self.projectDragType),
            let drop = SidebarTree.projectDrop(
                groupId: groupId, parent: item as? SidebarNode, childIndex: index, roots: projectNodes),
            let appState = allProjects.lazy.compactMap(\.appState).first
        else { return false }
        appState.moveProjectGroup(drop.groupId, before: drop.before)
        return true
    }
}
#endif
