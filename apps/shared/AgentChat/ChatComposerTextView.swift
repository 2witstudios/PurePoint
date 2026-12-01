import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The composer's text input (CHAT-3.1): an `NSTextView` on macOS and a `UITextView` on iPad and
/// iPhone, with the same rules from `ChatComposerKeyHandling` and `ChatComposerTrigger`.
///
/// - Return sends and Shift-Return (or Option-Return) breaks the line. On iOS this applies to a
///   hardware keyboard; the on-screen keyboard's Return breaks the line, and the send button sends.
/// - While an input method is composing, keys go to the input method (no send mid-composition).
/// - `onTriggerChange` reports the `/` or `@` completion the cursor is in (or nil) after every
///   edit and cursor move. While `completionOpen`, Return/Tab, the arrows and Escape go to
///   `onCompletionKey` instead of the text.
/// - `controller` lets the host replace a trigger with the chosen row, insert text and focus.
///
/// The view grows with its text from one line up to `maxHeight`, then scrolls.
struct ChatComposerTextView {
    @Binding var text: String
    var isFocused: Bool = false
    var completionOpen: Bool = false
    var maxHeight: CGFloat = 200
    var controller: ChatComposerController? = nil
    var onSend: () -> Void
    var onTriggerChange: (ChatComposerTrigger?) -> Void = { _ in }
    var onCompletionKey: (ChatComposerKeyAction) -> Void = { _ in }
    var onFocusChange: (Bool) -> Void = { _ in }

    static let fontSize: CGFloat = 15
}

/// Edits the composer from outside: choosing a completion row, inserting text, focusing.
@MainActor
final class ChatComposerController {
    fileprivate weak var coordinator: ChatComposerTextView.Coordinator?

    init() {}

    /// Replaces `trigger`'s text with `replacement` (and a space) and puts the cursor after it.
    func apply(_ trigger: ChatComposerTrigger, replacement: String) {
        coordinator?.apply(trigger, replacement: replacement)
    }

    /// Inserts `string` at the cursor.
    func insert(_ string: String) {
        coordinator?.insert(string)
    }

    func focus() {
        coordinator?.focus()
    }
}

#if os(macOS)

extension ChatComposerTextView: NSViewRepresentable {
    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSTextView.scrollableTextView()
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        let textView = scrollView.documentView as! NSTextView
        textView.delegate = context.coordinator
        textView.isRichText = false
        textView.importsGraphics = false
        textView.allowsUndo = true
        textView.drawsBackground = false
        textView.font = .systemFont(ofSize: Self.fontSize)
        textView.textColor = .labelColor
        textView.insertionPointColor = .labelColor
        textView.textContainerInset = .zero
        textView.textContainer?.lineFragmentPadding = 0
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.string = text
        textView.setAccessibilityRole(.textArea)
        context.coordinator.textView = textView
        controller?.coordinator = context.coordinator
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        controller?.coordinator = coordinator
        guard let textView = coordinator.textView else { return }
        if textView.string != text, !textView.hasMarkedText() {
            textView.string = text
            textView.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
        }
        if isFocused, let window = textView.window, window.firstResponder !== textView {
            DispatchQueue.main.async { window.makeFirstResponder(textView) }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSScrollView, context: Context) -> CGSize? {
        guard let textView = context.coordinator.textView, let container = textView.textContainer,
            let layout = textView.layoutManager
        else { return nil }
        let width = proposal.width ?? 320
        container.containerSize = NSSize(width: width, height: .greatestFiniteMagnitude)
        layout.ensureLayout(for: container)
        let lineHeight = layout.defaultLineHeight(for: textView.font ?? .systemFont(ofSize: Self.fontSize))
        let height = max(lineHeight, layout.usedRect(for: container).height)
        return CGSize(width: width, height: min(ceil(height), maxHeight))
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: ChatComposerTextView
        weak var textView: NSTextView?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func textDidChange(_ notification: Notification) {
            guard let textView else { return }
            parent.text = textView.string
            reportTrigger()
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            reportTrigger()
        }

        func textDidBeginEditing(_ notification: Notification) { parent.onFocusChange(true) }
        func textDidEndEditing(_ notification: Notification) { parent.onFocusChange(false) }

        func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            let flags = NSApp.currentEvent?.modifierFlags ?? []
            var modifiers = ChatComposerModifiers(flags)
            let key: ChatComposerKey
            switch selector {
            case #selector(NSResponder.insertNewline(_:)): key = .returnKey
            case #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)):
                key = .returnKey
                modifiers.insert(.option)
            case #selector(NSResponder.insertTab(_:)): key = .tab
            case #selector(NSResponder.cancelOperation(_:)): key = .escape
            case #selector(NSResponder.moveUp(_:)): key = .upArrow
            case #selector(NSResponder.moveDown(_:)): key = .downArrow
            default: return false
            }
            let action = ChatComposerKeyHandling.action(
                for: key, modifiers: modifiers, hasMarkedText: textView.hasMarkedText(),
                completionOpen: parent.completionOpen)
            switch action {
            case .passThrough: return false
            case .send: parent.onSend()
            case .insertNewline: textView.insertNewlineIgnoringFieldEditor(nil)
            case .moveCompletion, .acceptCompletion, .dismissCompletion: parent.onCompletionKey(action)
            }
            return true
        }

        func apply(_ trigger: ChatComposerTrigger, replacement: String) {
            guard let textView else { return }
            let result = trigger.applying(replacement, to: textView.string)
            replace(with: result.text, cursor: result.cursor)
        }

        func insert(_ string: String) {
            guard let textView else { return }
            textView.insertText(string, replacementRange: textView.selectedRange())
        }

        func focus() {
            guard let textView else { return }
            textView.window?.makeFirstResponder(textView)
        }

        private func replace(with text: String, cursor: Int) {
            guard let textView else { return }
            let whole = NSRange(location: 0, length: (textView.string as NSString).length)
            // Through the text system, so the edit can be undone like typing.
            if textView.shouldChangeText(in: whole, replacementString: text) {
                textView.replaceCharacters(in: whole, with: text)
                textView.didChangeText()
            }
            textView.setSelectedRange(NSRange(location: cursor, length: 0))
            reportTrigger()
        }

        private func reportTrigger() {
            guard let textView else { return }
            let selection = textView.selectedRange()
            let trigger =
                selection.length == 0 && !textView.hasMarkedText()
                ? ChatComposerTrigger.find(in: textView.string, cursor: selection.location) : nil
            parent.onTriggerChange(trigger)
        }
    }
}

extension ChatComposerModifiers {
    init(_ flags: NSEvent.ModifierFlags) {
        var modifiers: ChatComposerModifiers = []
        if flags.contains(.shift) { modifiers.insert(.shift) }
        if flags.contains(.option) { modifiers.insert(.option) }
        if flags.contains(.command) { modifiers.insert(.command) }
        if flags.contains(.control) { modifiers.insert(.control) }
        self = modifiers
    }
}

#else

extension ChatComposerTextView: UIViewRepresentable {
    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    func makeUIView(context: Context) -> KeyedTextView {
        let textView = KeyedTextView()
        textView.delegate = context.coordinator
        textView.backgroundColor = .clear
        textView.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: .systemFont(ofSize: Self.fontSize))
        textView.adjustsFontForContentSizeCategory = true
        textView.textColor = .label
        textView.textContainerInset = .zero
        textView.textContainer.lineFragmentPadding = 0
        textView.smartQuotesType = .no
        textView.smartDashesType = .no
        textView.autocorrectionType = .default
        textView.text = text
        textView.onKey = { [weak coordinator = context.coordinator] key, modifiers in
            coordinator?.handle(key, modifiers: modifiers) ?? false
        }
        context.coordinator.textView = textView
        controller?.coordinator = context.coordinator
        return textView
    }

    func updateUIView(_ textView: KeyedTextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        controller?.coordinator = coordinator
        textView.completionOpen = completionOpen
        if textView.text != text, textView.markedTextRange == nil {
            textView.text = text
            let end = textView.endOfDocument
            textView.selectedTextRange = textView.textRange(from: end, to: end)
        }
        if isFocused, !textView.isFirstResponder, textView.window != nil {
            DispatchQueue.main.async { textView.becomeFirstResponder() }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: KeyedTextView, context: Context) -> CGSize? {
        let width = proposal.width ?? 320
        let fitted = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        let lineHeight = uiView.font?.lineHeight ?? Self.fontSize * 1.2
        let height = max(lineHeight, fitted.height)
        uiView.isScrollEnabled = height > maxHeight
        return CGSize(width: width, height: min(ceil(height), maxHeight))
    }

    /// A text view that hands hardware-keyboard Return, Tab, the arrows and Escape to the composer.
    final class KeyedTextView: UITextView {
        var onKey: ((ChatComposerKey, ChatComposerModifiers) -> Bool)?
        var completionOpen = false

        override var keyCommands: [UIKeyCommand]? {
            // While an input method is composing, Return confirms the composition.
            guard markedTextRange == nil else { return super.keyCommands }
            var commands = [
                command("\r", []), command("\r", .shift), command("\r", .alternate), command("\r", .command),
            ]
            if completionOpen {
                commands += [
                    command("\t", []), command(UIKeyCommand.inputUpArrow, []),
                    command(UIKeyCommand.inputDownArrow, []), command(UIKeyCommand.inputEscape, []),
                ]
            }
            return commands + (super.keyCommands ?? [])
        }

        private func command(_ input: String, _ flags: UIKeyModifierFlags) -> UIKeyCommand {
            let command = UIKeyCommand(input: input, modifierFlags: flags, action: #selector(keyPressed(_:)))
            command.wantsPriorityOverSystemBehavior = true
            return command
        }

        @objc private func keyPressed(_ command: UIKeyCommand) {
            let key: ChatComposerKey
            switch command.input {
            case "\r": key = .returnKey
            case "\t": key = .tab
            case UIKeyCommand.inputUpArrow: key = .upArrow
            case UIKeyCommand.inputDownArrow: key = .downArrow
            case UIKeyCommand.inputEscape: key = .escape
            default: key = .other
            }
            var modifiers: ChatComposerModifiers = []
            if command.modifierFlags.contains(.shift) { modifiers.insert(.shift) }
            if command.modifierFlags.contains(.alternate) { modifiers.insert(.option) }
            if command.modifierFlags.contains(.command) { modifiers.insert(.command) }
            if command.modifierFlags.contains(.control) { modifiers.insert(.control) }
            if onKey?(key, modifiers) != true, key == .returnKey || key == .tab {
                insertText(key == .tab ? "\t" : "\n")
            }
        }
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: ChatComposerTextView
        weak var textView: KeyedTextView?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func textViewDidChange(_ textView: UITextView) {
            parent.text = textView.text
            reportTrigger()
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            reportTrigger()
        }

        func textViewDidBeginEditing(_ textView: UITextView) { parent.onFocusChange(true) }
        func textViewDidEndEditing(_ textView: UITextView) { parent.onFocusChange(false) }

        /// A hardware key; false lets the text view handle it.
        func handle(_ key: ChatComposerKey, modifiers: ChatComposerModifiers) -> Bool {
            guard let textView else { return false }
            let action = ChatComposerKeyHandling.action(
                for: key, modifiers: modifiers, hasMarkedText: textView.markedTextRange != nil,
                completionOpen: parent.completionOpen)
            switch action {
            case .passThrough: return false
            case .send: parent.onSend()
            case .insertNewline: textView.insertText("\n")
            case .moveCompletion, .acceptCompletion, .dismissCompletion: parent.onCompletionKey(action)
            }
            return true
        }

        func apply(_ trigger: ChatComposerTrigger, replacement: String) {
            guard let textView else { return }
            let result = trigger.applying(replacement, to: textView.text)
            let whole = textView.textRange(from: textView.beginningOfDocument, to: textView.endOfDocument)
            // Through the text input system, so the edit can be undone like typing.
            if let whole { textView.replace(whole, withText: result.text) }
            if let position = textView.position(from: textView.beginningOfDocument, offset: result.cursor) {
                textView.selectedTextRange = textView.textRange(from: position, to: position)
            }
            parent.text = textView.text
            reportTrigger()
        }

        func insert(_ string: String) {
            textView?.insertText(string)
        }

        func focus() {
            textView?.becomeFirstResponder()
        }

        private func reportTrigger() {
            guard let textView, textView.markedTextRange == nil, let selection = textView.selectedTextRange,
                selection.isEmpty
            else {
                parent.onTriggerChange(nil)
                return
            }
            let cursor = textView.offset(from: textView.beginningOfDocument, to: selection.start)
            parent.onTriggerChange(ChatComposerTrigger.find(in: textView.text, cursor: cursor))
        }
    }
}

#endif
