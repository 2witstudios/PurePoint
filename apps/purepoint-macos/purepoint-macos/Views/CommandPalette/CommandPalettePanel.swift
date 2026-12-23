#if os(macOS)
import AppKit

// MARK: - CommandPalettePanel

class CommandPalettePanel: NSPanel {
    private static weak var current: CommandPalettePanel?
    private static let openCoordinator = CommandPaletteOpenCoordinator()
    private var localMouseMonitor: Any?
    private var localKeyMonitor: Any?

    override var canBecomeKey: Bool { true }

    init() {
        super.init(
            contentRect: NSRect(x: 0, y: 0, width: 500, height: 380),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        isFloatingPanel = true
        level = .floating
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true

        contentViewController = CommandPaletteViewController()
    }

    func showRelativeTo(window: NSWindow?) {
        guard let parentWindow = window else { return }
        appearance = parentWindow.effectiveAppearance

        let parentFrame = parentWindow.frame
        let panelSize = frame.size
        let x = parentFrame.midX - panelSize.width / 2
        let y = parentFrame.midY - panelSize.height / 2 + 60
        setFrameOrigin(NSPoint(x: x, y: y))

        parentWindow.addChildWindow(self, ordered: .above)
        makeKeyAndOrderFront(nil)

        localMouseMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown]) {
            [weak self] event in
            guard let self else { return event }
            if event.window !== self {
                self.dismiss()
                return nil
            }
            return event
        }
        // ⌃Tab and ⌃⇧Tab step through the Location's computers from any field (MESH-FOUNDATION).
        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self, event.window === self, event.keyCode == 48,
                event.modifierFlags.intersection(.deviceIndependentFlagsMask).contains(.control),
                let vc = self.contentViewController as? CommandPaletteViewController,
                vc.cycleLocation(by: event.modifierFlags.contains(.shift) ? -1 : 1)
            else { return event }
            return nil
        }
    }

    /// It has no close button, without which AppKit's own only beeps.
    override func performClose(_ sender: Any?) { dismiss() }

    func dismiss() {
        if CommandPalettePanel.current === self {
            CommandPalettePanel.current = nil
        }
        if let monitor = localMouseMonitor {
            NSEvent.removeMonitor(monitor)
            localMouseMonitor = nil
        }
        if let monitor = localKeyMonitor {
            NSEvent.removeMonitor(monitor)
            localKeyMonitor = nil
        }
        parent?.removeChildWindow(self)
        orderOut(nil)
    }

    deinit {
        for monitor in [localMouseMonitor, localKeyMonitor].compactMap({ $0 }) {
            NSEvent.removeMonitor(monitor)
        }
    }

    override func cancelOperation(_ sender: Any?) {
        guard let vc = contentViewController as? CommandPaletteViewController else {
            dismiss()
            return
        }
        vc.handleEscape()
    }

    @discardableResult
    static func requestOpen(_ open: @escaping @MainActor () async -> Void) -> Task<Void, Never>? {
        // Toggle an already visible palette immediately, without starting another load.
        if let existing = current, existing.isVisible {
            existing.dismiss()
            return nil
        }
        return openCoordinator.request(open)
    }

    @discardableResult
    static func show(
        relativeTo window: NSWindow?,
        items: [CommandPaletteItem] = CommandPaletteItem.buildItems(
            builtInVariants: AgentVariant.allVariants, agents: [], swarms: []),
        usePointGuardNames: Bool = true,
        initialItem: CommandPaletteItem? = nil,
        scopeLabel: String? = nil,
        location: SpawnLocationChoice? = nil,
        onSelect: @escaping (CommandPaletteResult) -> Void
    ) -> CommandPalettePanel {
        if let existing = current, existing.isVisible {
            existing.dismiss()
            return existing
        }
        let panel = CommandPalettePanel()
        guard let vc = panel.contentViewController as? CommandPaletteViewController else {
            return panel
        }
        vc.onSelect = { [weak panel] result in
            panel?.dismiss()
            onSelect(result)
        }
        vc.onDismiss = { [weak panel] in
            panel?.dismiss()
        }
        vc.usePointGuardNames = usePointGuardNames
        vc.scopeLabel = scopeLabel
        vc.location = location
        _ = vc.view
        vc.setItems(items)
        panel.showRelativeTo(window: window)
        if let initialItem { vc.selectItem(initialItem) }
        current = panel
        return panel
    }
}

// MARK: - CommandPaletteViewController

class CommandPaletteViewController: NSViewController, NSTextFieldDelegate, NSTextViewDelegate {

    var onSelect: ((CommandPaletteResult) -> Void)?
    var onDismiss: (() -> Void)?
    var scopeLabel: String?
    /// Which computer a new agent or worktree starts on; nil where there is no choice.
    var location: SpawnLocationChoice?

    private enum Phase {
        case selection
        case naming(CommandPaletteItem)
        case prompt(CommandPaletteItem)
    }

    private var phase: Phase = .selection
    var usePointGuardNames = true
    private var draftItemID: String?

    private func requiresName(_ item: CommandPaletteItem) -> Bool {
        !usePointGuardNames && item.isIndividualLaunch
    }

    // Phase 1 — Selection
    private let searchField = NSTextField()
    private let scrollView = NSScrollView()
    private let tableView = NSTableView()
    var availableItems: [CommandPaletteItem] = []
    private var filteredItems: [CommandPaletteItem] = []
    private var selectedIndex = 0

    // Phase 2 — Prompt
    private let promptHeader = NSStackView()
    private let promptHeaderIcon = NSImageView()
    private let promptHeaderLabel = NSTextField(labelWithString: "")
    private let locationRow = NSStackView()
    private let locationPopUp = NSPopUpButton(frame: .zero, pullsDown: false)
    private let nameLabel = NSTextField(labelWithString: "Name")
    private let nameField = NSTextField()
    private let slugPreview = NSTextField(labelWithString: "")
    private let promptScrollView = NSScrollView()
    private let promptTextView = NSTextView()
    private let promptHint = NSTextField(labelWithString: "Enter to submit \u{00B7} Shift+Enter for newline")
    private var promptHeightConstraint: NSLayoutConstraint!
    private var nameFieldConstraints: [NSLayoutConstraint] = []

    // Shared
    private let containerView = NSVisualEffectView()
    private let separatorView = NSBox()
    private var promptScrollTopConstraint: NSLayoutConstraint?

    override func loadView() {
        let wrapper = NSView(frame: NSRect(x: 0, y: 0, width: 500, height: 380))
        self.view = wrapper

        containerView.material = .popover
        containerView.blendingMode = .behindWindow
        containerView.state = .active
        containerView.wantsLayer = true
        containerView.layer?.cornerRadius = 12
        containerView.layer?.masksToBounds = true

        containerView.frame = wrapper.bounds
        containerView.autoresizingMask = [.width, .height]
        wrapper.addSubview(containerView)

        setupSearchField()
        setupSeparator()
        setupTableView()
        setupPromptViews()

        showSelectionPhase()
    }

    override func viewDidAppear() {
        super.viewDidAppear()
        focusSearchFieldIfSelecting()
    }

    // MARK: - Setup

    private func setupSearchField() {
        searchField.placeholderString = "Type to filter..."
        searchField.setAccessibilityIdentifier("command-palette-search")
        searchField.isBordered = false
        searchField.isBezeled = false
        searchField.focusRingType = .none
        searchField.drawsBackground = false
        searchField.textColor = .labelColor
        searchField.font = .systemFont(ofSize: 16)
        searchField.delegate = self
        searchField.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(searchField)

        if let scopeLabel {
            let label = NSTextField(labelWithString: scopeLabel)
            label.textColor = .secondaryLabelColor
            label.lineBreakMode = .byTruncatingMiddle
            label.translatesAutoresizingMaskIntoConstraints = false
            containerView.addSubview(label)
            NSLayoutConstraint.activate([
                label.topAnchor.constraint(equalTo: containerView.topAnchor, constant: 9),
                label.leadingAnchor.constraint(equalTo: searchField.leadingAnchor),
                label.trailingAnchor.constraint(equalTo: searchField.trailingAnchor)
            ])
            searchField.toolTip = scopeLabel
        }
        NSLayoutConstraint.activate([
            searchField.topAnchor.constraint(equalTo: containerView.topAnchor, constant: scopeLabel == nil ? 16 : 30),
            searchField.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            searchField.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
            searchField.heightAnchor.constraint(equalToConstant: 24),
        ])
    }

    private func setupSeparator() {
        separatorView.boxType = .separator
        separatorView.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(separatorView)

        NSLayoutConstraint.activate([
            separatorView.topAnchor.constraint(equalTo: searchField.bottomAnchor, constant: 12),
            separatorView.leadingAnchor.constraint(equalTo: containerView.leadingAnchor),
            separatorView.trailingAnchor.constraint(equalTo: containerView.trailingAnchor),
            separatorView.heightAnchor.constraint(equalToConstant: 1),
        ])
    }

    private func setupTableView() {
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("variant"))
        column.width = 468
        tableView.addTableColumn(column)
        tableView.headerView = nil
        tableView.backgroundColor = .clear
        tableView.rowHeight = 44
        tableView.intercellSpacing = NSSize(width: 0, height: 0)
        tableView.selectionHighlightStyle = .none
        tableView.style = .fullWidth
        tableView.dataSource = self
        tableView.delegate = self
        tableView.target = self
        tableView.doubleAction = #selector(tableViewDoubleClick)

        scrollView.documentView = tableView
        scrollView.hasVerticalScroller = false
        scrollView.drawsBackground = false
        scrollView.verticalScrollElasticity = .none
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(scrollView)

        NSLayoutConstraint.activate([
            scrollView.topAnchor.constraint(equalTo: separatorView.bottomAnchor, constant: 4),
            scrollView.leadingAnchor.constraint(equalTo: containerView.leadingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: containerView.trailingAnchor),
            scrollView.bottomAnchor.constraint(equalTo: containerView.bottomAnchor, constant: -8),
        ])
    }

    private func setupPromptViews() {
        setupPromptHeader()
        setupNameField()
        setupPromptTextView()

        promptHeightConstraint = promptScrollView.heightAnchor.constraint(equalToConstant: 60)

        nameFieldConstraints = [
            nameLabel.topAnchor.constraint(equalTo: promptHeader.bottomAnchor, constant: 12),
            nameLabel.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),

            nameField.topAnchor.constraint(equalTo: nameLabel.bottomAnchor, constant: 4),
            nameField.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            nameField.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
            nameField.heightAnchor.constraint(equalToConstant: 24),

            slugPreview.topAnchor.constraint(equalTo: nameField.bottomAnchor, constant: 4),
            slugPreview.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            slugPreview.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
        ]

        NSLayoutConstraint.activate([
            promptHeader.topAnchor.constraint(equalTo: containerView.topAnchor, constant: scopeLabel == nil ? 16 : 30),
            promptHeader.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            promptHeader.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),

            promptScrollView.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            promptScrollView.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
            promptHeightConstraint,
            promptScrollView.heightAnchor.constraint(lessThanOrEqualToConstant: 120),

            promptHint.topAnchor.constraint(equalTo: promptScrollView.bottomAnchor, constant: 12),
            promptHint.centerXAnchor.constraint(equalTo: containerView.centerXAnchor),
        ])
    }

    private func setupPromptHeader() {
        promptHeaderIcon.imageScaling = .scaleProportionallyDown
        promptHeaderIcon.translatesAutoresizingMaskIntoConstraints = false
        promptHeaderIcon.setContentHuggingPriority(.required, for: .horizontal)
        NSLayoutConstraint.activate([
            promptHeaderIcon.widthAnchor.constraint(equalToConstant: 18),
            promptHeaderIcon.heightAnchor.constraint(equalToConstant: 18),
        ])

        promptHeaderLabel.font = .boldSystemFont(ofSize: 16)
        promptHeaderLabel.textColor = .labelColor
        promptHeaderLabel.isEditable = false
        promptHeaderLabel.isBordered = false
        promptHeaderLabel.drawsBackground = false

        promptHeader.orientation = .horizontal
        promptHeader.spacing = 8
        promptHeader.alignment = .centerY
        promptHeader.addArrangedSubview(promptHeaderIcon)
        promptHeader.addArrangedSubview(promptHeaderLabel)
        promptHeaderLabel.setContentHuggingPriority(.defaultHigh, for: .horizontal)
        promptHeaderLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        promptHeaderLabel.lineBreakMode = .byTruncatingTail
        let spacer = NSView()
        spacer.setContentHuggingPriority(.init(1), for: .horizontal)
        promptHeader.addArrangedSubview(spacer)
        setupLocationRow()
        promptHeader.addArrangedSubview(locationRow)
        promptHeader.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(promptHeader)
    }

    /// "on <computer> ⌃⇥": the Location (MESH-FOUNDATION), a menu of every computer, which ⌃Tab
    /// steps through without leaving the keyboard.
    private func setupLocationRow() {
        let on = NSTextField(labelWithString: "on")
        on.font = .systemFont(ofSize: 13)
        on.textColor = .secondaryLabelColor
        locationPopUp.controlSize = .small
        locationPopUp.font = .systemFont(ofSize: 13, weight: .medium)
        locationPopUp.isBordered = false
        locationPopUp.autoenablesItems = false
        locationPopUp.target = self
        locationPopUp.action = #selector(locationPopUpChanged)
        locationPopUp.toolTip = "Where this starts. \u{2303}Tab to change"
        locationPopUp.setAccessibilityIdentifier("command-palette-location")
        locationPopUp.setContentHuggingPriority(.required, for: .horizontal)
        locationPopUp.setContentCompressionResistancePriority(.required, for: .horizontal)
        let key = NSTextField(labelWithString: "\u{2303}\u{21E5}")
        key.font = .systemFont(ofSize: 11)
        key.textColor = .tertiaryLabelColor
        locationRow.orientation = .horizontal
        locationRow.spacing = 4
        locationRow.alignment = .firstBaseline
        locationRow.addArrangedSubview(on)
        locationRow.addArrangedSubview(locationPopUp)
        locationRow.addArrangedSubview(key)
        locationRow.setContentHuggingPriority(.required, for: .horizontal)
        locationRow.isHidden = true
    }

    /// Shows the Location for `item` when it starts work somewhere, with the current choice.
    private func showLocation(for item: CommandPaletteItem) {
        guard let location, item.startsAtLocation else {
            locationRow.isHidden = true
            return
        }
        locationPopUp.removeAllItems()
        for option in location.options {
            locationPopUp.addItem(withTitle: option.title)
            let menuItem = locationPopUp.lastItem
            menuItem?.isEnabled = option.isEnabled
            menuItem?.toolTip = option.warning
            menuItem?.representedObject = option.id
        }
        if let index = location.options.firstIndex(where: { $0.id == location.selectedId }) {
            locationPopUp.selectItem(at: index)
        }
        locationRow.isHidden = false
    }

    @objc private func locationPopUpChanged() {
        guard let id = locationPopUp.selectedItem?.representedObject as? String else { return }
        location?.select(id)
    }

    /// ⌃Tab: the next computer (`step` -1: the previous). False when no Location is showing.
    func cycleLocation(by step: Int) -> Bool {
        guard let location, !locationRow.isHidden else { return false }
        location.cycle(by: step)
        if let index = location.options.firstIndex(where: { $0.id == location.selectedId }) {
            locationPopUp.selectItem(at: index)
        }
        return true
    }

    private func setupNameField() {
        nameLabel.font = .systemFont(ofSize: 12, weight: .medium)
        nameLabel.textColor = .secondaryLabelColor
        nameLabel.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(nameLabel)

        nameField.placeholderString = "e.g., fix-auth-bug"
        nameField.isBordered = true
        nameField.isBezeled = true
        nameField.bezelStyle = .roundedBezel
        nameField.focusRingType = .default
        nameField.font = .systemFont(ofSize: 14)
        nameField.textColor = .labelColor
        nameField.delegate = self
        nameField.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(nameField)

        slugPreview.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        slugPreview.textColor = .tertiaryLabelColor
        slugPreview.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(slugPreview)
    }

    private func setupPromptTextView() {
        promptTextView.isEditable = true
        promptTextView.isRichText = false
        promptTextView.allowsUndo = true
        promptTextView.font = .systemFont(ofSize: 16)
        promptTextView.textColor = .labelColor
        promptTextView.backgroundColor = .textBackgroundColor
        promptTextView.isVerticallyResizable = true
        promptTextView.isHorizontallyResizable = false
        promptTextView.textContainer?.widthTracksTextView = true
        promptTextView.textContainer?.lineFragmentPadding = 8
        promptTextView.textContainerInset = NSSize(width: 0, height: 6)
        promptTextView.delegate = self
        promptTextView.isAutomaticQuoteSubstitutionEnabled = false
        promptTextView.isAutomaticDashSubstitutionEnabled = false
        promptTextView.isAutomaticTextReplacementEnabled = false

        promptScrollView.documentView = promptTextView
        promptScrollView.hasVerticalScroller = true
        promptScrollView.hasHorizontalScroller = false
        promptScrollView.autohidesScrollers = true
        promptScrollView.drawsBackground = true
        promptScrollView.backgroundColor = .textBackgroundColor
        promptScrollView.borderType = .bezelBorder
        promptScrollView.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(promptScrollView)

        promptHint.font = .systemFont(ofSize: 12)
        promptHint.textColor = .secondaryLabelColor
        promptHint.alignment = .center
        promptHint.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(promptHint)
    }

    // MARK: - Configuration

    func setItems(_ items: [CommandPaletteItem]) {
        availableItems = items
        filteredItems = items
        selectedIndex = 0
        tableView.reloadData()
        updateHighlight()
        resizePanel(rowCount: filteredItems.count)
    }

    // MARK: - Phase Transitions

    private func showSelectionPhase() {
        phase = .selection
        filteredItems = availableItems
        selectedIndex = 0

        searchField.stringValue = ""
        searchField.isHidden = false
        separatorView.isHidden = false
        scrollView.isHidden = false

        promptHeader.isHidden = true
        promptScrollView.isHidden = true
        promptHint.isHidden = true
        nameLabel.isHidden = true
        nameField.isHidden = true
        slugPreview.isHidden = true
        NSLayoutConstraint.deactivate(nameFieldConstraints)
        promptScrollTopConstraint?.isActive = false

        tableView.reloadData()
        updateHighlight()

        resizePanel(rowCount: filteredItems.count)

        DispatchQueue.main.async { [weak self] in
            self?.focusSearchFieldIfSelecting()
        }
    }

    /// Deferred search focus must not steal focus from a naming/prompt step entered
    /// in the meantime (e.g. `show(initialItem:)` selects an item right after loadView).
    private func focusSearchFieldIfSelecting() {
        guard case .selection = phase else { return }
        view.window?.makeFirstResponder(searchField)
    }

    /// Lays out the naming step directly (never via the prompt layout) so the panel
    /// resizes once and focus lands in the name field before any typed keys are delivered.
    private func showNamingPhase(item: CommandPaletteItem) {
        phase = .naming(item)
        prepareItemPhase(item: item)
        promptHeaderLabel.stringValue = "Name \(item.displayName)"

        nameLabel.isHidden = false
        nameField.isHidden = false
        nameField.placeholderString = "e.g., Fix authentication"
        slugPreview.isHidden = false
        slugPreview.stringValue = "Enter to continue"
        promptScrollTopConstraint?.isActive = false
        NSLayoutConstraint.activate(nameFieldConstraints)
        promptScrollView.isHidden = true
        promptHint.isHidden = true

        focus(nameField)
        resizePanelHeight(to: scopeLabel == nil ? 150 : 164)
    }

    private func submitName() {
        guard case .naming(let item) = phase else { return }
        let name = nameField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else {
            slugPreview.stringValue = "Enter a name to continue"
            return
        }
        nameField.stringValue = name
        if item.skipsPromptPhase {
            if case .agentDef(let def) = item {
                onSelect?(.spawnAgentDef(def: def, prompt: nil, name: name))
            }
        } else {
            showPromptPhase(item: item)
        }
    }

    /// Shared setup for the naming and prompt steps: hide selection UI, show the item header,
    /// and reset drafts when switching to a different item.
    private func prepareItemPhase(item: CommandPaletteItem) {
        searchField.isHidden = true
        separatorView.isHidden = true
        scrollView.isHidden = true

        let img = NSImage(systemSymbolName: item.icon, accessibilityDescription: item.displayName)
        promptHeaderIcon.image = img
        promptHeaderIcon.contentTintColor = .labelColor
        promptHeaderLabel.stringValue = item.displayName
        promptHeader.isHidden = false
        showLocation(for: item)

        if draftItemID != item.id {
            promptTextView.string = ""
            nameField.stringValue = ""
            draftItemID = item.id
        }
        promptTextView.setPlaceholder(item.promptPlaceholder)
    }

    /// Moves focus synchronously when the panel is on screen, so keystrokes queued behind the
    /// Enter that triggered a transition go to the new field rather than the previous one.
    private func focus(_ responder: NSResponder) {
        if let window = view.window {
            window.makeFirstResponder(responder)
        } else {
            DispatchQueue.main.async { [weak self] in
                self?.view.window?.makeFirstResponder(responder)
            }
        }
    }

    private func showPromptPhase(item: CommandPaletteItem) {
        phase = .prompt(item)
        prepareItemPhase(item: item)

        let showName = item.showsNameField
        if showName { nameLabel.stringValue = item.subtitle }
        nameLabel.isHidden = !showName
        nameField.isHidden = !showName
        slugPreview.isHidden = !showName
        nameField.placeholderString = "e.g., fix-auth-bug"
        slugPreview.stringValue = ""

        // Swap the dynamic top constraint for promptScrollView
        promptScrollTopConstraint?.isActive = false
        if showName {
            NSLayoutConstraint.activate(nameFieldConstraints)
            promptScrollTopConstraint = promptScrollView.topAnchor.constraint(
                equalTo: slugPreview.bottomAnchor, constant: 12)
        } else {
            NSLayoutConstraint.deactivate(nameFieldConstraints)
            promptScrollTopConstraint = promptScrollView.topAnchor.constraint(
                equalTo: promptHeader.bottomAnchor, constant: 16)
        }
        promptScrollTopConstraint?.isActive = true

        let showPrompt = item.showsPromptField

        promptScrollView.isHidden = !showPrompt
        promptHint.isHidden = !showPrompt

        promptHeightConstraint.constant = 60

        let panelHeight: CGFloat
        if showName && showPrompt {
            panelHeight = 260
        } else if showName {
            // Name only (worktree) — no prompt field
            panelHeight = 140
        } else {
            panelHeight = 170
        }
        focus(showName ? nameField : promptTextView)
        resizePanelHeight(to: panelHeight + (scopeLabel == nil ? 0 : 14))
    }

    private func resizePanelHeight(to height: CGFloat, animate: Bool = true) {
        guard let panel = view.window as? CommandPalettePanel else { return }
        var frame = panel.frame
        let dy = frame.height - height
        frame.origin.y += dy
        frame.size.height = height
        panel.setFrame(frame, display: true, animate: animate)
    }

    private func resizePanel(rowCount: Int) {
        let headerHeight: CGFloat = scopeLabel == nil ? 57 : 71
        let rowsHeight = CGFloat(max(rowCount, 1)) * 44
        let bottomPadding: CGFloat = 8
        let panelHeight = min(headerHeight + rowsHeight + bottomPadding, 380)
        resizePanelHeight(to: panelHeight)
    }

    // MARK: - Filtering

    private func filterItems(query: String) {
        let q = query.lowercased().trimmingCharacters(in: .whitespaces)
        if q.isEmpty {
            filteredItems = availableItems.filter { !$0.isQueryOnly }
        } else {
            let scored =
                availableItems
                .compactMap { item -> (CommandPaletteItem, Int)? in
                    // Letters in order count only for files ("edst" matches "EditorState.swift").
                    ChatFuzzyMatch.score(
                        query: q, name: item.displayName, text: item.searchableText, allowSubsequence: item.isQueryOnly
                    ).map { (item, $0) }
                }
                .sorted { $0.1 > $1.1 }
                .map(\.0)
            // File items can number in the thousands; keep the list scannable.
            var fileCount = 0
            filteredItems = scored.filter { item in
                guard item.isQueryOnly else { return true }
                fileCount += 1
                return fileCount <= Self.maxFileResults
            }
        }
        selectedIndex = filteredItems.isEmpty ? -1 : 0
        tableView.reloadData()
        updateHighlight()
        resizePanel(rowCount: filteredItems.count)
    }

    private static let maxFileResults = 30

    // MARK: - Highlight

    private func updateHighlight() {
        for row in 0..<tableView.numberOfRows {
            guard
                let cellView = tableView.view(
                    atColumn: 0, row: row, makeIfNecessary: false
                ) as? CommandPaletteRowView
            else {
                continue
            }
            cellView.setHighlighted(row == selectedIndex)
        }
    }

    // MARK: - Actions

    private func selectCurrentItem() {
        guard selectedIndex >= 0, selectedIndex < filteredItems.count else { return }
        let item = filteredItems[selectedIndex]
        selectItem(item)
    }

    func selectItem(_ item: CommandPaletteItem) {
        if requiresName(item) {
            showNamingPhase(item: item)
        } else if item.skipsPromptPhase {
            let result: CommandPaletteResult
            switch item {
            case .agentDef(let d): result = .spawnAgentDef(def: d, prompt: nil, name: nil)
            case .swarm(let s): result = .runSwarm(def: s)
            case .files: result = .openFilePane(path: nil)
            case .browser: result = .openBrowserPane
            case .addProject: result = .addProject
            case .file(let f): result = .openFilePane(path: f.absolutePath)
            case .builtIn: return
            }
            onSelect?(result)
        } else {
            showPromptPhase(item: item)
        }
    }

    private func submitPrompt() {
        guard case .prompt(let item) = phase else { return }
        let prompt = promptTextView.string.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = (item.showsNameField || requiresName(item))
            ? nameField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines) : nil
        guard !requiresName(item) || name?.isEmpty == false else { return }
        let promptOrNil = prompt.isEmpty ? nil : prompt
        let nameOrNil = name?.isEmpty == true ? nil : name

        let result: CommandPaletteResult
        switch item {
        case .builtIn(let v):
            if v.createsWorktree {
                result = .createWorktree(name: nameOrNil, nested: v.kind == .childWorktree)
            } else {
                result = .spawnBuiltIn(variant: v, prompt: promptOrNil, name: nameOrNil)
            }
        case .agentDef(let d): result = .spawnAgentDef(def: d, prompt: promptOrNil, name: nameOrNil)
        case .swarm(let s): result = .runSwarm(def: s)
        case .files: result = .openFilePane(path: nil)
        case .browser: result = .openBrowserPane
        case .addProject: result = .addProject
        case .file(let f): result = .openFilePane(path: f.absolutePath)
        }
        onSelect?(result)
    }

    func handleEscape() {
        switch phase {
        case .selection:
            onDismiss?()
        case .naming:
            showSelectionPhase()
        case .prompt(let item):
            if requiresName(item) { showNamingPhase(item: item) } else { showSelectionPhase() }
        }
    }

    @objc private func tableViewDoubleClick() {
        let row = tableView.clickedRow
        guard row >= 0, row < filteredItems.count else { return }
        selectedIndex = row
        updateHighlight()
        selectCurrentItem()
    }

    // MARK: - NSTextFieldDelegate

    func controlTextDidChange(_ obj: Notification) {
        guard let field = obj.object as? NSTextField else { return }
        if field === searchField {
            filterItems(query: field.stringValue)
        } else if field === nameField {
            if case .naming = phase {
                slugPreview.stringValue = "Enter to continue"
            } else {
                updateSlugPreview()
            }
        }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        guard let command = KeyCommand(selector: commandSelector) else { return false }
        if control === searchField {
            return handleSearchFieldKey(command)
        }
        if control === nameField {
            return handleNameFieldKey(command)
        }
        return false
    }

    // MARK: - NSTextViewDelegate

    func textView(_ textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        guard textView === promptTextView,
            let command = KeyCommand(selector: commandSelector)
        else {
            return false
        }
        switch command {
        case .enter:
            if NSEvent.modifierFlags.contains(.shift) || NSEvent.modifierFlags.contains(.option) {
                textView.insertNewlineIgnoringFieldEditor(nil)
            } else {
                submitPrompt()
            }
            return true
        case .escape:
            handleEscape()
            return true
        default:
            return false
        }
    }

    func textDidChange(_ notification: Notification) {
        guard let textView = notification.object as? NSTextView, textView === promptTextView else { return }
        adjustPromptHeight()
    }

    private func handleSearchFieldKey(_ command: KeyCommand) -> Bool {
        switch command {
        case .moveUp:
            if selectedIndex > 0 {
                selectedIndex -= 1
                updateHighlight()
                tableView.scrollRowToVisible(selectedIndex)
            }
            return true
        case .moveDown:
            if selectedIndex < filteredItems.count - 1 {
                selectedIndex += 1
                updateHighlight()
                tableView.scrollRowToVisible(selectedIndex)
            }
            return true
        case .enter:
            selectCurrentItem()
            return true
        case .escape:
            handleEscape()
            return true
        case .tab:
            return false
        }
    }

    private func handleNameFieldKey(_ command: KeyCommand) -> Bool {
        switch command {
        case .enter:
            if case .naming = phase {
                submitName()
            } else if case .prompt(let item) = phase, !item.showsPromptField {
                submitPrompt()
            } else {
                view.window?.makeFirstResponder(promptTextView)
            }
            return true
        case .tab:
            if case .prompt(let item) = phase, item.showsPromptField {
                view.window?.makeFirstResponder(promptTextView)
            }
            return true
        case .escape:
            handleEscape()
            return true
        case .moveUp, .moveDown:
            return false
        }
    }

    private func updateSlugPreview() {
        let raw = nameField.stringValue
        let slug = WorktreeNameNormalizer.normalize(raw)
        slugPreview.stringValue = slug.isEmpty ? "" : "pu/\(slug)"
    }

    private func adjustPromptHeight() {
        guard let layoutManager = promptTextView.layoutManager,
            let textContainer = promptTextView.textContainer
        else { return }
        layoutManager.ensureLayout(for: textContainer)
        let textHeight = layoutManager.usedRect(for: textContainer).height
        let insets = promptTextView.textContainerInset
        let newHeight = min(max(textHeight + insets.height * 2 + 4, 60), 120)
        promptHeightConstraint.constant = newHeight

        let panelHeight: CGFloat = 16 + 22 + 16 + newHeight + 12 + 16 + 16
        resizePanelHeight(to: panelHeight + (scopeLabel == nil ? 0 : 14), animate: false)
    }
}

// MARK: - NSTableViewDataSource & Delegate

extension CommandPaletteViewController: NSTableViewDataSource, NSTableViewDelegate {

    func numberOfRows(in tableView: NSTableView) -> Int {
        filteredItems.count
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let item = filteredItems[row]
        let cellView =
            tableView.makeView(
                withIdentifier: CommandPaletteRowView.identifier,
                owner: self
            ) as? CommandPaletteRowView
            ?? CommandPaletteRowView()
        cellView.identifier = CommandPaletteRowView.identifier
        cellView.configure(with: item, isHighlighted: row == selectedIndex)
        return cellView
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        selectedIndex = row
        updateHighlight()
        return false
    }

    func tableViewSelectionDidChange(_ notification: Notification) {}
}

// MARK: - KeyCommand

private enum KeyCommand {
    case moveUp, moveDown, enter, escape, tab

    init?(selector: Selector) {
        switch selector {
        case #selector(NSResponder.moveUp(_:)): self = .moveUp
        case #selector(NSResponder.moveDown(_:)): self = .moveDown
        case #selector(NSResponder.insertNewline(_:)): self = .enter
        case #selector(NSResponder.cancelOperation(_:)): self = .escape
        case #selector(NSResponder.insertTab(_:)): self = .tab
        default: return nil
        }
    }
}

// MARK: - NSTextView Placeholder Helper

private extension NSTextView {
    func setPlaceholder(_ text: String) {
        let attrs: [NSAttributedString.Key: Any] = [
            .foregroundColor: NSColor.placeholderTextColor,
            .font: font ?? NSFont.systemFont(ofSize: 16),
        ]
        setValue(
            NSAttributedString(string: text, attributes: attrs),
            forKey: "placeholderAttributedString")
    }
}
#endif
