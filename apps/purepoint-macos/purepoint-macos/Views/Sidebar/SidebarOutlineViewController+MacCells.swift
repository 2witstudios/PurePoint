#if os(macOS)
import AppKit

final class SidebarMacRowView: NSTableRowView {
    var isHovered = false {
        didSet { if oldValue != isHovered { needsDisplay = true } }
    }

    override var isSelected: Bool {
        didSet {
            cell?.isRowSelected = isSelected
            needsDisplay = true
        }
    }

    var cell: SidebarMacCell? { subviews.lazy.compactMap { $0 as? SidebarMacCell }.first }

    override func drawBackground(in dirtyRect: NSRect) {
        guard isSelected || isHovered else { return }
        isSelected ? Theme.sidebarDestinationSelection.setFill() : Theme.sidebarHover.setFill()
        backgroundPath.fill()
        if isSelected && isEmphasized {
            NSColor.keyboardFocusIndicatorColor.setStroke()
            backgroundPath.stroke()
        }
    }

    private var backgroundPath: NSBezierPath {
        NSBezierPath(
            roundedRect: bounds.insetBy(dx: SidebarRowLayout.inset, dy: 0.5),
            xRadius: SidebarRowLayout.radius, yRadius: SidebarRowLayout.radius)
    }
}

final class SidebarMacCell: NSTableCellView {
    private let stack = NSStackView()
    private let guide = NSBox()
    private var kindIcon: NSView?
    private var disclosure: NSButton?
    private var chevron: NSImageView?
    private var addButton: NSButton?
    private var arc: SidebarMacArcView?
    private var isRowHovered = false
    var isRowSelected = false { didSet { updateControls() } }
    var onToggle: (() -> Void)?
    var onAdd: (() -> Void)?

    init() {
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.cell)
        stack.orientation = .horizontal
        stack.spacing = SidebarRowLayout.spacing
        stack.alignment = .centerY
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        guide.boxType = .custom
        guide.borderWidth = 0
        guide.fillColor = .separatorColor
        guide.translatesAutoresizingMaskIntoConstraints = false
        addSubview(guide, positioned: .below, relativeTo: stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            guide.widthAnchor.constraint(equalToConstant: 1),
            guide.leadingAnchor.constraint(equalTo: leadingAnchor, constant: -3),
            guide.topAnchor.constraint(equalTo: topAnchor),
            guide.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("Sidebar cells are built in code")
    }

    func setVisible(_ visible: Bool, hovered: Bool) {
        isRowHovered = hovered
        updateControls()
        arc?.isRowVisible = visible
    }

    func configure(
        _ row: SidebarRowPresentation, canDisclose: Bool, expanded: Bool, animateDisclosure: Bool,
        machineColor: NSColor?, additionalActions: [NSAccessibilityCustomAction], isWorkspace: Bool,
        compact: Bool = false, showGuide: Bool = false
    ) {
        guide.isHidden = !showGuide
        let oldChevronTransform = chevron?.layer?.affineTransform()
        // The stack retains Add even when it detaches the hidden button.
        if let addButton { stack.removeView(addButton) }
        stack.arrangedSubviews.forEach { stack.removeView($0) }
        kindIcon = nil
        disclosure = nil
        chevron = nil
        addButton = nil
        arc = nil

        if let glyph = row.glyph {
            let slot = makeSlot(glyph, machineColor: machineColor)
            kindIcon?.alphaValue = row.glyphIsDimmed ? 0.35 : 1
            if canDisclose {
                let button = NSButton()
                button.setButtonType(.momentaryPushIn)
                button.isBordered = false
                button.title = ""
                button.setAccessibilityLabel(expanded ? "Collapse" : "Expand")
                button.target = self
                button.action = #selector(toggle)
                place(button, in: slot)

                let icon = makeIcon("chevron.right", description: nil, size: 9, color: Theme.sidebarIcon)
                icon.wantsLayer = true
                place(icon, in: button)
                let rotation = CGAffineTransform(rotationAngle: expanded ? -.pi / 2 : 0)
                icon.layer?.setAffineTransform(rotation)
                if animateDisclosure, let oldChevronTransform, oldChevronTransform != rotation,
                    !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
                    let animation = CABasicAnimation(keyPath: "transform")
                    animation.fromValue = NSValue(caTransform3D: CATransform3DMakeAffineTransform(oldChevronTransform))
                    animation.duration = 0.14
                    icon.layer?.add(animation, forKey: "disclosure")
                }
                chevron = icon
                disclosure = button
            }
            stack.addArrangedSubview(slot)
        }

        let name = NSTextField(labelWithString: row.title)
        name.font = .systemFont(ofSize: row.nameSize, weight: row.nameIsMedium ? .medium : .regular)
        name.textColor = row.nameTone.color
        name.lineBreakMode = .byTruncatingTail
        name.maximumNumberOfLines = 1
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        if isWorkspace { name.identifier = SidebarOutlineViewController.workspaceNameLabelId }
        stack.addArrangedSubview(name)

        let spacer = NSView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        spacer.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        stack.addArrangedSubview(spacer)
        if let warning = row.warning {
            let icon = makeIcon("exclamationmark.triangle.fill", description: warning, size: 10, color: .systemOrange)
            stack.addArrangedSubview(icon)
        }
        for count in compact ? [] : row.counts {
            let icon = makeIcon(count.symbol, description: count.label, size: 9, color: Theme.sidebarIcon)
            let group = NSStackView(views: [icon, makeNote(.init(text: String(count.value), tone: .quiet))])
            group.spacing = 2
            stack.addArrangedSubview(group)
        }
        for note in compact ? [] : row.notes {
            let label = makeNote(note)
            if machineColor != nil && note.tone == .quiet {
                label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            }
            stack.addArrangedSubview(label)
        }
        if !compact && row.unreadCount > 0 {
            let badge = SidebarMacBadge(count: row.unreadCount)
            stack.addArrangedSubview(badge)
        }
        if !compact, let location = row.badge {
            // Read as part of the row's label, which names the location.
            let icon = makeIcon(location.symbol, description: nil, size: 9, color: Theme.sidebarIcon)
            let group = NSStackView(views: [icon, makeNote(.init(text: location.text, tone: .quiet))])
            group.spacing = 3
            group.setAccessibilityElement(false)
            stack.addArrangedSubview(group)
        }
        // An unreachable computer's rows stay, greyed, with their last-known state.
        stack.alphaValue = row.isDimmed ? 0.5 : 1
        if onAdd != nil {
            let button = makeButton("plus", description: "Add", size: 11)
            button.target = self
            button.action = #selector(add)
            button.widthAnchor.constraint(equalToConstant: 20).isActive = true
            button.heightAnchor.constraint(equalToConstant: 20).isActive = true
            stack.addArrangedSubview(button)
            addButton = button
        }

        var actions = additionalActions
        if canDisclose {
            actions.append(NSAccessibilityCustomAction(name: expanded ? "Collapse" : "Expand") { [weak self] in
                guard let toggle = self?.onToggle else { return false }
                toggle()
                return true
            })
        }
        if onAdd != nil {
            actions.append(
                NSAccessibilityCustomAction(name: "Add") { [weak self] in
                    guard let onAdd = self?.onAdd else { return false }
                    onAdd()
                    return true
                })
        }
        toolTip = row.tooltip
        setAccessibilityLabel(row.accessibilityLabel)
        setAccessibilityCustomActions(actions)
        updateControls()
    }

    private func updateControls() {
        let showDisclosure = disclosure != nil && isRowHovered
        disclosure?.isHidden = !showDisclosure
        kindIcon?.isHidden = showDisclosure
        addButton?.isHidden = !isRowHovered && !isRowSelected
    }

    @objc private func toggle() { onToggle?() }
    @objc private func add() { onAdd?() }

    private func makeSlot(_ glyph: SidebarGlyph, machineColor: NSColor?) -> NSView {
        let slot = NSView()
        slot.translatesAutoresizingMaskIntoConstraints = false
        slot.widthAnchor.constraint(equalToConstant: SidebarRowLayout.slotWidth).isActive = true
        slot.heightAnchor.constraint(equalToConstant: PurePointTheme.sidebarRowHeight).isActive = true
        let content: NSView
        if let symbol = glyph.symbol {
            let icon = makeIcon(symbol, description: nil, size: glyph.pointSize, color: glyph.tone.color)
            if let machineColor {
                let badge = SidebarMacMachineBadge(color: machineColor)
                badge.translatesAutoresizingMaskIntoConstraints = false
                icon.addSubview(badge)
                NSLayoutConstraint.activate([
                    badge.widthAnchor.constraint(equalToConstant: 8),
                    badge.heightAnchor.constraint(equalToConstant: 8),
                    badge.trailingAnchor.constraint(equalTo: icon.trailingAnchor, constant: 2),
                    badge.bottomAnchor.constraint(equalTo: icon.bottomAnchor, constant: 2),
                ])
            }
            content = icon
        } else {
            let working = SidebarMacArcView(frame: CGRect(x: 0, y: 0, width: 16, height: 16))
            working.widthAnchor.constraint(equalToConstant: 16).isActive = true
            working.heightAnchor.constraint(equalToConstant: 16).isActive = true
            arc = working
            content = working
        }
        place(content, in: slot)
        kindIcon = content
        return slot
    }

    private func place(_ view: NSView, in slot: NSView) {
        view.translatesAutoresizingMaskIntoConstraints = false
        slot.addSubview(view)
        NSLayoutConstraint.activate([
            view.centerXAnchor.constraint(equalTo: slot.centerXAnchor),
            view.centerYAnchor.constraint(equalTo: slot.centerYAnchor),
        ])
        if let button = view as? NSButton {
            NSLayoutConstraint.activate([
                button.widthAnchor.constraint(equalTo: slot.widthAnchor),
                button.heightAnchor.constraint(equalTo: slot.heightAnchor),
            ])
        }
    }

    private func makeButton(_ symbol: String, description: String, size: CGFloat) -> NSButton {
        let button = NSButton()
        button.setButtonType(.momentaryPushIn)
        button.isBordered = false
        button.wantsLayer = true
        button.translatesAutoresizingMaskIntoConstraints = false
        button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: description)?
            .withSymbolConfiguration(.init(pointSize: size, weight: .medium))
        button.contentTintColor = Theme.sidebarSecondaryText
        return button
    }

    private func makeIcon(_ symbol: String, description: String?, size: CGFloat, color: NSColor) -> NSImageView {
        let icon = SidebarMacSymbolView()
        icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: description)
        icon.symbolConfiguration = .init(pointSize: size, weight: .regular)
        icon.contentTintColor = color
        icon.setContentCompressionResistancePriority(.required, for: .horizontal)
        return icon
    }

    private func makeNote(_ note: SidebarRowPresentation.Note) -> NSTextField {
        let label = NSTextField(labelWithString: note.text)
        label.font = .monospacedDigitSystemFont(ofSize: 11, weight: note.tone == .quiet ? .regular : .medium)
        label.textColor = note.tone.textColor
        label.lineBreakMode = .byTruncatingTail
        label.setContentCompressionResistancePriority(.required, for: .horizontal)
        return label
    }
}

private final class SidebarMacSymbolView: NSImageView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

private final class SidebarMacBadge: NSTextField {
    init(count: Int) {
        super.init(frame: .zero)
        isEditable = false
        isSelectable = false
        isBordered = false
        drawsBackground = false
        alignment = .center
        font = .monospacedDigitSystemFont(ofSize: 11, weight: .medium)
        stringValue = String(count)
        textColor = Theme.sidebarText
        identifier = NSUserInterfaceItemIdentifier("channelUnreadCount")
        setAccessibilityLabel("\(count) unread channel messages")
        translatesAutoresizingMaskIntoConstraints = false
        widthAnchor.constraint(equalToConstant: intrinsicContentSize.width + 10).isActive = true
        heightAnchor.constraint(equalToConstant: 16).isActive = true
        setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError("Sidebar badges are built in code") }

    override func draw(_ dirtyRect: NSRect) {
        Theme.sidebarChip.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 8, yRadius: 8).fill()
        super.draw(dirtyRect)
    }
}

private final class SidebarMacMachineBadge: NSView {
    let color: NSColor

    init(color: NSColor) {
        self.color = color
        super.init(frame: .zero)
    }

    required init?(coder: NSCoder) { fatalError("Sidebar badges are built in code") }

    override func draw(_ dirtyRect: NSRect) {
        Theme.sidebarBackground.setFill()
        NSBezierPath(ovalIn: bounds).fill()
        color.setFill()
        NSBezierPath(ovalIn: bounds.insetBy(dx: 1, dy: 1)).fill()
    }
}

private final class SidebarMacArcView: NSView {
    private var arc: SidebarWorkingArc?
    var isRowVisible = false { didSet { updateArc() } }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        if let layer { arc = SidebarWorkingArc(in: layer) }
        NSWorkspace.shared.notificationCenter.addObserver(
            self, selector: #selector(updateArc), name: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil)
    }

    required init?(coder: NSCoder) { fatalError("Sidebar glyphs are built in code") }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateArc()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateArc()
    }

    @objc private func updateArc() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            arc?.update(
                color: Theme.pointGuardAccent.cgColor,
                animating: isRowVisible && window != nil && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        }
    }
}
#endif
