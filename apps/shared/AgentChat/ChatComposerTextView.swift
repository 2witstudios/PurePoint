import SwiftUI
import UniformTypeIdentifiers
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
/// - `isFocused` (the pane has focus) makes the text view the first responder when the pane gains
///   focus or the composer appears in it, and never while the pane merely stays focused, so an
///   answer typed into an approval card keeps the keyboard. A composer asks before SwiftUI has
///   put it in a window; that ask waits for one instead of being lost.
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
    /// Chosen `@` mentions, drawn as chips in the text (UTF-16 ranges of the current text).
    var mentionRanges: [NSRange] = []
    /// Images pasted or dropped into the text, as readable local files. Nil leaves paste and
    /// drop to the text view (an agent that takes no attachments).
    var onImages: (([URL]) -> Void)? = nil
    var isEditable = true
    /// Escape with no menu open (macOS, hardware keyboards): true when the host used it, such
    /// as Stop while the composer is empty.
    var onEscape: (() -> Bool)? = nil

    static let fontSize: CGFloat = 15
}

/// The composer's keyboard focus. It is asked for when the pane gains focus or a composer
/// appears in a focused pane, and not again while the pane stays focused: an answer typed into
/// an approval card in the same pane keeps the keyboard.
nonisolated struct ChatComposerFocus: Equatable, Sendable {
    /// Whether the pane was focused the last time it was noted.
    private(set) var paneWasFocused = false
    /// The pane is focused and the composer has not taken keyboard focus yet.
    private(set) var isPending = false

    /// Whether a pane that is now `paneFocused` has just gained focus.
    static func shouldRequest(previousPaneFocus: Bool, paneFocused: Bool) -> Bool {
        paneFocused && !previousPaneFocus
    }

    /// Notes that the pane's focus is now `paneFocused`. True while the composer should ask for
    /// keyboard focus: the pane just gained it, or an earlier ask is still open because the text
    /// view was not in a window yet. Losing pane focus closes an open ask.
    mutating func paneFocusChanged(to paneFocused: Bool) -> Bool {
        let gained = Self.shouldRequest(previousPaneFocus: paneWasFocused, paneFocused: paneFocused)
        paneWasFocused = paneFocused
        if gained { isPending = true }
        if !paneFocused { isPending = false }
        return isPending
    }

    /// The composer is its window's first responder, so the open ask is answered.
    mutating func keyboardFocusTaken() {
        isPending = false
    }
}

/// Pasted and dropped images as plain local files the composer can upload.
nonisolated enum ChatComposerImageFile {
    static func write(_ data: Data, fileExtension: String, name: String = "Pasted Image") -> URL? {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("chat-attachments", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let url = folder.appendingPathComponent("\(name) \(UUID().uuidString.prefix(6)).\(fileExtension)")
        do {
            try data.write(to: url, options: .atomic)
            return url
        } catch {
            return nil
        }
    }

    static func isImage(_ url: URL) -> Bool {
        UTType(filenameExtension: url.pathExtension)?.conforms(to: .image) ?? false
    }
}

/// Edits the composer from outside: choosing a completion row, inserting text, focusing.
@MainActor
final class ChatComposerController {
    fileprivate weak var coordinator: ChatComposerTextView.Coordinator?

    init() {}

    /// Replaces the trigger's text and puts the cursor after the insertion.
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
        let scrollView = NSScrollView()
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.hasVerticalScroller = true
        scrollView.autohidesScrollers = true
        let textView = ImageAcceptingTextView(frame: .zero)
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        scrollView.documentView = textView
        textView.onImages = onImages
        textView.delegate = context.coordinator
        textView.isRichText = false
        textView.importsGraphics = false
        textView.registerForDraggedTypes(textView.registeredDraggedTypes + [.fileURL, .png, .tiff])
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
        textView.onMovedToWindow = { [weak coordinator = context.coordinator] in
            coordinator?.viewMovedToWindow()
        }
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        controller?.coordinator = coordinator
        guard let textView = coordinator.textView else { return }
        (textView as? ImageAcceptingTextView)?.onImages = onImages
        textView.isEditable = isEditable
        if textView.string != text, !textView.hasMarkedText() {
            textView.string = text
            textView.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
        }
        coordinator.highlightMentions()
        coordinator.updatePaneFocus()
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
        private var focusState = ChatComposerFocus()
        weak var textView: NSTextView?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func updatePaneFocus() {
            guard focusState.paneFocusChanged(to: parent.isFocused) else { return }
            requestPaneFocus()
        }

        /// The text view joined a window, so an ask that waited for one can be answered.
        func viewMovedToWindow() {
            guard focusState.isPending else { return }
            requestPaneFocus()
        }

        /// Out of SwiftUI's update and AppKit's view-hierarchy changes.
        private func requestPaneFocus() {
            DispatchQueue.main.async { [weak self] in
                guard let self, self.focusState.paneFocusChanged(to: self.parent.isFocused) else { return }
                self.takePaneFocus()
            }
        }

        /// The ask stays open while the text view has no window to take focus in.
        private func takePaneFocus() {
            guard let textView, let window = textView.window else { return }
            if window.firstResponder === textView || window.makeFirstResponder(textView) {
                focusState.keyboardFocusTaken()
            }
        }

        func textDidChange(_ notification: Notification) {
            guard let textView else { return }
            parent.text = textView.string
            reportTrigger()
        }

        /// Draws the chosen mentions as chips; skipped while an input method is composing.
        func highlightMentions() {
            guard let textView, let storage = textView.textStorage, !textView.hasMarkedText() else { return }
            let whole = NSRange(location: 0, length: storage.length)
            storage.beginEditing()
            storage.removeAttribute(.backgroundColor, range: whole)
            storage.addAttribute(.foregroundColor, value: NSColor.labelColor, range: whole)
            for range in parent.mentionRanges where NSMaxRange(range) <= storage.length {
                storage.addAttribute(.foregroundColor, value: NSColor(AgentChatControlsStyle.mentionText), range: range)
                storage.addAttribute(.backgroundColor, value: NSColor(AgentChatControlsStyle.mentionBackground), range: range)
            }
            storage.endEditing()
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            reportTrigger()
        }

        func textDidBeginEditing(_ notification: Notification) { parent.onFocusChange(true) }
        func textDidEndEditing(_ notification: Notification) { parent.onFocusChange(false) }

        func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            guard !textView.hasMarkedText() else { return false }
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
                for: key, modifiers: modifiers, hasMarkedText: false,
                completionOpen: parent.completionOpen)
            switch action {
            case .passThrough:
                return key == .escape ? (parent.onEscape?() ?? false) : false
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
            guard let textView, let window = textView.window, window.firstResponder !== textView else { return }
            window.makeFirstResponder(textView)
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

/// The macOS text view, handing pasted and dropped images to the composer.
final class ImageAcceptingTextView: NSTextView {
    var onImages: (([URL]) -> Void)?
    /// Reports that the view joined a window.
    var onMovedToWindow: (() -> Void)?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { onMovedToWindow?() }
    }

    override func paste(_ sender: Any?) {
        let pasteboard = NSPasteboard.general
        if let onImages {
            if let urls = imageFiles(on: pasteboard) {
                onImages(urls)
                return
            }
            if pasteboard.string(forType: .string) == nil,
                let url = imageFile(on: pasteboard)
            {
                onImages([url])
                return
            }
        }
        super.paste(sender)
    }

    override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        if acceptsImageDrop(sender.draggingPasteboard) { return .copy }
        return super.draggingEntered(sender)
    }

    override func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        if acceptsImageDrop(sender.draggingPasteboard) { return .copy }
        return super.draggingUpdated(sender)
    }

    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        if let onImages {
            let pasteboard = sender.draggingPasteboard
            if let urls = imageFiles(on: pasteboard) {
                onImages(urls)
                return true
            }
            if let url = imageFile(on: pasteboard) {
                onImages([url])
                return true
            }
        }
        return super.performDragOperation(sender)
    }

    private func acceptsImageDrop(_ pasteboard: NSPasteboard) -> Bool {
        onImages != nil && (imageFiles(on: pasteboard) != nil || pasteboard.availableType(from: [.png, .tiff]) != nil)
    }

    /// Image files on the pasteboard, when every file is an image.
    private func imageFiles(on pasteboard: NSPasteboard) -> [URL]? {
        guard
            let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
                as? [URL], !urls.isEmpty, urls.allSatisfy(ChatComposerImageFile.isImage)
        else { return nil }
        return urls
    }

    private func imageFile(on pasteboard: NSPasteboard) -> URL? {
        if let png = pasteboard.data(forType: .png) {
            return ChatComposerImageFile.write(png, fileExtension: "png")
        }
        guard let image = NSImage(pasteboard: pasteboard), let tiff = image.tiffRepresentation,
            let bitmap = NSBitmapImageRep(data: tiff)
        else { return nil }
        return bitmap.representation(using: .png, properties: [:]).flatMap {
            ChatComposerImageFile.write($0, fileExtension: "png")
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
        textView.onImages = onImages
        textView.textDropDelegate = context.coordinator
        textView.handlesEscape = onEscape != nil
        textView.onKey = { [weak coordinator = context.coordinator] key, modifiers in
            coordinator?.handle(key, modifiers: modifiers) ?? false
        }
        context.coordinator.textView = textView
        controller?.coordinator = context.coordinator
        textView.onMovedToWindow = { [weak coordinator = context.coordinator] in
            coordinator?.viewMovedToWindow()
        }
        return textView
    }

    func updateUIView(_ textView: KeyedTextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        controller?.coordinator = coordinator
        textView.completionOpen = completionOpen
        textView.onImages = onImages
        textView.isEditable = isEditable
        textView.handlesEscape = onEscape != nil
        if textView.text != text, textView.markedTextRange == nil {
            textView.text = text
            let end = textView.endOfDocument
            textView.selectedTextRange = textView.textRange(from: end, to: end)
        }
        coordinator.highlightMentions()
        coordinator.updatePaneFocus()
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
        var onImages: (([URL]) -> Void)?
        /// Reports that the view joined a window.
        var onMovedToWindow: (() -> Void)?
        var completionOpen = false
        var handlesEscape = false

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window != nil { onMovedToWindow?() }
        }

        override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
            if action == #selector(paste(_:)), onImages != nil, UIPasteboard.general.hasImages { return true }
            return super.canPerformAction(action, withSender: sender)
        }

        override func paste(_ sender: Any?) {
            let pasteboard = UIPasteboard.general
            if let onImages, pasteboard.hasImages, !pasteboard.hasStrings {
                let urls = (pasteboard.images ?? []).compactMap { image in
                    image.pngData().flatMap { ChatComposerImageFile.write($0, fileExtension: "png") }
                }
                if !urls.isEmpty {
                    onImages(urls)
                    return
                }
            }
            super.paste(sender)
        }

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
            } else if handlesEscape {
                commands.append(command(UIKeyCommand.inputEscape, []))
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
    final class Coordinator: NSObject, UITextViewDelegate, UITextDropDelegate {
        var parent: ChatComposerTextView
        private var focusState = ChatComposerFocus()
        weak var textView: KeyedTextView?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func updatePaneFocus() {
            guard focusState.paneFocusChanged(to: parent.isFocused) else { return }
            requestPaneFocus()
        }

        /// The text view joined a window, so an ask that waited for one can be answered.
        func viewMovedToWindow() {
            guard focusState.isPending else { return }
            requestPaneFocus()
        }

        /// Out of SwiftUI's update and UIKit's view-hierarchy changes.
        private func requestPaneFocus() {
            DispatchQueue.main.async { [weak self] in
                guard let self, self.focusState.paneFocusChanged(to: self.parent.isFocused) else { return }
                self.takePaneFocus()
            }
        }

        /// The ask stays open while the text view has no window to show the keyboard in.
        private func takePaneFocus() {
            guard let textView, textView.window != nil else { return }
            if textView.isFirstResponder || textView.becomeFirstResponder() {
                focusState.keyboardFocusTaken()
            }
        }

        func textViewDidChange(_ textView: UITextView) {
            parent.text = textView.text
            reportTrigger()
        }

        /// Draws the chosen mentions as chips; skipped while an input method is composing.
        func highlightMentions() {
            guard let textView, textView.markedTextRange == nil else { return }
            let storage = textView.textStorage
            let whole = NSRange(location: 0, length: storage.length)
            storage.beginEditing()
            storage.removeAttribute(.backgroundColor, range: whole)
            storage.addAttribute(.foregroundColor, value: UIColor.label, range: whole)
            for range in parent.mentionRanges where NSMaxRange(range) <= storage.length {
                storage.addAttribute(.foregroundColor, value: UIColor(AgentChatControlsStyle.mentionText), range: range)
                storage.addAttribute(.backgroundColor, value: UIColor(AgentChatControlsStyle.mentionBackground), range: range)
            }
            storage.endEditing()
        }

        // Dropped images become attachments; other drops insert text as usual.
        private func hasOnlyImages(_ session: UIDropSession) -> Bool {
            parent.onImages != nil && session.hasItemsConforming(toTypeIdentifiers: [UTType.image.identifier])
                && !session.canLoadObjects(ofClass: NSString.self)
        }

        func textDroppableView(
            _ textDroppableView: UIView & UITextDroppable, proposalForDrop drop: UITextDropRequest
        ) -> UITextDropProposal {
            hasOnlyImages(drop.dropSession) ? UITextDropProposal(operation: .copy) : drop.suggestedProposal
        }

        func textDroppableView(_ textDroppableView: UIView & UITextDroppable, willPerformDrop drop: UITextDropRequest) {
            guard hasOnlyImages(drop.dropSession), let onImages = parent.onImages else { return }
            let providers = drop.dropSession.items.map(\.itemProvider)
            Task { @MainActor in
                var urls: [URL] = []
                for provider in providers {
                    if let url = await Self.imageFile(from: provider) { urls.append(url) }
                }
                if !urls.isEmpty { onImages(urls) }
            }
        }

        private static func imageFile(from provider: NSItemProvider) async -> URL? {
            guard let type = provider.registeredContentTypes.first(where: { $0.conforms(to: .image) }) else { return nil }
            return await withCheckedContinuation { continuation in
                _ = provider.loadDataRepresentation(for: type) { data, _ in
                    let url = data.flatMap {
                        ChatComposerImageFile.write($0, fileExtension: type.preferredFilenameExtension ?? "png", name: "Image")
                    }
                    continuation.resume(returning: url)
                }
            }
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            reportTrigger()
        }

        func textViewDidBeginEditing(_ textView: UITextView) { parent.onFocusChange(true) }
        func textViewDidEndEditing(_ textView: UITextView) { parent.onFocusChange(false) }

        /// A hardware key; false lets the text view handle it.
        func handle(_ key: ChatComposerKey, modifiers: ChatComposerModifiers) -> Bool {
            guard let textView, textView.markedTextRange == nil else { return false }
            let action = ChatComposerKeyHandling.action(
                for: key, modifiers: modifiers, hasMarkedText: false,
                completionOpen: parent.completionOpen)
            switch action {
            case .passThrough:
                return key == .escape ? (parent.onEscape?() ?? false) : false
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
            guard let textView, textView.window != nil, !textView.isFirstResponder else { return }
            textView.becomeFirstResponder()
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
