#if os(iOS)
import UIKit

/// iOS twin of the Mac sidebar outline: a hierarchical `UICollectionView` fed by a diffable
/// section snapshot, with the Mac's rows, metrics, selection, expansion, context menus, inline
/// rename and keyboard behaviour. The tree, menus and actions come from the same shared model
/// as the Mac (`SidebarTree`, `SidebarMenus`, `perform(_:on:)`); only the drawing is UIKit.
///
/// The Mac sidebar offers no drags (its outline has no pasteboard writer), so neither does this.
@MainActor
class SidebarOutlineViewController: UIViewController {

    let outlineView: SidebarKeyOutlineView

    var projectNodes: [SidebarNode] = []
    private var compact = false
    private var lastRenderState: SidebarRenderState?
    /// What every row drew at the last rebuild, to find the rows the next one changes.
    private var rowSnapshots: [SidebarRowSnapshot] = []
    private var pointerLocationInWindow: CGPoint?

    /// Callback when user clicks a row — maps to SidebarSelection.
    var onSelectionChanged: ((SidebarSelection?) -> Void)?

    /// Callback for showing the command palette for a project+selection context.
    var onShowCommandPalette: ((ProjectState, SidebarSelection?, Bool) -> Void)?

    /// Callback for killing every agent in a workspace: (project, workspaceId).
    var onKillWorkspace: ((ProjectState, String) -> Void)?

    /// Callback for killing all agents in a worktree.
    var onKillWorktreeAgents: ((ProjectState, String) -> Void)?

    /// Callback for renaming a workspace's primary agent: (project, agentId, newName).
    var onRenameAgent: ((ProjectState, String, String) -> Void)?

    /// Callback for deleting a worktree (full cleanup).
    var onDeleteWorktree: ((ProjectState, String, Bool) -> Void)?

    /// Callback for killing all agents in a project.
    var onKillAllProjectAgents: ((ProjectState) -> Void)?

    /// Callback for removing a project from its machine, for every device.
    var onRemoveProject: ((ProjectState) -> Void)?

    /// Callback for hiding a remote project on this device only.
    var onHideProject: ((ProjectState) -> Void)?

    /// Callback for forgetting a machine (its forward closes; nothing on it changes).
    var onRemoveMachine: ((MachineState) -> Void)?

    /// Canonical workspaces per project root. The sidebar renders these and nothing else —
    /// there is no agent list to filter, so a pane cannot leak out as its own row.
    var workspacesByProject: [String: [Workspace]] = [:]

    /// Prevents feedback loops during programmatic selection changes.
    private var suppressSelectionCallback = false

    /// Which rows the user closed. Every rebuild derives the snapshot's expansion from this,
    /// so a refresh never reopens a closed row or closes an open one.
    private let expansionStore: SidebarExpansionStore
    /// Project IDs that changed, old to new (`AppState.projectGroupRenames`): each old
    /// project row's expansion is carried to its new row on the next rebuild (MESH-PROJ.3).
    var projectGroupRenames: [String: String] = [:]

    var dataSource: UICollectionViewDiffableDataSource<Int, String>!
    /// The row behind each item identifier (its `rowKey`) in the current tree.
    var nodesByKey: [String: SidebarNode] = [:]

    /// Inline rename state.
    var editingTextField: SidebarRenameField?
    var editingOriginalName: String?
    var editingWorkspaceId: String?
    /// A rename chosen from a context menu, started once the menu has gone.
    var pendingRenameKey: String?
    /// The latest input that arrived mid-rename, applied when the rename ends.
    var deferredRebuild: (
        projects: [ProjectState], machines: [MachineState], order: [String], filter: SidebarLocationFilter
    )?
    /// While the location filter hides rows, their closed state is kept rather than pruned.
    var isFiltered = false

    init(expansionStore: SidebarExpansionStore) {
        self.expansionStore = expansionStore
        outlineView = SidebarKeyOutlineView(frame: .zero, collectionViewLayout: Self.makeLayout())
        super.init(nibName: nil, bundle: nil)
        configureOutlineView()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported: the sidebar is built in code")
    }

    // MARK: - Lifecycle

    override func loadView() {
        view = outlineView
    }

    /// Uses the same fixed row height as the Mac outline.
    private static func makeLayout() -> UICollectionViewLayout {
        let size = NSCollectionLayoutSize(
            widthDimension: .fractionalWidth(1), heightDimension: .absolute(PurePointTheme.sidebarRowHeight))
        let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [NSCollectionLayoutItem(layoutSize: size)])
        return UICollectionViewCompositionalLayout(section: NSCollectionLayoutSection(group: group))
    }

    private func configureOutlineView() {
        outlineView.backgroundColor = .clear
        outlineView.delegate = self
        outlineView.allowsMultipleSelection = false
        // The outline takes arrow keys itself, as the Mac outline does; the focus system would
        // otherwise move a focus ring instead of the selection.
        outlineView.allowsFocus = false
        outlineView.dragInteractionEnabled = false
        outlineView.alwaysBounceVertical = true
        outlineView.onReturn = { [weak self] in self?.toggleSelectedMachineConnection() ?? false }
        outlineView.onArrowKey = { [weak self] key in self?.handleArrowKey(key) ?? false }
        outlineView.onFirstResponderChanged = { [weak self] in self?.updateEmphasis() }

        let registration = UICollectionView.CellRegistration<SidebarRowCell, String> { [weak self] cell, _, key in
            self?.configure(cell, key: key)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: outlineView) { collectionView, indexPath, key in
            collectionView.dequeueConfiguredReusableCell(using: registration, for: indexPath, item: key)
        }

        // A click below the rows clears the selection, as it does in the Mac outline.
        let backgroundTap = UITapGestureRecognizer(target: self, action: #selector(backgroundTapped(_:)))
        backgroundTap.cancelsTouchesInView = false
        backgroundTap.delegate = self
        outlineView.addGestureRecognizer(backgroundTap)
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(pointerMoved(_:)))
        outlineView.addGestureRecognizer(hover)
    }

    // MARK: - Data Rebuild

    /// Rebuild the node tree: one row per project (by project ID) with its checkouts, then the
    /// Computers section (D-H18). The iPad has no local checkout, so every badge names a
    /// computer (D-H12).
    func rebuildNodes(
        projects: [ProjectState], machines: [MachineState] = [], order: [String] = [],
        filter: SidebarLocationFilter = .all
    ) {
        // Reconfiguring mid-rename would rebuild the row holding the field. The input is kept
        // and applied once the rename ends.
        guard editingTextField == nil else {
            deferredRebuild = (projects, machines, order, filter)
            return
        }
        let now = Date()
        let nextRenderState = SidebarRenderState.make(
            projects: projects, machines: machines, workspacesByProject: workspacesByProject, order: order,
            filter: filter, now: now)
        guard nextRenderState != lastRenderState else { return }
        lastRenderState = nextRenderState
        isFiltered = filter.resolved(machineIds: machines.map(\.machine.id)) != .all

        let nextNodes = SidebarTree.build(
            projects: projects, machines: machines, workspacesByProject: workspacesByProject, order: order,
            filter: filter, now: now)
        // A project whose ID changed (published) keeps its row's expansion.
        expansionStore.carryOver(SidebarTree.projectGroupRowKeys(renamed: projectGroupRenames))
        // Rows the machine-first tree saved closed stay closed under their new keys.
        expansionStore.migrate(SidebarTree.migrationRows(nextNodes))
        let nextSnapshots = SidebarTree.rowSnapshots(nextNodes)
        let change = SidebarTree.change(from: rowSnapshots, to: nextSnapshots)
        rowSnapshots = nextSnapshots
        guard change == .structure else {
            // Same rows in the same places, as on the Mac: keep the nodes `nodesByKey` holds and
            // reconfigure only the rows that changed; the snapshot is not reapplied.
            for (node, next) in zip(projectNodes, nextNodes) { node.adopt(next) }
            if case .rows(let keys) = change { reconfigureVisibleRows(Set(keys)) }
            restoreExpansionState()
            return
        }

        let oldSelectedKey = selectedNode()?.rowKey
        let scrollOffset = outlineView.contentOffset

        projectNodes = nextNodes
        applyTree(animated: false)
        restoreExpansionState()
        reconfigureVisibleRows()

        if let oldSelectedKey {
            selectNode { $0.rowKey == oldSelectedKey }
        }

        outlineView.layoutIfNeeded()
        let maxOffsetY = max(
            -outlineView.adjustedContentInset.top,
            outlineView.contentSize.height - outlineView.bounds.height + outlineView.adjustedContentInset.bottom)
        outlineView.contentOffset = CGPoint(x: scrollOffset.x, y: min(scrollOffset.y, maxOffsetY))
        updateHover()
    }

    /// Feeds the tree to the collection view. Every expandable row the user has not closed is
    /// expanded — including rows inside a closed row, so they come back open with it.
    private func applyTree(animated: Bool) {
        var section = NSDiffableDataSourceSectionSnapshot<String>()
        var nodes: [String: SidebarNode] = [:]
        func append(_ children: [SidebarNode], under parent: String?) {
            // Item identifiers must be unique; a row key repeated in the input is shown once.
            let fresh = children.filter { nodes[$0.rowKey] == nil }
            for node in fresh { nodes[node.rowKey] = node }
            section.append(fresh.map(\.rowKey), to: parent)
            for node in fresh { append(node.children, under: node.rowKey) }
        }
        append(projectNodes, under: nil)
        nodesByKey = nodes

        let closed = expansionStore.closedRowKeys
        section.expand(nodes.values.filter { $0.isExpandable && !closed.contains($0.rowKey) }.map(\.rowKey))
        dataSource.apply(section, to: 0, animatingDifferences: animated)
    }

    /// Drops recorded rows that no longer exist — but only once every row has loaded, since an
    /// empty row before then has simply not answered yet. See `SidebarTree.isSettled(_:)`.
    private func restoreExpansionState() {
        let expansion = SidebarTree.expansion(projectNodes, closedRowKeys: expansionStore.closedRowKeys)
        // A filtered tree is not the whole tree: the hidden rows keep their closed state.
        guard SidebarTree.isSettled(projectNodes), !isFiltered else { return }
        expansionStore.record(expansion.closed)
    }

    /// Reapplies row content to the cells on screen; the rest are configured when they scroll in.
    private func reconfigureVisibleRows(_ keys: Set<String>? = nil) {
        for indexPath in outlineView.indexPathsForVisibleItems {
            guard let key = dataSource.itemIdentifier(for: indexPath), keys?.contains(key) ?? true,
                let cell = outlineView.cellForItem(at: indexPath) as? SidebarRowCell
            else { continue }
            configure(cell, key: key)
        }
    }

    private var section: NSDiffableDataSourceSectionSnapshot<String> {
        dataSource.snapshot(for: 0)
    }

    func node(at indexPath: IndexPath) -> SidebarNode? {
        dataSource.itemIdentifier(for: indexPath).flatMap { nodesByKey[$0] }
    }

    private var selectedIndexPath: IndexPath? {
        outlineView.indexPathsForSelectedItems?.first
    }

    private func selectedNode() -> SidebarNode? {
        selectedIndexPath.flatMap(node(at:))
    }

    // MARK: - Programmatic Selection

    func selectNode(for selection: SidebarSelection?) {
        guard let selection, SidebarTree.targetId(for: selection) != nil else {
            deselectAll()
            return
        }

        selectNode { SidebarTree.matches($0, selection: selection) }
    }

    private func deselectAll() {
        suppressSelectionCallback = true
        for indexPath in outlineView.indexPathsForSelectedItems ?? [] {
            outlineView.deselectItem(at: indexPath, animated: false)
        }
        suppressSelectionCallback = false
    }

    private func selectNode(where matches: (SidebarNode) -> Bool) {
        if let node = selectedNode(), matches(node) {
            return
        }

        // A row inside a closed row has no row of its own yet, so its ancestors are opened
        // first — otherwise selecting a workspace inside a collapsed project would silently
        // find nothing.
        let closedAncestors = SidebarTree.ancestors(where: matches, in: projectNodes)
            .filter { expansionStore.closedRowKeys.contains($0.rowKey) || !section.isExpanded($0.rowKey) }
        for ancestor in closedAncestors {
            setExpanded(ancestor.rowKey, true, animated: false)
        }

        guard let key = section.visibleItems.first(where: { nodesByKey[$0].map(matches) == true }),
            let indexPath = dataSource.indexPath(for: key)
        else { return }
        suppressSelectionCallback = true
        outlineView.selectItem(at: indexPath, animated: false, scrollPosition: [])
        suppressSelectionCallback = false
    }

    /// A user selection (tap or arrow key): what the Mac's `outlineViewSelectionDidChange` does.
    private func userSelected(_ indexPath: IndexPath?) {
        guard !suppressSelectionCallback else { return }
        guard let indexPath, let node = node(at: indexPath) else {
            onSelectionChanged?(nil)
            return
        }
        guard let selection = SidebarTree.selection(for: node) else { return }
        onSelectionChanged?(selection)
    }

    // MARK: - Row Expansion

    /// Opens or closes a row and records it, as the Mac's expand and collapse notifications do.
    /// Opening a row brings back every row under it the user did not close.
    func setExpanded(_ key: String, _ isExpanded: Bool, animated: Bool = true) {
        guard let node = nodesByKey[key], node.isExpandable else { return }
        let wasSelected = selectedIndexPath
        expansionStore.setExpanded(key, isExpanded: isExpanded)

        var section = self.section
        if isExpanded {
            let closed = expansionStore.closedRowKeys
            func reopen(_ children: [SidebarNode]) -> [String] {
                children.filter { $0.isExpandable && !closed.contains($0.rowKey) }
                    .flatMap { [$0.rowKey] + reopen($0.children) }
            }
            section.expand([key] + reopen(node.children))
        } else {
            section.collapse([key])
        }
        dataSource.apply(section, to: 0, animatingDifferences: animated)
        reconfigureVisibleRows([key])
        updateHover()

        // A selected row that closed out of sight is no longer selected, as in the Mac outline.
        if wasSelected != nil, selectedIndexPath == nil {
            userSelected(nil)
        }
    }

    func isExpanded(_ key: String) -> Bool {
        section.isExpanded(key)
    }

    private func showsExpanded(_ key: String) -> Bool {
        nodesByKey[key]?.hasDisclosure == true && section.contains(key) && section.isExpanded(key)
    }

    private func toggleExpansion(_ key: String) {
        setExpanded(key, !showsExpanded(key))
    }

    // MARK: - Keyboard

    /// The visible rows as the key navigation sees them.
    private func navigationRows() -> (keys: [String], rows: [SidebarKeyNavigation.Row]) {
        let section = self.section
        let keys = section.visibleItems
        let index = Dictionary(uniqueKeysWithValues: keys.enumerated().map { ($1, $0) })
        let rows = keys.map { key in
            let node = nodesByKey[key]
            return SidebarKeyNavigation.Row(
                parent: section.parent(of: key).flatMap { index[$0] },
                isExpandable: node?.isExpandable ?? false,
                isExpanded: showsExpanded(key),
                isSelectable: node.map(SidebarTree.isSelectable) ?? false)
        }
        return (keys, rows)
    }

    func handleArrowKey(_ key: SidebarKeyNavigation.Key) -> Bool {
        guard editingTextField == nil else { return false }
        let (keys, rows) = navigationRows()
        let selected = selectedIndexPath.flatMap { dataSource.itemIdentifier(for: $0) }.flatMap { keys.firstIndex(of: $0) }
        switch SidebarKeyNavigation.command(for: key, rows: rows, selected: selected) {
        case .select(let row):
            guard let indexPath = dataSource.indexPath(for: keys[row]) else { return true }
            outlineView.selectItem(at: indexPath, animated: false, scrollPosition: [])
            scrollRowToVisible(indexPath)
            userSelected(indexPath)
        case .expand(let row):
            setExpanded(keys[row], true)
        case .collapse(let row):
            setExpanded(keys[row], false)
        case .none:
            break
        }
        return true
    }

    /// Scrolls just enough to show the row, as `scrollRowToVisible` does.
    private func scrollRowToVisible(_ indexPath: IndexPath) {
        guard let frame = outlineView.layoutAttributesForItem(at: indexPath)?.frame else { return }
        outlineView.scrollRectToVisible(frame, animated: false)
    }

    /// Return on a selected machine row connects or disconnects it.
    func toggleSelectedMachineConnection() -> Bool {
        guard let indexPath = selectedIndexPath, let node = node(at: indexPath),
            case .machine(let machine) = node.kind
        else { return false }
        toggleConnection(of: machine)
        return true
    }

    private func updateEmphasis() {
        let emphasized = outlineView.isFirstResponder
        for case let cell as SidebarRowCell in outlineView.visibleCells {
            cell.isEmphasized = emphasized
        }
    }

    @objc private func backgroundTapped(_ recognizer: UITapGestureRecognizer) {
        outlineView.becomeFirstResponder()
        guard selectedIndexPath != nil else { return }
        deselectAll()
        userSelected(nil)
    }

    @objc private func pointerMoved(_ hover: UIHoverGestureRecognizer) {
        if hover.state == .began || hover.state == .changed {
            pointerLocationInWindow = hover.location(in: outlineView.window)
        } else {
            pointerLocationInWindow = nil
        }
        updateHover()
    }

    private func updateHover() {
        let hovered = pointerLocationInWindow.flatMap { location in
            outlineView.indexPathForItem(at: outlineView.convert(location, from: nil))
        }
        for path in outlineView.indexPathsForVisibleItems {
            (outlineView.cellForItem(at: path) as? SidebarRowCell)?.isHovered = path == hovered
        }
    }

    func setCompact(_ compact: Bool) {
        guard self.compact != compact else { return }
        self.compact = compact
        for path in outlineView.indexPathsForVisibleItems {
            guard let key = dataSource.itemIdentifier(for: path),
                  let cell = outlineView.cellForItem(at: path) as? SidebarRowCell else { continue }
            configure(cell, key: key)
        }
    }

    // MARK: - Cells

    private func configure(_ cell: SidebarRowCell, key: String) {
        guard let node = nodesByKey[key] else { return }
        let section = self.section
        let expanded = showsExpanded(key)
        cell.isEmphasized = outlineView.isFirstResponder

        var machineColor: UIColor?
        var addButton: UIButton?
        var actions: [UIAccessibilityCustomAction] = []
        if node.canAdd {
            let action = UIAction { [weak self] _ in
                guard let self, let node = nodesByKey[key] else { return }
                showCommandPalette(for: node)
            }
            addButton = SidebarRowContent.inlineAddButton(action: action)
        }
        if case .machine(let machine) = node.kind {
            machineColor = machine.state.sidebarStatusColor
            actions = machineAccessibilityActions(machine, key: key)
        }

        cell.onToggleExpansion = { [weak self] in self?.toggleExpansion(key) }
        if node.hasDisclosure {
            actions.append(UIAccessibilityCustomAction(name: expanded ? "Collapse" : "Expand") { [weak self] _ in
                guard let self else { return false }
                toggleExpansion(key)
                return true
            })
        }
        if let addButton {
            actions.append(UIAccessibilityCustomAction(name: "Add") { [weak addButton] _ in
                guard let addButton else { return false }
                addButton.performPrimaryAction()
                return true
            })
        }

        var row = node.presentation(isExpanded: expanded)
        if compact {
            var path = [row.title]
            var ancestor = section.parent(of: key)
            while let parent = ancestor {
                if let item = nodesByKey[parent] {
                    path.insert(item.presentation(isExpanded: true).title, at: 0)
                }
                ancestor = section.parent(of: parent)
            }
            row.includePath(path)
        }
        cell.configure(
            row, key: key, level: section.contains(key) ? section.level(of: key) : 0,
            canDisclose: node.hasDisclosure, expanded: expanded, machineColor: machineColor,
            addButton: addButton, actions: actions, isWorkspace: node.workspaceState != nil, compact: compact)
    }

}

/// Set while a sidebar row is being renamed so terminals don't take first responder
/// away from the field editor when the selection switches content.
enum InlineRenameFocus {
    static var isActive = false
}

// MARK: - UICollectionViewDelegate

extension SidebarOutlineViewController: UICollectionViewDelegate {
    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard let node = node(at: indexPath), SidebarTree.isSelectable(node) else { return false }
        // Clicking the selected row again changes nothing, as in the Mac outline.
        if collectionView.indexPathsForSelectedItems?.contains(indexPath) == true {
            outlineView.becomeFirstResponder()
            return false
        }
        return true
    }

    func collectionView(_ collectionView: UICollectionView, shouldDeselectItemAt indexPath: IndexPath) -> Bool {
        // Single selection: only a new selection or a click below the rows clears a row.
        false
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        if editingTextField == nil {
            outlineView.becomeFirstResponder()
        }
        userSelected(indexPath)
    }

    func collectionView(_ collectionView: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        if let cell = cell as? SidebarRowCell {
            cell.isEmphasized = outlineView.isFirstResponder
            cell.isRowVisible = true
        }
        updateHover()
    }

    func collectionView(_ collectionView: UICollectionView, didEndDisplaying cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        (cell as? SidebarRowCell)?.isRowVisible = false
        (cell as? SidebarRowCell)?.isHovered = false
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        updateHover()
    }
}

// MARK: - Background clicks

extension SidebarOutlineViewController: UIGestureRecognizerDelegate {
    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        outlineView.indexPathForItem(at: gestureRecognizer.location(in: outlineView)) == nil
    }

    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        true
    }
}

#endif
