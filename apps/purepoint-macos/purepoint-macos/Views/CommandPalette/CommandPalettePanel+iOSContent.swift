#if os(iOS)
import SwiftUI
import UIKit

// MARK: - CommandPaletteViewController

/// iOS twin of the Mac palette content: the search field over the result rows, then the prompt
/// step (for a worktree, its name), with the same layout metrics, filtering and keys. AppKit's
/// field editor commands become key commands (↑ ↓ Esc Tab) and text field return handling.
class CommandPaletteViewController: UIViewController, UITextFieldDelegate, UITextViewDelegate {

    var onSelect: ((CommandPaletteResult) -> Void)?
    var onDismiss: (() -> Void)?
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
    private let searchField = UITextField()
    private let tableView = UITableView(frame: .zero, style: .plain)
    var availableItems: [CommandPaletteItem] = []
    private var filteredItems: [CommandPaletteItem] = []
    private var selectedIndex = 0

    // Phase 2 — Prompt
    private let promptHeader = UIStackView()
    private let promptHeaderIcon = UIImageView()
    private let promptHeaderLabel = UILabel()
    private let nameLabel = UILabel()
    private let nameField = UITextField()
    private let slugPreview = UILabel()
    private let promptTextView = CommandPalettePromptTextView()
    private let promptPlaceholder = UILabel()
    private let promptHint = UILabel()
    private var promptHeightConstraint: NSLayoutConstraint!
    private var nameFieldConstraints: [NSLayoutConstraint] = []

    // Shared
    private let locationRow = UIStackView()
    private let locationButton = UIButton(type: .system)
    private let locationNote = UILabel()
    private var searchTopConstraint: NSLayoutConstraint?
    private var promptHeaderTopConstraint: NSLayoutConstraint?
    /// The prompt step's height below the Location.
    private var promptPanelHeight: CGFloat = 170
    /// Which role the picked agent starts in, kept with its drafts; nil for an item without one.
    private(set) var role: PaletteRole?
    private var roleView: UIHostingController<AnyView>?
    /// Its height at the panel's width, which it says itself.
    private var roleHeight: CGFloat = 0
    private var roleHeightConstraint: NSLayoutConstraint?
    /// The Location's computer whose roles are shown.
    private var rolePlace: String?
    private var roleReading: Task<Void, Never>?
    private let containerView = UIVisualEffectView(effect: UIBlurEffect(style: .systemMaterial))
    private var contentView: UIView { containerView.contentView }
    private let separatorView = UIView()
    private var promptScrollTopConstraint: NSLayoutConstraint?

    override func loadView() {
        let wrapper = UIView(frame: CGRect(x: 0, y: 0, width: 500, height: 380))
        self.view = wrapper

        containerView.layer.cornerRadius = CommandPalettePanel.cornerRadius
        containerView.layer.cornerCurve = .continuous
        containerView.clipsToBounds = true

        containerView.frame = wrapper.bounds
        containerView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        wrapper.addSubview(containerView)

        setupSearchField()
        setupSeparator()
        setupTableView()
        setupPromptViews()
        setupLocationRow()

        showSelectionPhase()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        focusSearchFieldIfSelecting()
    }

    // MARK: - Setup

    private func setupSearchField() {
        searchField.placeholder = "Type to filter..."
        searchField.borderStyle = .none
        searchField.backgroundColor = .clear
        searchField.textColor = .labelColor
        searchField.font = .systemFont(ofSize: 16)
        searchField.autocorrectionType = .no
        searchField.autocapitalizationType = .none
        searchField.spellCheckingType = .no
        searchField.smartQuotesType = .no
        searchField.smartDashesType = .no
        searchField.delegate = self
        searchField.addTarget(self, action: #selector(textFieldDidChange(_:)), for: .editingChanged)
        searchField.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(searchField)

        let top = searchField.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 16)
        searchTopConstraint = top
        NSLayoutConstraint.activate([
            top,
            searchField.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            searchField.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
            searchField.heightAnchor.constraint(equalToConstant: 24),
        ])
    }

    private func setupSeparator() {
        separatorView.backgroundColor = .separatorColor
        separatorView.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(separatorView)

        NSLayoutConstraint.activate([
            separatorView.topAnchor.constraint(equalTo: searchField.bottomAnchor, constant: 12),
            separatorView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            separatorView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            separatorView.heightAnchor.constraint(equalToConstant: 1),
        ])
    }

    private func setupTableView() {
        tableView.register(CommandPaletteRowView.self, forCellReuseIdentifier: CommandPaletteRowView.identifier)
        tableView.backgroundColor = .clear
        tableView.rowHeight = 44
        tableView.estimatedRowHeight = 44
        tableView.separatorStyle = .none
        tableView.sectionHeaderTopPadding = 0
        tableView.allowsSelection = false
        tableView.showsVerticalScrollIndicator = false
        tableView.bounces = false
        tableView.contentInsetAdjustmentBehavior = .never
        tableView.insetsContentViewsToSafeArea = false
        tableView.cellLayoutMarginsFollowReadableWidth = false
        tableView.dataSource = self
        tableView.delegate = self
        tableView.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(tableView)

        // A click highlights a row and a double-click opens it, as in the Mac table; a tap
        // with a finger opens it straight away.
        let tap = UITapGestureRecognizer(target: self, action: #selector(rowTapped(_:)))
        tap.allowedTouchTypes = [UITouch.TouchType.direct.rawValue as NSNumber, UITouch.TouchType.pencil.rawValue as NSNumber]
        let click = UITapGestureRecognizer(target: self, action: #selector(rowClicked(_:)))
        click.allowedTouchTypes = [UITouch.TouchType.indirectPointer.rawValue as NSNumber]
        let doubleClick = UITapGestureRecognizer(target: self, action: #selector(rowDoubleClicked(_:)))
        doubleClick.numberOfTapsRequired = 2
        doubleClick.allowedTouchTypes = [UITouch.TouchType.indirectPointer.rawValue as NSNumber]
        for recognizer in [tap, click, doubleClick] {
            recognizer.delegate = self
            tableView.addGestureRecognizer(recognizer)
        }

        NSLayoutConstraint.activate([
            tableView.topAnchor.constraint(equalTo: separatorView.bottomAnchor, constant: 4),
            tableView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            tableView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            tableView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -8),
        ])
    }

    private func setupPromptViews() {
        setupPromptHeader()
        setupNameField()
        setupPromptTextView()

        promptHeightConstraint = promptTextView.heightAnchor.constraint(equalToConstant: 60)

        nameFieldConstraints = [
            nameLabel.topAnchor.constraint(equalTo: promptHeader.bottomAnchor, constant: 12),
            nameLabel.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),

            nameField.topAnchor.constraint(equalTo: nameLabel.bottomAnchor, constant: 4),
            nameField.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            nameField.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
            nameField.heightAnchor.constraint(equalToConstant: 24),

            slugPreview.topAnchor.constraint(equalTo: nameField.bottomAnchor, constant: 4),
            slugPreview.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            slugPreview.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
        ]

        let top = promptHeader.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 16)
        promptHeaderTopConstraint = top
        NSLayoutConstraint.activate([
            top,
            promptHeader.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            promptHeader.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),

            promptTextView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            promptTextView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
            promptHeightConstraint,
            promptTextView.heightAnchor.constraint(lessThanOrEqualToConstant: 120),

            promptHint.topAnchor.constraint(equalTo: promptTextView.bottomAnchor, constant: 12),
            promptHint.centerXAnchor.constraint(equalTo: contentView.centerXAnchor),
        ])
    }

    private func setupPromptHeader() {
        promptHeaderIcon.contentMode = .center
        promptHeaderIcon.preferredSymbolConfiguration = UIImage.SymbolConfiguration(pointSize: 13)
        promptHeaderIcon.translatesAutoresizingMaskIntoConstraints = false
        promptHeaderIcon.setContentHuggingPriority(.required, for: .horizontal)
        NSLayoutConstraint.activate([
            promptHeaderIcon.widthAnchor.constraint(equalToConstant: 18),
            promptHeaderIcon.heightAnchor.constraint(equalToConstant: 18),
        ])

        promptHeaderLabel.font = .boldSystemFont(ofSize: 16)
        promptHeaderLabel.textColor = .labelColor

        promptHeader.axis = .horizontal
        promptHeader.spacing = 8
        promptHeader.alignment = .center
        promptHeader.addArrangedSubview(promptHeaderIcon)
        promptHeader.addArrangedSubview(promptHeaderLabel)
        promptHeaderLabel.setContentHuggingPriority(.defaultHigh, for: .horizontal)
        promptHeaderLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let spacer = UIView()
        spacer.setContentHuggingPriority(.init(1), for: .horizontal)
        promptHeader.addArrangedSubview(spacer)
        promptHeader.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(promptHeader)
    }

    /// "Location <computer> ⌃⇥" across the top of both steps (MESH-FOUNDATION): a menu of every
    /// computer, which ⌃Tab steps through from a keyboard, over a line that says why nothing can
    /// start there or where the item goes instead.
    private func setupLocationRow() {
        let label = UILabel()
        label.text = "Location"
        label.font = .systemFont(ofSize: 12, weight: .medium)
        label.textColor = .secondaryLabelColor
        label.setContentHuggingPriority(.required, for: .horizontal)
        label.setContentCompressionResistancePriority(.required, for: .horizontal)
        locationButton.showsMenuAsPrimaryAction = true
        locationButton.changesSelectionAsPrimaryAction = true
        locationButton.titleLabel?.font = .systemFont(ofSize: 13, weight: .medium)
        locationButton.titleLabel?.lineBreakMode = .byTruncatingTail
        locationButton.accessibilityIdentifier = "command-palette-location"
        locationButton.setContentHuggingPriority(.required, for: .horizontal)
        locationButton.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let key = UILabel()
        key.text = "\u{2303}\u{21E5}"
        key.font = .systemFont(ofSize: 11)
        key.textColor = .tertiaryLabelColor
        locationRow.axis = .horizontal
        locationRow.spacing = 8
        locationRow.alignment = .center
        for view in [label, locationButton, key] { locationRow.addArrangedSubview(view) }
        locationRow.isHidden = true
        locationNote.font = .systemFont(ofSize: 12)
        locationNote.textColor = .secondaryLabelColor
        locationNote.isHidden = true
        for view in [locationRow, locationNote] {
            view.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview(view)
        }
        NSLayoutConstraint.activate([
            locationRow.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 12),
            locationRow.heightAnchor.constraint(equalToConstant: 22),
            locationRow.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            locationRow.trailingAnchor.constraint(lessThanOrEqualTo: contentView.trailingAnchor, constant: -16),
            locationNote.topAnchor.constraint(equalTo: locationRow.bottomAnchor, constant: 4),
            locationNote.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            locationNote.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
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
        locationNote.text = note
        if let shown {
            locationButton.menu = UIMenu(children: shown.options.map { option in
                let action = UIAction(title: shown.title(of: option), state: option.id == shown.selectedId ? .on : .off) {
                    [weak self] _ in
                    self?.location?.select(option.id)
                }
                if !option.isEnabled { action.attributes = .disabled }
                return action
            })
            locationButton.setTitle(shown.options.first { $0.id == shown.selectedId }?.name ?? "Choose", for: .normal)
        }
        refreshRole()
        let height = locationHeight
        guard height != before else { return }
        for constraint in [searchTopConstraint, promptHeaderTopConstraint] { constraint?.constant = 16 + height }
        resizePanel()
    }

    /// The room the Location takes above the rest.
    private var locationHeight: CGFloat {
        locationRow.isHidden ? 0 : locationNote.isHidden ? 28 : 50
    }

    /// Whether `item` can't start now because the Location's computer can't be used. The palette
    /// stays open, with the reason under the Location, for the person to choose another.
    private func isBlocked(_ item: CommandPaletteItem) -> Bool {
        guard item.startsAtLocation, location?.blockedReason != nil else { return false }
        refreshLocation()
        return true
    }

    @objc private func nextLocationPressed() {
        location?.cycle(by: 1)
    }

    @objc private func previousLocationPressed() {
        location?.cycle(by: -1)
    }

    private func setupNameField() {
        nameLabel.text = "Name"
        nameLabel.font = .systemFont(ofSize: 12, weight: .medium)
        nameLabel.textColor = .secondaryLabelColor
        nameLabel.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(nameLabel)

        nameField.placeholder = "e.g., fix-auth-bug"
        nameField.borderStyle = .roundedRect
        nameField.font = .systemFont(ofSize: 14)
        nameField.textColor = .labelColor
        nameField.autocorrectionType = .no
        nameField.autocapitalizationType = .none
        nameField.spellCheckingType = .no
        nameField.smartQuotesType = .no
        nameField.smartDashesType = .no
        nameField.delegate = self
        nameField.addTarget(self, action: #selector(textFieldDidChange(_:)), for: .editingChanged)
        nameField.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(nameField)

        slugPreview.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        slugPreview.textColor = .tertiaryLabelColor
        slugPreview.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(slugPreview)
    }

    private func setupPromptTextView() {
        promptTextView.isEditable = true
        promptTextView.font = .systemFont(ofSize: 16)
        promptTextView.textColor = .labelColor
        promptTextView.backgroundColor = .textBackgroundColor
        promptTextView.textContainer.widthTracksTextView = true
        promptTextView.textContainer.lineFragmentPadding = 8
        promptTextView.textContainerInset = UIEdgeInsets(top: 6, left: 0, bottom: 6, right: 0)
        promptTextView.delegate = self
        promptTextView.smartQuotesType = .no
        promptTextView.smartDashesType = .no
        promptTextView.smartInsertDeleteType = .no
        promptTextView.autocorrectionType = .no
        promptTextView.autocapitalizationType = .none
        promptTextView.alwaysBounceHorizontal = false
        promptTextView.layer.borderWidth = 1
        promptTextView.translatesAutoresizingMaskIntoConstraints = false
        promptTextView.onSubmit = { [weak self] in self?.submitPrompt() }
        contentView.addSubview(promptTextView)
        updatePromptBorderColor()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: Self, _) in
            self.updatePromptBorderColor()
        }

        promptPlaceholder.font = promptTextView.font
        promptPlaceholder.textColor = .placeholderTextColor
        promptPlaceholder.translatesAutoresizingMaskIntoConstraints = false
        promptPlaceholder.isUserInteractionEnabled = false
        promptTextView.addSubview(promptPlaceholder)
        NSLayoutConstraint.activate([
            promptPlaceholder.topAnchor.constraint(equalTo: promptTextView.topAnchor, constant: 6),
            promptPlaceholder.leadingAnchor.constraint(equalTo: promptTextView.leadingAnchor, constant: 8),
            promptPlaceholder.widthAnchor.constraint(lessThanOrEqualTo: promptTextView.widthAnchor, constant: -16),
        ])

        promptHint.text = "Enter to submit \u{00B7} Shift+Enter for newline"
        promptHint.font = .systemFont(ofSize: 12)
        promptHint.textColor = .secondaryLabelColor
        promptHint.textAlignment = .center
        promptHint.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(promptHint)
    }

    /// The bezel border AppKit draws around the prompt's scroll view.
    private func updatePromptBorderColor() {
        promptTextView.layer.borderColor = NSColor.separatorColor.resolvedColor(with: traitCollection).cgColor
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

        searchField.text = ""
        searchField.isHidden = false
        separatorView.isHidden = false
        tableView.isHidden = false

        promptHeader.isHidden = true
        promptTextView.isHidden = true
        promptHint.isHidden = true
        nameLabel.isHidden = true
        nameField.isHidden = true
        slugPreview.isHidden = true
        roleView?.view.isHidden = true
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
    /// in the meantime (e.g. `show(initialItem:)` selects an item right after loading).
    private func focusSearchFieldIfSelecting() {
        guard case .selection = phase, view.window != nil else { return }
        searchField.becomeFirstResponder()
    }

    /// Setup for the prompt step: hide selection UI, show the item header,
    /// and reset drafts when switching to a different item.
    private func prepareItemPhase(item: CommandPaletteItem) {
        searchField.isHidden = true
        separatorView.isHidden = true
        tableView.isHidden = true

        let img = NSImage(systemSymbolName: item.icon, accessibilityDescription: item.displayName)
        promptHeaderIcon.image = img
        promptHeaderIcon.tintColor = .labelColor
        promptHeaderLabel.text = item.displayName
        promptHeader.isHidden = false

        if draftItemID != item.id {
            promptTextView.text = ""
            nameField.text = ""
            draftItemID = item.id
            startRole(for: item)
        }
        promptPlaceholder.text = item.promptPlaceholder
        updatePromptPlaceholder()
    }

    /// Moves focus synchronously when the panel is on screen, so keystrokes queued behind the
    /// Enter that triggered a transition go to the new field rather than the previous one.
    private func focus(_ responder: UIResponder) {
        if view.window != nil {
            responder.becomeFirstResponder()
        } else {
            DispatchQueue.main.async {
                responder.becomeFirstResponder()
            }
        }
    }

    private func showPromptPhase(item: CommandPaletteItem) {
        phase = .prompt(item)
        prepareItemPhase(item: item)

        let showName = item.showsNameField
        if showName { nameLabel.text = item.subtitle }
        nameLabel.isHidden = !showName
        nameField.isHidden = !showName
        slugPreview.isHidden = !showName
        nameField.placeholder = "e.g., fix-auth-bug"
        slugPreview.text = ""

        // Swap the dynamic top constraint for the prompt
        promptScrollTopConstraint?.isActive = false
        if showName {
            NSLayoutConstraint.activate(nameFieldConstraints)
            promptScrollTopConstraint = promptTextView.topAnchor.constraint(
                equalTo: slugPreview.bottomAnchor, constant: 12)
        } else {
            NSLayoutConstraint.deactivate(nameFieldConstraints)
            promptScrollTopConstraint = promptTextView.topAnchor.constraint(
                equalTo: promptHeader.bottomAnchor, constant: 16)
        }
        promptScrollTopConstraint?.isActive = true
        roleView?.view.isHidden = false

        let showPrompt = item.showsPromptField

        promptTextView.isHidden = !showPrompt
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
        promptPanelHeight = panelHeight
        refreshLocation()
        refreshRole()
        resizePanel()
    }

    private func resizePanelHeight(to height: CGFloat, animate: Bool = true) {
        (parent as? CommandPalettePanel)?.setPanelHeight(height, animate: animate)
    }

    private func resizePanel(animate: Bool = true) {
        guard case .selection = phase else {
            resizePanelHeight(to: promptStepHeight + locationHeight, animate: animate)
            return
        }
        let height = Self.selectionPanelHeight(rowCount: filteredItems.count, locationHeight: locationHeight)
        resizePanelHeight(to: height, animate: animate)
    }

    /// The Location, the search header, one 44pt row per result (at least one), and the bottom padding,
    /// capped at the panel's full height.
    static func selectionPanelHeight(rowCount: Int, locationHeight: CGFloat = 0) -> CGFloat {
        let headerHeight: CGFloat = 57 + locationHeight
        let rowsHeight = CGFloat(max(rowCount, 1)) * 44
        let bottomPadding: CGFloat = 8
        return min(headerHeight + rowsHeight + bottomPadding, CommandPalettePanel.maxPanelHeight)
    }

    // MARK: - Filtering

    private func filterItems(query: String) {
        filteredItems = Self.filter(availableItems, query: query)
        selectedIndex = filteredItems.isEmpty ? -1 : 0
        tableView.reloadData()
        updateHighlight()
        resizePanel()
    }

    /// The Mac palette's ranking: name prefix, then name substring, then any searchable text,
    /// then (files only) an in-order subsequence; files are capped.
    static func filter(_ items: [CommandPaletteItem], query: String) -> [CommandPaletteItem] {
        let q = query.lowercased().trimmingCharacters(in: .whitespaces)
        if q.isEmpty {
            return items.filter { !$0.isQueryOnly }
        }
        let scored =
            items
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
        return scored.filter { item in
            guard item.isQueryOnly else { return true }
            fileCount += 1
            return fileCount <= maxFileResults
        }
    }

    private static let maxFileResults = 30

    // MARK: - Highlight

    private func updateHighlight() {
        for indexPath in tableView.indexPathsForVisibleRows ?? [] {
            guard let cellView = tableView.cellForRow(at: indexPath) as? CommandPaletteRowView else { continue }
            cellView.setHighlighted(indexPath.row == selectedIndex)
        }
        refreshLocation()
    }

    private func scrollSelectedRowToVisible() {
        guard selectedIndex >= 0, selectedIndex < filteredItems.count else { return }
        tableView.scrollToRow(at: IndexPath(row: selectedIndex, section: 0), at: .none, animated: false)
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
        return true
    }

    /// A picked agent's own role, or none for an item that takes no role.
    private func startRole(for item: CommandPaletteItem) {
        roleReading?.cancel()
        role?.onChange = nil
        roleView?.willMove(toParent: nil)
        roleView?.view.removeFromSuperview()
        roleView?.removeFromParent()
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
        let host = UIHostingController(rootView: AnyView(content))
        host.sizingOptions = []
        host.view.backgroundColor = .clear
        host.view.translatesAutoresizingMaskIntoConstraints = false
        addChild(host)
        contentView.addSubview(host.view)
        let height = host.view.heightAnchor.constraint(equalToConstant: 0)
        roleHeightConstraint = height
        NSLayoutConstraint.activate([
            height,
            host.view.topAnchor.constraint(equalTo: promptHeader.bottomAnchor, constant: 12),
            host.view.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 16),
            host.view.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -16),
        ])
        host.didMove(toParent: self)
        roleView = host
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
        roleView?.view.isHidden = role?.roles == nil
        let waits = awaitsApproval
        let returns = !waits && promptTextView.isHidden
        promptTextView.isHidden = waits
        promptHint.isHidden = waits
        // Its keys (Esc, the Location's) still reach the palette.
        if waits, promptTextView.isFirstResponder { becomeFirstResponder() }
        if returns { focus(promptTextView) }
        promptScrollTopConstraint?.constant = 16 + roleRoom
        resizePanel(animate: false)
    }

    /// The room the role takes between the item's header and its prompt.
    private var roleRoom: CGFloat { role?.roles == nil ? 0 : roleHeight + 12 }

    /// The prompt step's height below the Location.
    private var promptStepHeight: CGFloat {
        guard awaitsApproval else { return promptPanelHeight + (currentItem?.showsPromptField == true ? roleRoom : 0) }
        return 16 + 22 + 12 + roleHeight + 16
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
        let prompt = promptTextView.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let promptOrNil = prompt.isEmpty ? nil : prompt

        let result: CommandPaletteResult
        switch item {
        case .builtIn(let v):
            if v.createsWorktree {
                let name = (nameField.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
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

    private func row(at recognizer: UIGestureRecognizer) -> Int? {
        let point = recognizer.location(in: tableView)
        guard let indexPath = tableView.indexPathForRow(at: point), indexPath.row < filteredItems.count else {
            return nil
        }
        return indexPath.row
    }

    @objc private func rowTapped(_ recognizer: UITapGestureRecognizer) {
        guard let row = row(at: recognizer) else { return }
        selectedIndex = row
        updateHighlight()
        selectCurrentItem()
    }

    @objc private func rowClicked(_ recognizer: UITapGestureRecognizer) {
        guard let row = row(at: recognizer) else { return }
        selectedIndex = row
        updateHighlight()
    }

    @objc private func rowDoubleClicked(_ recognizer: UITapGestureRecognizer) {
        guard let row = row(at: recognizer) else { return }
        selectedIndex = row
        updateHighlight()
        selectCurrentItem()
    }

    // MARK: - Keys

    override var canBecomeFirstResponder: Bool { true }

    override var keyCommands: [UIKeyCommand]? {
        var commands = [Self.command(UIKeyCommand.inputEscape, #selector(escapePressed))]
        if case .selection = phase, searchField.isFirstResponder {
            commands.append(Self.command(UIKeyCommand.inputUpArrow, #selector(moveUpPressed)))
            commands.append(Self.command(UIKeyCommand.inputDownArrow, #selector(moveDownPressed)))
        }
        if nameField.isFirstResponder {
            commands.append(Self.command("\t", #selector(nameFieldTabPressed)))
        }
        if !locationRow.isHidden {
            for (flags, action) in [
                (UIKeyModifierFlags.control, #selector(nextLocationPressed)),
                (UIKeyModifierFlags([.control, .shift]), #selector(previousLocationPressed)),
            ] {
                let command = UIKeyCommand(input: "\t", modifierFlags: flags, action: action)
                command.wantsPriorityOverSystemBehavior = true
                commands.append(command)
            }
        }
        return commands
    }

    /// The palette's keys come before the text field's own handling of them.
    private static func command(_ input: String, _ action: Selector) -> UIKeyCommand {
        let command = UIKeyCommand(input: input, modifierFlags: [], action: action)
        command.wantsPriorityOverSystemBehavior = true
        return command
    }

    @objc private func escapePressed() {
        handleEscape()
    }

    @objc private func moveUpPressed() {
        if selectedIndex > 0 {
            selectedIndex -= 1
            updateHighlight()
            scrollSelectedRowToVisible()
        }
    }

    @objc private func moveDownPressed() {
        if selectedIndex < filteredItems.count - 1 {
            selectedIndex += 1
            updateHighlight()
            scrollSelectedRowToVisible()
        }
    }

    @objc private func nameFieldTabPressed() {
        if case .prompt(let item) = phase, item.showsPromptField {
            promptTextView.becomeFirstResponder()
        }
    }

    // MARK: - UITextFieldDelegate

    @objc private func textFieldDidChange(_ field: UITextField) {
        if field === searchField {
            filterItems(query: field.text ?? "")
        } else if field === nameField {
            updateSlugPreview()
        }
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField === searchField {
            selectCurrentItem()
        } else if textField === nameField {
            if case .prompt(let item) = phase, !item.showsPromptField {
                submitPrompt()
            } else {
                promptTextView.becomeFirstResponder()
            }
        }
        return false
    }

    // MARK: - UITextViewDelegate

    func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        // The on-screen keyboard's return submits, like Enter; Shift+Enter arrives as a newline
        // the text view inserts itself.
        guard textView === promptTextView, text == "\n", !promptTextView.isInsertingNewline else { return true }
        submitPrompt()
        return false
    }

    func textViewDidChange(_ textView: UITextView) {
        guard textView === promptTextView else { return }
        updatePromptPlaceholder()
        adjustPromptHeight()
    }

    private func updatePromptPlaceholder() {
        promptPlaceholder.isHidden = !promptTextView.text.isEmpty
    }

    private func updateSlugPreview() {
        let raw = nameField.text ?? ""
        let slug = WorktreeNameNormalizer.normalize(raw)
        slugPreview.text = slug.isEmpty ? "" : "pu/\(slug)"
    }

    private func adjustPromptHeight() {
        let width = promptTextView.bounds.width
        guard width > 0 else { return }
        // `sizeThatFits` includes the vertical insets the Mac adds to the used rect.
        let fitted = promptTextView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let newHeight = min(max(fitted + 4, 60), 120)
        promptHeightConstraint.constant = newHeight

        let panelHeight: CGFloat = 16 + 22 + 16 + newHeight + 12 + 16 + 16
        promptPanelHeight = panelHeight
        resizePanel(animate: false)
    }
}

// MARK: - UITableViewDataSource & Delegate

extension CommandPaletteViewController: UITableViewDataSource, UITableViewDelegate {

    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        filteredItems.count
    }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let item = filteredItems[indexPath.row]
        let cellView =
            tableView.dequeueReusableCell(
                withIdentifier: CommandPaletteRowView.identifier, for: indexPath
            ) as? CommandPaletteRowView
            ?? CommandPaletteRowView()
        cellView.configure(with: item, isHighlighted: indexPath.row == selectedIndex)
        return cellView
    }
}

// MARK: - UIGestureRecognizerDelegate

extension CommandPaletteViewController: UIGestureRecognizerDelegate {
    /// A double-click's first click highlights its row, as the Mac's does.
    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        true
    }
}

// MARK: - CommandPalettePromptTextView

/// The prompt field. A hardware Enter submits and Shift+Enter or Option+Enter inserts a
/// newline, as the Mac prompt's `insertNewline` handling does.
final class CommandPalettePromptTextView: UITextView {
    var onSubmit: (() -> Void)?
    /// Set while the view inserts a newline itself, so the delegate lets it through.
    private(set) var isInsertingNewline = false

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard markedTextRange == nil,
            let key = presses.first(where: { $0.key != nil })?.key,
            key.keyCode == .keyboardReturnOrEnter || key.keyCode == .keypadEnter
        else {
            super.pressesBegan(presses, with: event)
            return
        }
        if key.modifierFlags.contains(.shift) || key.modifierFlags.contains(.alternate) {
            isInsertingNewline = true
            insertText("\n")
            isInsertingNewline = false
        } else {
            onSubmit?()
        }
    }
}
#endif
