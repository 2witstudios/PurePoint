#if os(macOS)
import AppKit
import SwiftUI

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
            guard let self, event.window === self else { return event }
            // While a role waits for approval no field is there to take Esc.
            if event.keyCode == 53, let vc = self.contentViewController as? CommandPaletteViewController,
                vc.awaitsApproval
            {
                vc.handleEscape()
                return nil
            }
            guard event.keyCode == 48,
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
        initialItem: CommandPaletteItem? = nil,
        scopeLabel: String? = nil,
        location: SpawnLocationChoice? = nil,
        roles: ((SpawnLocationChoice?) -> RoleSource)? = nil,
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
        vc.scopeLabel = scopeLabel
        vc.location = location
        vc.roles = roles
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
    var location: SpawnLocationChoice? {
        didSet { location?.onChange = { [weak self] in self?.refreshLocation() } }
    }

    /// The roles an agent can start in at a Location (ROLE-13); nil where there is no choice.
    var roles: ((SpawnLocationChoice?) -> RoleSource)?

    private enum Phase {
        case selection
        case prompt(CommandPaletteItem)
    }

    private var phase: Phase = .selection
    private var draftItemID: String?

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
    private let nameLabel = NSTextField(labelWithString: "Name")
    private let nameField = NSTextField()
    private let slugPreview = NSTextField(labelWithString: "")
    private let promptScrollView = NSScrollView()
    private let promptTextView = NSTextView()
    private let promptHint = NSTextField(labelWithString: "Enter to submit \u{00B7} Shift+Enter for newline")
    private var promptHeightConstraint: NSLayoutConstraint!
    private var nameFieldConstraints: [NSLayoutConstraint] = []

    // Shared
    private let locationRow = NSStackView()
    private let locationPopUp = NSPopUpButton(frame: .zero, pullsDown: false)
    private let locationNote = NSTextField(labelWithString: "")
    private var searchTopConstraint: NSLayoutConstraint?
    private var promptHeaderTopConstraint: NSLayoutConstraint?
    /// The prompt step's height below the Location.
    private var promptPanelHeight: CGFloat = 170
    /// Which role the picked agent starts in, kept with its drafts; nil for an item without one.
    private(set) var role: PaletteRole?
    private var roleView: NSHostingView<AnyView>?
    /// Its height at the panel's width, which it says itself.
    private var roleHeight: CGFloat = 0
    private var roleHeightConstraint: NSLayoutConstraint?
    /// The Location's computer whose roles are shown.
    private var rolePlace: String?
    private var roleReading: Task<Void, Never>?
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
        setupLocationRow()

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
        let top = searchField.topAnchor.constraint(equalTo: containerView.topAnchor, constant: scopeLabel == nil ? 16 : 30)
        searchTopConstraint = top
        NSLayoutConstraint.activate([
            top,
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

        let top = promptHeader.topAnchor.constraint(equalTo: containerView.topAnchor, constant: scopeLabel == nil ? 16 : 30)
        promptHeaderTopConstraint = top
        NSLayoutConstraint.activate([
            top,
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
        promptHeader.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(promptHeader)
    }

    /// "Location <computer> ⌃⇥" across the top of both steps (MESH-FOUNDATION): a menu of every
    /// computer, which ⌃Tab steps through without leaving the keyboard, over a line that says why
    /// nothing can start there or where the item goes instead.
    private func setupLocationRow() {
        let label = NSTextField(labelWithString: "Location")
        label.font = .systemFont(ofSize: 12, weight: .medium)
        label.textColor = .secondaryLabelColor
        label.setContentHuggingPriority(.required, for: .horizontal)
        locationPopUp.controlSize = .small
        locationPopUp.font = .systemFont(ofSize: 13, weight: .medium)
        locationPopUp.autoenablesItems = false
        locationPopUp.target = self
        locationPopUp.action = #selector(locationPopUpChanged)
        locationPopUp.setAccessibilityIdentifier("command-palette-location")
        locationPopUp.setAccessibilityLabel("Location")
        locationPopUp.setContentHuggingPriority(.required, for: .horizontal)
        locationPopUp.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let key = NSTextField(labelWithString: "\u{2303}\u{21E5}")
        key.font = .systemFont(ofSize: 11)
        key.textColor = .tertiaryLabelColor
        locationRow.orientation = .horizontal
        locationRow.spacing = 8
        locationRow.alignment = .centerY
        for view in [label, locationPopUp, key] { locationRow.addArrangedSubview(view) }
        locationRow.isHidden = true
        locationNote.font = .systemFont(ofSize: 12)
        locationNote.textColor = .secondaryLabelColor
        locationNote.lineBreakMode = .byTruncatingTail
        locationNote.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        locationNote.isHidden = true
        for view in [locationRow, locationNote] {
            view.translatesAutoresizingMaskIntoConstraints = false
            containerView.addSubview(view)
        }
        NSLayoutConstraint.activate([
            locationRow.topAnchor.constraint(equalTo: containerView.topAnchor, constant: 12),
            locationRow.heightAnchor.constraint(equalToConstant: 22),
            locationRow.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            locationRow.trailingAnchor.constraint(lessThanOrEqualTo: containerView.trailingAnchor, constant: -16),
            locationNote.topAnchor.constraint(equalTo: locationRow.bottomAnchor, constant: 4),
            locationNote.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            locationNote.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
        ])
    }

    /// The highlighted item, or the one picked.
    private var currentItem: CommandPaletteItem? {
        switch phase {
        case .selection: filteredItems.indices.contains(selectedIndex) ? filteredItems[selectedIndex] : nil
        case .prompt(let item): item
        }
    }

    /// Shows the Location and its note for the current item, and makes room for them. A step whose
    /// item doesn't start at the Location (a Child Worktree) has none.
    private func refreshLocation() {
        let before = locationHeight
        var shown = location
        if case .prompt(let item) = phase, !item.startsAtLocation { shown = nil }
        locationRow.isHidden = shown == nil
        let note = shown?.note(for: currentItem)
        locationNote.isHidden = note == nil
        locationNote.stringValue = note ?? ""
        locationNote.toolTip = note
        if let shown {
            locationPopUp.removeAllItems()
            for option in shown.options {
                locationPopUp.addItem(withTitle: shown.title(of: option))
                let menuItem = locationPopUp.lastItem
                menuItem?.isEnabled = option.isEnabled
                menuItem?.toolTip = option.warning
                menuItem?.representedObject = option.id
            }
            locationPopUp.toolTip = shown.selected?.warning ?? "Where this starts. \u{2303}Tab to change"
            locationPopUp.selectItem(at: shown.options.firstIndex { $0.id == shown.selectedId } ?? -1)
        }
        refreshRole()
        let height = locationHeight
        guard height != before else { return }
        for constraint in [searchTopConstraint, promptHeaderTopConstraint] {
            constraint?.constant = (scopeLabel == nil ? 16 : 30) + height
        }
        resizePanel()
    }

    /// The room the Location takes above the rest.
    private var locationHeight: CGFloat {
        locationRow.isHidden ? 0 : locationNote.isHidden ? 28 : 50
    }

    @objc private func locationPopUpChanged() {
        guard let id = locationPopUp.selectedItem?.representedObject as? String else { return }
        location?.select(id)
    }

    /// ⌃Tab: the next computer (`step` -1: the previous). False when no Location is showing.
    func cycleLocation(by step: Int) -> Bool {
        guard let location, !locationRow.isHidden else { return false }
        location.cycle(by: step)
        return true
    }

    /// Whether `item` can't start now because the Location's computer can't be used. The palette
    /// stays open, with the reason under the Location, for the person to choose another.
    private func isBlocked(_ item: CommandPaletteItem) -> Bool {
        guard item.startsAtLocation, location?.blockedReason != nil else { return false }
        refreshLocation()
        NSSound.beep()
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
        resizePanel()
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
        roleView?.isHidden = true
        NSLayoutConstraint.deactivate(nameFieldConstraints)
        promptScrollTopConstraint?.isActive = false

        tableView.reloadData()
        updateHighlight()

        resizePanel()

        DispatchQueue.main.async { [weak self] in
            self?.focusSearchFieldIfSelecting()
        }
    }

    /// Deferred search focus must not steal focus from a prompt step entered
    /// in the meantime (e.g. `show(initialItem:)` selects an item right after loadView).
    private func focusSearchFieldIfSelecting() {
        guard case .selection = phase else { return }
        view.window?.makeFirstResponder(searchField)
    }

    /// Setup for the prompt step: hide selection UI, show the item header,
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

        if draftItemID != item.id {
            promptTextView.string = ""
            nameField.stringValue = ""
            draftItemID = item.id
            startRole(for: item)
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
        roleView?.isHidden = false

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
        promptPanelHeight = panelHeight + (scopeLabel == nil ? 0 : 14)
        refreshLocation()
        refreshRole()
        resizePanel()
    }

    private func resizePanelHeight(to height: CGFloat, animate: Bool = true) {
        guard let panel = view.window as? CommandPalettePanel else { return }
        var frame = panel.frame
        let dy = frame.height - height
        frame.origin.y += dy
        frame.size.height = height
        panel.setFrame(frame, display: true, animate: animate)
    }

    private func resizePanel(animate: Bool = true) {
        guard case .selection = phase else {
            resizePanelHeight(to: promptStepHeight + locationHeight, animate: animate)
            return
        }
        let headerHeight: CGFloat = (scopeLabel == nil ? 57 : 71) + locationHeight
        let rowsHeight = CGFloat(max(filteredItems.count, 1)) * 44
        let bottomPadding: CGFloat = 8
        resizePanelHeight(to: min(headerHeight + rowsHeight + bottomPadding, 380), animate: animate)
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
        resizePanel()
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
        refreshLocation()
    }

    // MARK: - Role

    /// The role the agent starts in, as its request carries it; nil for Full.
    private var chosenRole: String? { role.flatMap { Roles.sent($0.name) } }

    /// Whether the chosen role is waiting to be read and approved, which takes the prompt's place.
    var awaitsApproval: Bool {
        if case .prompt = phase { return role?.note?.awaitsApproval == true }
        return false
    }

    /// Whether the agent can't start in the chosen role now. The line under it says why.
    private var isRoleBlocked: Bool {
        guard role?.note?.blocks == true else { return false }
        NSSound.beep()
        return true
    }

    /// A picked agent's own role, or none for an item that takes no role.
    private func startRole(for item: CommandPaletteItem) {
        roleReading?.cancel()
        role?.onChange = nil
        roleView?.removeFromSuperview()
        (role, roleView, rolePlace, roleHeight) = (nil, nil, nil, 0)
        guard roles != nil, let starts = item.startsInRole else { return }
        let role = PaletteRole(agent: starts.agent, name: starts.role)
        self.role = role
        role.onChange = { [weak self] in self?.refreshRole() }
        let content = PaletteRoleView(role: role)
            .fixedSize(horizontal: false, vertical: true)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { [weak self, weak role] height in
                guard let self, let role, self.role === role, self.roleHeight != height else { return }
                self.roleHeight = height
                self.roleHeightConstraint?.constant = height
                self.refreshRole()
            }
        let view = NSHostingView(rootView: AnyView(content))
        view.sizingOptions = []
        view.translatesAutoresizingMaskIntoConstraints = false
        containerView.addSubview(view)
        let height = view.heightAnchor.constraint(equalToConstant: 0)
        roleHeightConstraint = height
        NSLayoutConstraint.activate([
            height,
            view.topAnchor.constraint(equalTo: promptHeader.bottomAnchor, constant: 12),
            view.leadingAnchor.constraint(equalTo: containerView.leadingAnchor, constant: 16),
            view.trailingAnchor.constraint(equalTo: containerView.trailingAnchor, constant: -16),
        ])
        roleView = view
    }

    /// Reads the roles where the Location says the agent starts, and makes room for what is shown.
    /// What there is to approve comes first and needs the room, so the prompt is hidden, not cleared.
    private func refreshRole() {
        guard case .prompt(let item) = phase, item.showsPromptField else { return }
        let place = location?.selectedId ?? ""
        if let role, let source = roles?(location), rolePlace != place {
            rolePlace = place
            roleReading?.cancel()
            roleReading = Task { await role.read(from: source) }
        }
        roleView?.isHidden = role?.roles == nil
        let waits = awaitsApproval
        let returns = !waits && promptScrollView.isHidden
        promptScrollView.isHidden = waits
        promptHint.isHidden = waits
        if waits, view.window?.firstResponder === promptTextView { view.window?.makeFirstResponder(nil) }
        if returns { focus(promptTextView) }
        promptScrollTopConstraint?.constant = 16 + roleRoom
        resizePanel(animate: false)
    }

    /// The room the role takes between the item's header and its prompt.
    private var roleRoom: CGFloat { role?.roles == nil ? 0 : roleHeight + 12 }

    /// The prompt step's height below the Location.
    private var promptStepHeight: CGFloat {
        guard awaitsApproval else { return promptPanelHeight + (currentItem?.showsPromptField == true ? roleRoom : 0) }
        return (scopeLabel == nil ? 16 : 30) + 22 + 12 + roleHeight + 16
    }

    // MARK: - Actions

    private func selectCurrentItem() {
        guard selectedIndex >= 0, selectedIndex < filteredItems.count else { return }
        let item = filteredItems[selectedIndex]
        selectItem(item)
    }

    func selectItem(_ item: CommandPaletteItem) {
        if item.skipsPromptPhase {
            if isBlocked(item) { return }
            let result: CommandPaletteResult
            switch item {
            case .agentDef(let d): result = .spawnAgentDef(def: d, prompt: nil, role: d.role)
            case .swarm(let s): result = .runSwarm(def: s)
            case .files: result = .openFilePane(path: nil)
            case .browser: result = .openBrowserPane
            case .simulator: result = .openSimulatorPane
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
        if isBlocked(item) || isRoleBlocked { return }
        let prompt = promptTextView.string.trimmingCharacters(in: .whitespacesAndNewlines)
        let promptOrNil = prompt.isEmpty ? nil : prompt

        let result: CommandPaletteResult
        switch item {
        case .builtIn(let v):
            if v.createsWorktree {
                let name = nameField.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
                result = .createWorktree(name: name.isEmpty ? nil : name, nested: v.kind == .childWorktree)
            } else {
                result = .spawnBuiltIn(variant: v, prompt: promptOrNil, role: chosenRole)
            }
        case .agentDef(let d): result = .spawnAgentDef(def: d, prompt: promptOrNil, role: chosenRole)
        case .swarm(let s): result = .runSwarm(def: s)
        case .files: result = .openFilePane(path: nil)
        case .browser: result = .openBrowserPane
        case .simulator: result = .openSimulatorPane
        case .addProject: result = .addProject
        case .file(let f): result = .openFilePane(path: f.absolutePath)
        }
        onSelect?(result)
    }

    func handleEscape() {
        switch phase {
        case .selection:
            onDismiss?()
        case .prompt:
            showSelectionPhase()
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
            updateSlugPreview()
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
            if case .prompt(let item) = phase, !item.showsPromptField {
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
        promptPanelHeight = panelHeight + (scopeLabel == nil ? 0 : 14)
        resizePanel(animate: false)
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
