#if os(macOS)
import AppKit

/// NSViewController hosting an NSOutlineView for compact sidebar rows.
/// Combines data source, delegate, and cell factories.
@MainActor
class SidebarOutlineViewController: NSViewController, NSOutlineViewDataSource, NSOutlineViewDelegate {

    let scrollView = NSScrollView()
    let outlineView = SidebarKeyOutlineView()

    var projectNodes: [SidebarNode] = []
    private var compact = false
    private var lastRenderState: SidebarRenderState?
    /// What every row drew at the last rebuild, to find the rows the next one changes.
    private var rowSnapshots: [SidebarRowSnapshot] = []

    /// Callback when user clicks a row — maps to SidebarSelection.
    var onSelectionChanged: ((SidebarSelection?) -> Void)?

    /// The root whose files a workspace's sidebar shows, for `nav.files.content`.
    var filesRoot: ((String) -> String?)?
    /// Callback when the pointer has rested on a workspace row: its agents' ids, to create
    /// and attach their terminals off screen before the click.
    var onPrewarmAgents: (([String]) -> Void)?
    private var hoverPrewarm = SidebarHoverPrewarm()

    /// Callback for showing the command palette for a project+selection context.
    var onShowMachinePalette: ((MachineState?) -> Void)?
    var onShowCommandPalette: ((ProjectState, SidebarSelection?, Bool) -> Void)?

    /// The mesh a machine row's menu acts on, and whether a change to it is on its way.
    var meshRoster: (() -> MeshRoster)?
    var isChangingMesh: (() -> Bool)?
    /// Callbacks for Rename… and Remove from mesh… on a machine row, by member ID.
    var onRenameMachine: ((String) -> Void)?
    var onRemoveMachine: ((String) -> Void)?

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

    /// Canonical workspaces per project root. The sidebar renders these and nothing else —
    /// there is no agent list to filter, so a pane cannot leak out as its own row.
    var workspacesByProject: [String: [Workspace]] = [:]

    /// Prevents feedback loops during programmatic selection changes.
    private var suppressSelectionCallback = false

    /// Whether every computer has answered its inventory. Until one has, its rows are missing
    /// from the tree, so their closed state is kept rather than pruned.
    private var machinesSettled = true

    /// Which rows the user closed. AppKit forgets expansion whenever it reloads, and a rebuild
    /// that adds, removes or moves rows reloads, so the answer is kept here and replayed.
    private let expansionStore: SidebarExpansionStore
    /// Project IDs that changed, old to new (`AppState.projectGroupRenames`): each old
    /// project row's expansion is carried to its new row on the next rebuild (MESH-PROJ.3).
    var projectGroupRenames: [String: String] = [:]

    /// Set while the recorded state is replayed, so the notifications a real expand or
    /// collapse posts are not taken for the user's.
    private var isRestoringExpansion = false

    /// Inline rename state.
    private var editingTextField: NSTextField?
    private var isStartingRename = false
    private var editingOriginalName: String?
    private var editingWorkspaceId: String?
    /// The rebuild an inline rename held back, run once the rename ends: an agent's automatic
    /// name can arrive while its row is being edited.
    private var deferredRebuild: (() -> Void)?

    init(expansionStore: SidebarExpansionStore) {
        self.expansionStore = expansionStore
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported: the sidebar is built in code")
    }

    // MARK: - Lifecycle

    override func loadView() {
        view = NSView()
    }

    override func viewDidLoad() {
        super.viewDidLoad()

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("main"))
        column.title = ""
        column.minWidth = 0
        column.resizingMask = .autoresizingMask
        outlineView.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        outlineView.addTableColumn(column)
        outlineView.outlineTableColumn = column
        outlineView.headerView = nil
        outlineView.dataSource = self
        outlineView.delegate = self
        outlineView.rowSizeStyle = .custom
        outlineView.style = .sourceList
        outlineView.selectionHighlightStyle = .none
        outlineView.indentationPerLevel = SidebarRowLayout.indent
        outlineView.intercellSpacing = .zero
        outlineView.onPointerOrViewportChange = { [weak self] in self?.updateVisibleRowAppearance() }
        scrollView.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(
            self, selector: #selector(updateVisibleRowAppearance), name: NSView.boundsDidChangeNotification,
            object: scrollView.contentView)
        outlineView.backgroundColor = .clear

        let contextMenu = NSMenu()
        contextMenu.delegate = self
        // The entries say what is enabled; AppKit would enable every item this controller answers.
        contextMenu.autoenablesItems = false
        outlineView.menu = contextMenu
        registerProjectDrag()

        scrollView.documentView = outlineView
        scrollView.hasVerticalScroller = true
        scrollView.drawsBackground = false
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scrollView)

        NSLayoutConstraint.activate([
            scrollView.topAnchor.constraint(equalTo: view.topAnchor),
            scrollView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scrollView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
    }

    // MARK: - Data Rebuild

    /// Rebuild the node tree: under a Machines heading each computer with its Home sessions, then
    /// under a Projects heading one row per project (by project ID) with its checkouts (D-H18,
    /// MESH-ONE). The rail passes `showsHeadings: false`.
    func rebuildNodes(
        projects: [ProjectState], machines: [MachineState] = [], localName: String? = nil, localHome: ProjectState? = nil,
        order: [String] = [], localHealth: CheckoutLocation.Health = .online,
        showsHeadings: Bool = false
    ) {
        // Reloading mid-rename discards the cell holding the field editor, leaving it dead.
        // The input is kept and applied once the rename ends.
        guard editingTextField == nil else {
            deferredRebuild = { [weak self] in
                self?.rebuildNodes(
                    projects: projects, machines: machines, localName: localName, localHome: localHome,
                    order: order, localHealth: localHealth, showsHeadings: showsHeadings)
            }
            return
        }
        deferredRebuild = nil
        let now = Date()
        let nextRenderState = SidebarRenderState.make(
            projects: projects, machines: machines, workspacesByProject: workspacesByProject,
            localName: localName, localHome: localHome, order: order, localHealth: localHealth,
            showsHeadings: showsHeadings, now: now)
        guard nextRenderState != lastRenderState else { return }
        lastRenderState = nextRenderState
        machinesSettled = machines.allSatisfy(\.reportsCompleteProjects)

        let nextNodes = SidebarTree.build(
            projects: projects, machines: machines, workspacesByProject: workspacesByProject, localName: localName,
            localHome: localHome, order: order, localHealth: localHealth, showsHeadings: showsHeadings,
            now: now)
        // A project whose ID changed (published) keeps its row's expansion.
        expansionStore.carryOver(SidebarTree.projectGroupRowKeys(renamed: projectGroupRenames))
        // Rows the machine-first tree saved closed stay closed under their new keys.
        expansionStore.migrate(SidebarTree.migrationRows(nextNodes))
        let nextSnapshots = SidebarTree.rowSnapshots(nextNodes)
        let change = SidebarTree.change(from: rowSnapshots, to: nextSnapshots)
        rowSnapshots = nextSnapshots
        guard change == .structure else {
            // Same rows in the same places: keep the nodes the outline knows (and with them
            // expansion, selection, hover and scroll) and redraw only the rows that changed.
            for (node, next) in zip(projectNodes, nextNodes) { node.adopt(next) }
            if case .rows(let keys) = change { redrawRows(Set(keys)) }
            recordClosedRows(SidebarTree.expansion(projectNodes, closedRowKeys: expansionStore.closedRowKeys).closed)
            return
        }

        let oldSelectedKey = selectedNode()?.rowKey
        let scrollOrigin = scrollView.contentView.bounds.origin

        projectNodes = nextNodes
        // Reloading drops every expansion AppKit knows about, and it may announce that as it
        // does. Neither that nor the replay below is the user opening or closing a row.
        isRestoringExpansion = true
        AppPerf.measureEvent(.sidebarReload) {
            outlineView.reloadData()
            restoreExpansionState()
        }
        isRestoringExpansion = false
        AppPerf.updateLoad(PerfLoad.sidebar(projects: projects, machines: machines, rows: outlineView.numberOfRows))
        if !projects.isEmpty || machines.contains(where: { !$0.projects.isEmpty }) {
            AppPerf.reachLaunchMilestoneAfterCommit(.launchSidebar)
        }

        if let oldSelectedKey {
            selectNode { $0.rowKey == oldSelectedKey }
        }

        scrollView.contentView.scroll(to: scrollOrigin)
        scrollView.reflectScrolledClipView(scrollView.contentView)
        updateVisibleRowAppearance()
    }

    /// Reconfigures the cells on hand for these rows in place. Rows without a cell — off
    /// screen or inside a closed row — are configured from their node when they appear.
    private func redrawRows(_ keys: Set<String>) {
        outlineView.enumerateAvailableRowViews { _, row in
            guard let node = outlineView.item(atRow: row) as? SidebarNode, keys.contains(node.rowKey),
                let cell = outlineView.view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarMacCell
            else { return }
            configure(cell, node: node, animateDisclosure: false)
        }
        updateVisibleRowAppearance()
    }

    /// Close the rows the user closed and leave the rest open. `reloadData()` above leaves
    /// every row collapsed, so the recorded rows stay collapsed and everything else is
    /// expanded.
    private func restoreExpansionState() {
        recordClosedRows(applyExpansionState(projectNodes, parentOpen: true))
    }

    /// Records the closed rows still in the tree as the whole closed set.
    private func recordClosedRows(_ liveClosed: Set<String>) {
        // Rows that no longer exist are dropped here, so a removed row cannot resurrect
        // itself when it comes back. Until the tree is settled, though, a row with nothing
        // under it has simply not loaded yet, and recording that as the whole tree would
        // erase the saved state of rows that have not arrived — a project's worktrees load
        // after its row, a machine's projects after its inventory answers.
        guard isTreeSettled, machinesSettled else { return }
        expansionStore.record(liveClosed)
    }

    /// Whether every row in the tree holds all the rows it will ever hold.
    /// See `SidebarTree.isSettled(_:)`.
    private var isTreeSettled: Bool { SidebarTree.isSettled(projectNodes) }

    /// Expands the rows that are not recorded closed and reports the ones in the tree that
    /// are, parents before children.
    private func applyExpansionState(_ nodes: [SidebarNode], parentOpen: Bool) -> Set<String> {
        let expansion = SidebarTree.expansion(
            nodes, closedRowKeys: expansionStore.closedRowKeys, parentOpen: parentOpen)
        for node in expansion.open {
            outlineView.expandItem(node)
        }
        return expansion.closed
    }

    private func selectedNode() -> SidebarNode? {
        let row = outlineView.selectedRow
        guard row >= 0 else { return nil }
        return outlineView.item(atRow: row) as? SidebarNode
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
        outlineView.deselectAll(nil)
        suppressSelectionCallback = false
    }

    private func selectNode(where matches: (SidebarNode) -> Bool) {
        if let node = selectedNode(), matches(node) {
            return
        }

        // A row inside a closed row has no row of its own yet, so its ancestors are opened
        // first — otherwise selecting a workspace inside a collapsed project would silently
        // find nothing.
        for ancestor in ancestors(where: matches) {
            outlineView.expandItem(ancestor)
        }

        for row in 0..<outlineView.numberOfRows {
            if let node = outlineView.item(atRow: row) as? SidebarNode, matches(node) {
                suppressSelectionCallback = true
                outlineView.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
                suppressSelectionCallback = false
                return
            }
        }
    }

    /// The rows above a matching row, outermost first. Empty when the row is at the top level
    /// or is not in the tree.
    private func ancestors(where matches: (SidebarNode) -> Bool) -> [SidebarNode] {
        SidebarTree.ancestors(where: matches, in: projectNodes)
    }

    // MARK: - Row Expansion

    func outlineViewItemDidExpand(_ notification: Notification) {
        guard let node = notification.userInfo?["NSObject"] as? SidebarNode else { return }
        if !isRestoringExpansion { openRows(under: node) }
        refreshDisclosure(of: node)
    }

    func outlineViewItemDidCollapse(_ notification: Notification) {
        guard let node = notification.userInfo?["NSObject"] as? SidebarNode else { return }
        refreshDisclosure(of: node)
    }

    private func refreshDisclosure(of node: SidebarNode) {
        let row = outlineView.row(forItem: node)
        guard row >= 0, let cell = outlineView.view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarMacCell else {
            return
        }
        configure(cell, node: node, animateDisclosure: !isRestoringExpansion)
        updateVisibleRowAppearance()
    }

    func outlineViewItemWillCollapse(_ notification: Notification) {
        // The whole tree is reloaded on every rebuild, and AppKit drops every expansion
        // with it; that is not the user closing anything.
        guard !isRestoringExpansion,
            let node = notification.userInfo?["NSObject"] as? SidebarNode
        else { return }

        // Closing a row also announces every open row inside it, because those rows lose
        // their place on screen. They were not closed: recording them would leave them
        // closed when the parent is opened again.
        guard !isInsideClosedRow(node) else { return }
        expansionStore.setExpanded(node.rowKey, isExpanded: false)
    }

    /// Whether some row above this one is already closed.
    ///
    /// AppKit announces a row's open descendants *after* it has collapsed the row itself, so
    /// an ancestor that already reads collapsed means this announcement is part of that
    /// cascade rather than the user's own. (The row being closed still reads expanded in its
    /// own notification, which is why only the ancestors are inspected.)
    private func isInsideClosedRow(_ node: SidebarNode) -> Bool {
        // Identity, not id: the notification carries the very node instance the outline view
        // holds, and two rows can share an id.
        ancestors { $0 === node }.contains { !outlineView.isItemExpanded($0) }
    }

    /// Opens a row the user just opened and the rows under it with it. AppKit expands only
    /// the row itself, so without this every row beneath a reopened row would come back
    /// closed until it is opened again.
    private func openRows(under parent: SidebarNode) {
        expansionStore.setExpanded(parent.rowKey, isExpanded: true)
        for child in parent.children where child.isExpandable {
            guard !expansionStore.closedRowKeys.contains(child.rowKey) else { continue }
            outlineView.expandItem(child)
        }
    }

    // MARK: - NSOutlineViewDataSource

    func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        if item == nil { return projectNodes.count }
        if let node = item as? SidebarNode { return node.children.count }
        return 0
    }

    func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        if item == nil { return projectNodes[index] }
        if let node = item as? SidebarNode { return node.children[index] }
        fatalError("Unexpected item type")
    }

    func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
        guard let node = item as? SidebarNode else { return false }
        // Keep AppKit's expansion state for empty containers so a recorded closure
        // still applies when their first child arrives. The custom slot hides the chevron.
        return node.isExpandable
    }

    func outlineView(_ outlineView: NSOutlineView, shouldSelectItem item: Any) -> Bool {
        guard let node = item as? SidebarNode else { return false }
        return SidebarTree.isSelectable(node)
    }

    // MARK: - NSOutlineViewDelegate

    func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
        guard let node = item as? SidebarNode else { return nil }
        let cell = SidebarMacCell()
        configure(cell, node: node, animateDisclosure: false)
        return cell
    }

    func outlineView(_ outlineView: NSOutlineView, rowViewForItem item: Any) -> NSTableRowView? {
        SidebarMacRowView()
    }

    func outlineView(_ outlineView: NSOutlineView, didAdd rowView: NSTableRowView, forRow row: Int) {
        updateVisibleRowAppearance()
    }

    func outlineView(_ outlineView: NSOutlineView, didRemove rowView: NSTableRowView, forRow row: Int) {
        (rowView as? SidebarMacRowView)?.cell?.setVisible(false, hovered: false)
    }

    @objc private func updateVisibleRowAppearance() {
        let hoveredRow = outlineView.hoveredRow
        updateHoverPrewarm(hoveredRow: hoveredRow)
        let visibleRect = outlineView.visibleRect
        outlineView.enumerateAvailableRowViews { view, row in
            guard let view = view as? SidebarMacRowView, row >= 0, row < self.outlineView.numberOfRows else { return }
            let visible = self.outlineView.rect(ofRow: row).intersects(visibleRect)
            let isSection = (self.outlineView.item(atRow: row) as? SidebarNode)?.isSection == true
            view.isHovered = visible && row == hoveredRow && !isSection
            view.cell?.isRowSelected = view.isSelected
            view.cell?.setVisible(visible, hovered: view.isHovered)
        }
    }

    /// Starts the prewarm timer when the pointer comes to rest on a workspace row, and drops
    /// it when the pointer leaves the row first (PERF-NAV-2).
    private func updateHoverPrewarm(hoveredRow: Int) {
        let node = hoveredRow >= 0 ? outlineView.item(atRow: hoveredRow) as? SidebarNode : nil
        var key: String?
        if let node, case .workspace(let workspace) = node.kind, !workspace.agentIds.isEmpty {
            key = node.rowKey
        }
        guard let rest = hoverPrewarm.hover(key), let key else { return }
        Task { [weak self] in
            try? await Task.sleep(for: SidebarHoverPrewarm.delay)
            guard let self, hoverPrewarm.fire(rest) else { return }
            let row = outlineView.hoveredRow
            guard row >= 0, let node = outlineView.item(atRow: row) as? SidebarNode, node.rowKey == key,
                case .workspace(let workspace) = node.kind
            else { return }
            onPrewarmAgents?(workspace.agentIds)
        }
    }

    func outlineView(_ outlineView: NSOutlineView, heightOfRowByItem item: Any) -> CGFloat {
        PurePointTheme.sidebarRowHeight
    }

    func outlineViewSelectionDidChange(_ notification: Notification) {
        guard !suppressSelectionCallback else { return }

        let row = outlineView.selectedRow
        guard row >= 0, let node = outlineView.item(atRow: row) as? SidebarNode else {
            onSelectionChanged?(nil)
            return
        }

        guard let selection = SidebarTree.selection(for: node) else { return }
        beginNavigationIntervals(to: node)
        onSelectionChanged?(selection)
    }

    /// A click on a workspace starts `nav.switch`, ended when its focused terminal becomes first
    /// responder, `nav.chat.content`, ended when a focused chat draws its transcript, and
    /// `nav.files.content`, ended when a new root's files first load. Any click
    /// ends the launch: time to a launch milestone after it measures the user, not the launch.
    private func beginNavigationIntervals(to node: SidebarNode) {
        AppPerf.abandonLaunchMilestones([.launchSidebar, .launchFirstTerminal])
        guard case .workspace(let workspace) = node.kind else { return }
        if let agentId = workspace.focusedAgentId {
            AppPerf.beginPending(.navSwitch, key: agentId)
            AppPerf.beginPending(.navTerminalContent, key: agentId)
            AppPerf.beginPending(.navChatContent, key: agentId)
        }
        if let root = filesRoot?(workspace.id) {
            AppPerf.beginPending(.navFilesContent, key: root)
        }
    }

    func setCompact(_ compact: Bool) {
        guard self.compact != compact else { return }
        self.compact = compact
        outlineView.indentationPerLevel = compact ? 7 : SidebarRowLayout.indent
        let rows = outlineView.rows(in: outlineView.visibleRect)
        guard rows.location != NSNotFound else { return }
        for row in rows.location..<NSMaxRange(rows) {
            guard let cell = outlineView.view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarMacCell,
                  let node = outlineView.item(atRow: row) as? SidebarNode,
                  !(editingTextField?.isDescendant(of: cell) ?? false) else { continue }
            configure(cell, node: node, animateDisclosure: false)
        }
    }

    // MARK: - Cells

    private func configure(_ cell: SidebarMacCell, node: SidebarNode, animateDisclosure: Bool) {
        let expanded = node.hasDisclosure && outlineView.isItemExpanded(node)
        cell.onToggle = { [weak self, weak node] in
            guard let self, let node else { return }
            if outlineView.isItemExpanded(node) {
                outlineView.collapseItem(node)
            } else {
                outlineView.expandItem(node)
            }
        }

        cell.onAdd = nil
        if node.canAdd {
            cell.onAdd = { [weak self, weak node] in
                guard let node else { return }
                self?.showCommandPalette(for: node)
            }
        }
        var row = node.presentation(isExpanded: expanded)
        if compact {
            var path = [row.title]
            var ancestor = outlineView.parent(forItem: node) as? SidebarNode
            while let item = ancestor {
                path.insert(item.presentation(isExpanded: true).title, at: 0)
                ancestor = outlineView.parent(forItem: item) as? SidebarNode
            }
            row.includePath(path)
        }
        // UI tests (the perf suite) find a row by its stable key.
        cell.setAccessibilityIdentifier("sidebar-row:" + node.rowKey)
        cell.configure(
            row, canDisclose: node.hasDisclosure, expanded: expanded,
            animateDisclosure: animateDisclosure, isWorkspace: node.workspaceState != nil, compact: compact,
            showGuide: compact && outlineView.parent(forItem: node) != nil)
    }

    /// Fills a menu from the shared entries; choosing an item performs its action on `node`.
    private func addItems(_ entries: [SidebarMenuEntry], for node: SidebarNode, to menu: NSMenu) {
        for entry in entries {
            switch entry {
            case .separator:
                menu.addItem(.separator())
            case .action(let title, let action, let isEnabled, let help):
                let item = NSMenuItem(title: title, action: #selector(menuItemChosen(_:)), keyEquivalent: "")
                item.target = self
                item.representedObject = SidebarMenuItemContext(action: action, node: node)
                item.isEnabled = isEnabled
                item.toolTip = help
                menu.addItem(item)
            }
        }
    }

    @objc private func menuItemChosen(_ sender: NSMenuItem) {
        guard let ctx = sender.representedObject as? SidebarMenuItemContext else { return }
        perform(ctx.action, on: ctx.node)
    }

    // MARK: - Inline Rename State

    private func cleanupEditingState() {
        InlineRenameFocus.isActive = false
        editingTextField = nil
        editingOriginalName = nil
        editingWorkspaceId = nil
        // Next turn: this one is still taking the field editor down, and a rebuild may reload.
        DispatchQueue.main.async { [weak self] in self?.deferredRebuild?() }
    }
}

// MARK: - Context Menu

extension SidebarOutlineViewController: NSMenuDelegate {
    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()

        // A menu opened from the keyboard (or VoiceOver) has no clicked row: use the selection.
        let clickedRow = outlineView.clickedRow >= 0 ? outlineView.clickedRow : outlineView.selectedRow
        guard clickedRow >= 0, let node = outlineView.item(atRow: clickedRow) as? SidebarNode else { return }
        let entries = SidebarMenus.contextMenu(
            for: node, roster: meshRoster?() ?? .none, meshBusy: isChangingMesh?() ?? false)
        addItems(entries, for: node, to: menu)
    }

    static let workspaceNameLabelId = NSUserInterfaceItemIdentifier("workspaceNameLabel")

    /// Turns a workspace row's name into an inline rename field.
    func beginRename(_ node: SidebarNode) {
        // Renaming renames the agent through the daemon, which has not confirmed it yet.
        guard case .workspace(let workspace) = node.kind, node.owner?.isProvisional != true else { return }
        let clickedRow = outlineView.row(forItem: node)
        guard clickedRow >= 0,
            let cellView = outlineView.view(atColumn: 0, row: clickedRow, makeIfNecessary: false),
            let textField = findNameTextField(in: cellView)
        else { return }

        InlineRenameFocus.isActive = true
        editingWorkspaceId = workspace.id
        editingOriginalName = textField.stringValue
        editingTextField = textField

        textField.isEditable = true
        textField.isSelectable = true
        textField.isBezeled = false
        textField.usesSingleLineMode = true
        textField.focusRingType = .none
        textField.delegate = self

        // Defer so the context menu's focus-restoration teardown completes first.
        DispatchQueue.main.async { [weak self] in
            self?.beginFieldEditing(textField, retriesLeft: 2)
        }
    }

    /// Make the field first responder and confirm a field editor is actually attached;
    /// if something stole focus in the meantime, try again on the next tick.
    private func beginFieldEditing(_ textField: NSTextField, retriesLeft: Int) {
        guard editingTextField === textField, let window = view.window else { return }
        // becomeFirstResponder attaches the field editor and selects all text. Don't follow it
        // with selectText(nil): on a field already editing, that ends editing first, and
        // controlTextDidEndEditing would then leave the field non-editable (dead input).
        isStartingRename = true
        window.makeFirstResponder(textField)
        isStartingRename = false
        if textField.currentEditor() == nil, retriesLeft > 0 {
            DispatchQueue.main.async { [weak self] in
                self?.beginFieldEditing(textField, retriesLeft: retriesLeft - 1)
            }
        }
    }

    /// Find the name label text field in a cell view (the non-dot, non-icon label).
    private func findNameTextField(in cellView: NSView) -> NSTextField? {
        for subview in cellView.subviews {
            if let stack = subview as? NSStackView {
                for arranged in stack.arrangedSubviews {
                    if let tf = arranged as? NSTextField, tf.identifier == Self.workspaceNameLabelId {
                        return tf
                    }
                }
            }
        }
        return nil
    }

    // MARK: - Confirmation Dialog

    func showConfirmation(_ confirmation: SidebarConfirmation, action: @escaping () -> Void) {
        let alert = NSAlert()
        alert.messageText = confirmation.title
        alert.informativeText = confirmation.message
        alert.alertStyle = confirmation.cancels ? .warning : .informational
        alert.addButton(withTitle: confirmation.confirmTitle)
        if confirmation.cancels { alert.addButton(withTitle: "Cancel") }

        if let window = view.window {
            alert.beginSheetModal(for: window) { response in
                if response == .alertFirstButtonReturn {
                    action()
                }
            }
        } else {
            let response = alert.runModal()
            if response == .alertFirstButtonReturn {
                action()
            }
        }
    }
}

// MARK: - Inline Rename (NSTextFieldDelegate)

extension SidebarOutlineViewController: NSTextFieldDelegate {
    func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        if commandSelector == #selector(NSResponder.cancelOperation(_:)) {
            if let tf = editingTextField, let original = editingOriginalName {
                tf.stringValue = original
                tf.isEditable = false
                tf.isSelectable = false
            }
            cleanupEditingState()
            view.window?.makeFirstResponder(outlineView)
            return true
        }
        return false
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard !isStartingRename else { return }
        guard let tf = editingTextField, let workspaceId = editingWorkspaceId else { return }
        let newName = tf.stringValue.trimmingCharacters(in: .whitespaces)

        tf.isEditable = false
        tf.isSelectable = false

        // Renaming a workspace renames the agent it is named after.
        if !newName.isEmpty, newName != editingOriginalName,
            let agentId = findWorkspace(id: workspaceId)?.primaryAgentId,
            let project = findProject(forWorkspaceId: workspaceId), !project.isProvisional
        {
            onRenameAgent?(project, agentId, newName)
        } else if let original = editingOriginalName {
            tf.stringValue = original
        }

        cleanupEditingState()
    }
}

/// Set while a sidebar row is being renamed so terminals don't take first responder
/// away from the field editor when the selection switches content.
enum InlineRenameFocus {
    static var isActive = false
}

// MARK: - SidebarMenuItemContext

/// What a menu item acts on, carried as its represented object.
private class SidebarMenuItemContext: NSObject {
    let action: SidebarMenuAction
    let node: SidebarNode
    init(action: SidebarMenuAction, node: SidebarNode) {
        self.action = action
        self.node = node
    }
}

/// The sidebar outline.
final class SidebarKeyOutlineView: NSOutlineView {
    /// Full reloads so far. A refresh that only changes row content must not add one
    /// (PERF-NAV-5); tests assert on it.
    private(set) var fullReloadCount = 0

    override func reloadData() {
        fullReloadCount += 1
        super.reloadData()
    }

    /// Called once this view has joined a window, so a focus request made before that can land.
    var onWindowAttached: ((NSOutlineView) -> Void)?

    var onPointerOrViewportChange: (() -> Void)?
    private var tracking: NSTrackingArea?

    override func frameOfOutlineCell(atRow row: Int) -> NSRect { .zero }

    override func frameOfCell(atColumn column: Int, row: Int) -> NSRect {
        var frame = rect(ofRow: row)
        let leading = SidebarRowLayout.inset + CGFloat(max(0, level(forRow: row))) * SidebarRowLayout.indent
        frame.origin.x += leading
        frame.size.width = max(0, frame.width - leading - SidebarRowLayout.inset - 6)
        return frame
    }

    var hoveredRow: Int {
        guard let window, window.isKeyWindow else { return -1 }
        let point = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        return visibleRect.contains(point) ? row(at: point) : -1
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(
            rect: .zero, options: [.inVisibleRect, .activeInKeyWindow, .mouseEnteredAndExited, .mouseMoved],
            owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
        onPointerOrViewportChange?()
    }

    override func mouseEntered(with event: NSEvent) { onPointerOrViewportChange?() }
    override func mouseMoved(with event: NSEvent) { onPointerOrViewportChange?() }
    override func mouseExited(with event: NSEvent) { onPointerOrViewportChange?() }

    override func keyDown(with event: NSEvent) {
        // Keep native parent/child navigation while the custom slot owns disclosure.
        if (event.keyCode == 123 || event.keyCode == 124),
            event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty,
            selectedRow >= 0, let node = item(atRow: selectedRow) as? SidebarNode {
            if event.keyCode == 123, isItemExpanded(node) {
                collapseItem(node)
                return
            }
            if event.keyCode == 124, node.hasDisclosure, !isItemExpanded(node) {
                expandItem(node)
                return
            }
        }
        super.keyDown(with: event)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        let center = NotificationCenter.default
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            center.removeObserver(self, name: name, object: nil)
            if let window {
                center.addObserver(self, selector: #selector(windowKeyStatusChanged), name: name, object: window)
            }
        }
        onPointerOrViewportChange?()
        if window != nil { onWindowAttached?(self) }
    }

    @objc private func windowKeyStatusChanged() { onPointerOrViewportChange?() }
}

extension PerfLoad {
    /// The load the sidebar shows: every project, local and on machines, and its agents.
    @MainActor
    static func sidebar(projects: [ProjectState], machines: [MachineState], rows: Int) -> PerfLoad {
        let all = projects + machines.flatMap(\.projects)
        let agents = all.flatMap(\.allAgents)
        return PerfLoad(
            projects: all.count, sidebarRows: rows,
            liveAgents: agents.count(where: { $0.status.isAlive }),
            streamingAgents: agents.count(where: { $0.status.isAlive && $0.signal?.activity == "working" }))
    }
}
#endif
