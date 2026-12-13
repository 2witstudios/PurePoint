#if os(iOS)
import UIKit

final class SidebarRowCell: UICollectionViewCell {
    /// The row's frame within the cell: what the selection fills and context menus lift.
    let rowView = UIView()
    let disclosureButton = UIButton(type: .custom)
    let chevron = SidebarRowContent.icon("chevron.right", size: 9, color: Theme.sidebarIcon)
    private let stack = UIStackView()
    private let guide = UIView()
    private var indentConstraint: NSLayoutConstraint!
    private let toolTipInteraction = UIToolTipInteraction()

    /// The workspace row's name, the label inline rename edits.
    weak var nameLabel: UILabel?
    private(set) weak var renameField: SidebarRenameField?
    var isRenaming: Bool { renameField != nil }

    var onToggleExpansion: (() -> Void)?
    private weak var arc: SidebarUIKitArcView?
    private var key: String?
    private var expanded = false
    private(set) var canDisclose = false

    var isRowVisible = false { didSet { arc?.isRowVisible = isRowVisible } }
    var isEmphasized = false { didSet { updateSelectionBackground() } }
    var isHovered = false { didSet { updateSelectionBackground() } }

    override var isSelected: Bool { didSet { updateSelectionBackground() } }
    override var isHighlighted: Bool { didSet { updateSelectionBackground() } }

    var toolTip: String? {
        get { toolTipInteraction.defaultToolTip }
        set { toolTipInteraction.defaultToolTip = newValue }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        rowView.translatesAutoresizingMaskIntoConstraints = false
        rowView.layer.cornerRadius = SidebarRowLayout.radius
        contentView.addSubview(rowView)
        rowView.addInteraction(toolTipInteraction)

        disclosureButton.isPointerInteractionEnabled = true
        disclosureButton.translatesAutoresizingMaskIntoConstraints = false
        disclosureButton.addAction(UIAction { [weak self] _ in self?.onToggleExpansion?() }, for: .primaryActionTriggered)

        stack.axis = .horizontal
        stack.alignment = .center
        stack.spacing = SidebarRowLayout.spacing
        stack.translatesAutoresizingMaskIntoConstraints = false
        rowView.addSubview(stack)
        guide.backgroundColor = .separator
        guide.isUserInteractionEnabled = false
        guide.translatesAutoresizingMaskIntoConstraints = false
        rowView.insertSubview(guide, belowSubview: stack)
        indentConstraint = stack.leadingAnchor.constraint(equalTo: rowView.leadingAnchor)
        NSLayoutConstraint.activate([
            rowView.topAnchor.constraint(equalTo: contentView.topAnchor),
            rowView.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            rowView.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: SidebarRowLayout.inset),
            rowView.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -SidebarRowLayout.inset),
            indentConstraint,
            stack.trailingAnchor.constraint(equalTo: rowView.trailingAnchor, constant: -6),
            stack.centerYAnchor.constraint(equalTo: rowView.centerYAnchor),
            guide.widthAnchor.constraint(equalToConstant: 1),
            guide.leadingAnchor.constraint(equalTo: stack.leadingAnchor, constant: -4),
            guide.topAnchor.constraint(equalTo: rowView.topAnchor),
            guide.bottomAnchor.constraint(equalTo: rowView.bottomAnchor),
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: SidebarRowCell, _) in
            cell.updateSelectionBackground()
        }
        isAccessibilityElement = true
    }

    required init?(coder: NSCoder) {
        fatalError("Sidebar rows are built in code")
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        renameField?.removeFromSuperview()
        key = nil
        isRowVisible = false
        isHovered = false
        onToggleExpansion = nil
        toolTip = nil
        accessibilityLabel = nil
        accessibilityCustomActions = nil
        chevron.layer.removeAllAnimations()
    }

    func configure(
        _ row: SidebarRowPresentation, key: String, level: Int, canDisclose: Bool, expanded: Bool,
        machineColor: UIColor?, addButton: UIButton?, actions: [UIAccessibilityCustomAction], isWorkspace: Bool, compact: Bool = false
    ) {
        // A row being renamed keeps its editor during changes in selection or focus.
        guard !isRenaming else { return }
        let animate = self.key == key && self.expanded != expanded && !UIAccessibility.isReduceMotionEnabled
        self.key = key
        self.expanded = expanded
        self.canDisclose = canDisclose
        guide.isHidden = !compact || level == 0
        indentConstraint.constant = CGFloat(level) * (compact ? 7 : SidebarRowLayout.indent)
        disclosureButton.isHidden = !canDisclose
        disclosureButton.accessibilityLabel = expanded ? "Collapse" : "Expand"
        accessibilityValue = canDisclose ? (expanded ? "Expanded" : "Collapsed") : nil
        accessibilityLabel = row.accessibilityLabel
        accessibilityCustomActions = actions
        toolTip = row.tooltip

        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        disclosureButton.removeFromSuperview()
        chevron.removeFromSuperview()
        if let glyph = row.glyph {
            stack.addArrangedSubview(makeSlot(glyph, machineColor: machineColor))
        }
        let name = SidebarRowContent.label(
            row.title, font: .systemFont(ofSize: row.nameSize, weight: row.nameIsMedium ? .medium : .regular),
            color: row.nameTone.color)
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        nameLabel = isWorkspace ? name : nil
        stack.addArrangedSubview(name)

        let spacer = UIView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        spacer.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        stack.addArrangedSubview(spacer)
        if let warning = row.warning {
            let icon = SidebarRowContent.icon("exclamationmark.triangle.fill", size: 10, color: .systemOrange)
            icon.accessibilityLabel = warning
            stack.addArrangedSubview(icon)
        }
        for count in compact ? [] : row.counts {
            stack.addArrangedSubview(SidebarRowContent.countIcon(count))
        }
        for note in compact ? [] : row.notes {
            let label = SidebarRowContent.note(note)
            if machineColor != nil && note.tone == .quiet {
                label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            }
            stack.addArrangedSubview(label)
        }
        if !compact && row.unreadCount > 0 { stack.addArrangedSubview(SidebarRowContent.badge(count: row.unreadCount)) }
        if !compact, let location = row.badge {
            // Read as part of the row's label, which names the location.
            let icon = SidebarRowContent.icon(location.symbol, size: 9, color: Theme.sidebarIcon)
            let group = UIStackView(arrangedSubviews: [icon, SidebarRowContent.note(.init(text: location.text, tone: .quiet))])
            group.alignment = .center
            group.spacing = 3
            group.isAccessibilityElement = false
            stack.addArrangedSubview(group)
        }
        // An unreachable computer's rows stay, greyed, with their last-known state.
        stack.alpha = row.isDimmed ? 0.5 : 1
        if let addButton { stack.addArrangedSubview(addButton) }

        let transform = expanded ? CGAffineTransform(rotationAngle: .pi / 2) : .identity
        if animate {
            UIView.animate(withDuration: 0.14, delay: 0, options: [.beginFromCurrentState, .allowUserInteraction]) {
                self.chevron.transform = transform
            }
        } else {
            chevron.transform = transform
        }
        updateSelectionBackground()
    }

    private func makeSlot(_ glyph: SidebarGlyph, machineColor: UIColor?) -> UIView {
        let slot = UIView()
        slot.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            slot.widthAnchor.constraint(equalToConstant: SidebarRowLayout.slotWidth),
            slot.heightAnchor.constraint(equalToConstant: PurePointTheme.sidebarRowHeight),
        ])

        let showsKindWithDisclosure = canDisclose && (machineColor != nil || glyph == .project)
        if let symbol = glyph.symbol, !canDisclose || showsKindWithDisclosure {
            let icon = SidebarRowContent.icon(
                symbol, size: showsKindWithDisclosure ? 10 : glyph.pointSize, color: glyph.tone.color)
            place(icon, in: slot, offset: showsKindWithDisclosure ? 3 : 0)
            if let machineColor {
                let badge = UIView()
                badge.backgroundColor = machineColor
                badge.layer.cornerRadius = 3
                badge.translatesAutoresizingMaskIntoConstraints = false
                slot.addSubview(badge)
                NSLayoutConstraint.activate([
                    badge.widthAnchor.constraint(equalToConstant: 6),
                    badge.heightAnchor.constraint(equalToConstant: 6),
                    badge.trailingAnchor.constraint(equalTo: icon.trailingAnchor, constant: 2),
                    badge.bottomAnchor.constraint(equalTo: icon.bottomAnchor, constant: 2),
                ])
            }
        } else if glyph == .working {
            let view = SidebarUIKitArcView(frame: CGRect(x: 0, y: 0, width: 16, height: 16))
            place(view, in: slot)
            view.widthAnchor.constraint(equalToConstant: 16).isActive = true
            view.heightAnchor.constraint(equalToConstant: 16).isActive = true
            view.isRowVisible = isRowVisible
            arc = view
        }

        if canDisclose {
            chevron.preferredSymbolConfiguration = .init(pointSize: showsKindWithDisclosure ? 6 : 9, weight: .medium)
            place(chevron, in: slot, offset: showsKindWithDisclosure ? -5 : 0)
            place(disclosureButton, in: slot)
            NSLayoutConstraint.activate([
                disclosureButton.widthAnchor.constraint(equalTo: slot.widthAnchor),
                disclosureButton.heightAnchor.constraint(equalTo: slot.heightAnchor),
            ])
        }
        return slot
    }

    private func place(_ view: UIView, in slot: UIView, offset: CGFloat = 0) {
        view.translatesAutoresizingMaskIntoConstraints = false
        slot.addSubview(view)
        NSLayoutConstraint.activate([
            view.centerXAnchor.constraint(equalTo: slot.centerXAnchor, constant: offset),
            view.centerYAnchor.constraint(equalTo: slot.centerYAnchor),
        ])
    }

    private func updateSelectionBackground() {
        rowView.backgroundColor = isSelected ? Theme.sidebarDestinationSelection : (isHighlighted || isHovered ? Theme.sidebarHover : .clear)
        rowView.layer.borderWidth = isSelected && isEmphasized ? 1 : 0
        rowView.layer.borderColor = Theme.sidebarIcon.resolvedColor(with: traitCollection).cgColor
    }

    // MARK: Inline rename

    /// Swaps the name label for an editable field holding the same text, in the same place.
    func beginRenaming() -> SidebarRenameField? {
        guard let label = nameLabel, let index = stack.arrangedSubviews.firstIndex(of: label) else { return nil }
        let field = SidebarRenameField()
        field.font = label.font
        field.text = label.text
        field.textColor = .labelColor
        field.borderStyle = .none
        field.returnKeyType = .done
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.spellCheckingType = .no
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        label.isHidden = true
        stack.insertArrangedSubview(field, at: index + 1)
        renameField = field
        return field
    }

    /// Puts the label back showing `text`.
    func endRenaming(showing text: String?) {
        nameLabel?.text = text
        nameLabel?.isHidden = false
        renameField?.removeFromSuperview()
        // The label keeps the typed name until the rename reaches the state and the row rebuilds.
        updateSelectionBackground()
    }
}

/// The inline rename field: Escape cancels, as in the Mac field editor.
final class SidebarRenameField: UITextField {
    var onCancel: (() -> Void)?

    override var keyCommands: [UIKeyCommand]? {
        let escape = UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(cancelRename))
        escape.wantsPriorityOverSystemBehavior = true
        return [escape]
    }

    @objc private func cancelRename() {
        onCancel?()
    }
}

@MainActor
enum SidebarRowContent {
    static func label(_ text: String, font: UIFont, color: UIColor) -> UILabel {
        let label = UILabel()
        label.text = text
        label.font = font
        label.textColor = color
        label.lineBreakMode = .byTruncatingTail
        return label
    }

    static func icon(_ symbol: String, size: CGFloat, color: UIColor) -> UIImageView {
        let icon = UIImageView(
            image: UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: size, weight: .regular)))
        icon.tintColor = color
        icon.contentMode = .center
        icon.setContentCompressionResistancePriority(.required, for: .horizontal)
        return icon
    }

    static func badge(count: Int) -> UILabel {
        let badge = label(String(count), font: .monospacedDigitSystemFont(ofSize: 11, weight: .medium), color: Theme.sidebarText)
        badge.textAlignment = .center
        badge.backgroundColor = Theme.sidebarChip
        badge.layer.cornerRadius = 8
        badge.clipsToBounds = true
        badge.accessibilityIdentifier = "channelUnreadCount"
        badge.accessibilityLabel = "\(count) unread channel messages"
        badge.translatesAutoresizingMaskIntoConstraints = false
        badge.widthAnchor.constraint(equalToConstant: badge.intrinsicContentSize.width + 12).isActive = true
        badge.heightAnchor.constraint(equalToConstant: 16).isActive = true
        return badge
    }

    static func note(_ note: SidebarRowPresentation.Note) -> UILabel {
        let label = label(
            note.text, font: .monospacedDigitSystemFont(ofSize: 11, weight: note.tone == .quiet ? .regular : .medium),
            color: note.tone.textColor)
        label.setContentCompressionResistancePriority(.required, for: .horizontal)
        return label
    }

    static func countIcon(_ count: SidebarRowPresentation.Count) -> UIStackView {
        let icon = icon(count.symbol, size: 9, color: Theme.sidebarIcon)
        let group = UIStackView(arrangedSubviews: [icon, note(.init(text: String(count.value), tone: .quiet))])
        group.alignment = .center
        group.spacing = 2
        group.setContentCompressionResistancePriority(.required, for: .horizontal)
        return group
    }

    static func inlineAddButton(action: UIAction) -> UIButton {
        var config = UIButton.Configuration.plain()
        config.contentInsets = .zero
        config.image = UIImage(systemName: "plus")
        config.preferredSymbolConfigurationForImage = .init(pointSize: 11, weight: .regular)
        let button = UIButton(configuration: config)
        button.tintColor = Theme.sidebarSecondaryText
        button.accessibilityLabel = "Add"
        button.isPointerInteractionEnabled = true
        button.addAction(action, for: .primaryActionTriggered)
        button.translatesAutoresizingMaskIntoConstraints = false
        button.widthAnchor.constraint(equalToConstant: 20).isActive = true
        button.heightAnchor.constraint(equalToConstant: 24).isActive = true
        return button
    }
}

private final class SidebarUIKitArcView: UIView {
    private var arc: SidebarWorkingArc?
    var isRowVisible = false { didSet { updateArc() } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        arc = SidebarWorkingArc(in: layer)
        NotificationCenter.default.addObserver(
            self, selector: #selector(updateArc), name: UIAccessibility.reduceMotionStatusDidChangeNotification, object: nil)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: SidebarUIKitArcView, _) in
            view.updateArc()
        }
    }

    required init?(coder: NSCoder) { fatalError("Sidebar glyphs are built in code") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateArc()
    }

    @objc private func updateArc() {
        arc?.update(
            color: Theme.pointGuardAccent.resolvedColor(with: traitCollection).cgColor,
            animating: isRowVisible && window != nil && !UIAccessibility.isReduceMotionEnabled)
    }
}
#endif
