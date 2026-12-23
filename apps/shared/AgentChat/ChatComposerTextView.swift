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
/// - On macOS, text typed while the pane is focused but nothing that takes text has the keyboard
///   (after a click in the transcript, on a button or in the sidebar) goes to the composer, and
///   Shift+Tab steps the mode there
///   (`ChatComposerTypeAhead`).
///
/// The view grows with its text from one line up to `maxHeight`, then scrolls.
struct ChatComposerTextView {
    @Binding var text: String
    var isFocused: Bool = false
    /// Something in front of the pane has the keyboard (Settings): the composer never takes it, and
    /// an ask made meanwhile waits until that closes.
    var isCovered = false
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
    var onFileDrop: (([ChatComposerFileDrop.Item]) -> Void)? = nil
    var isEditable = true
    /// Escape with no menu open (macOS, hardware keyboards): true when the host used it, such
    /// as Stop while the composer is empty.
    var onEscape: (() -> Bool)? = nil
    /// Shift+Tab with no menu open (macOS, hardware keyboards): steps the mode (KEY-A). Nil
    /// leaves Shift+Tab to the system, which moves focus back.
    var onCycleMode: (() -> Void)? = nil
    /// Control+Shift+Tab moved focus out of the composer.
    var onLeave: (() -> Void)? = nil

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
    @discardableResult
    func insert(_ string: String) -> Bool {
        guard let coordinator else { return false }
        coordinator.insert(string)
        return true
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
        textView.onFileDrop = onFileDrop
        textView.registerForDraggedTypes(textView.registeredDraggedTypes + [.fileURL, .png, .tiff, .init(ChatComposerFilePath.type)])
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
        (textView as? ImageAcceptingTextView)?.onFileDrop = onFileDrop
        textView.isEditable = isEditable
        if textView.string != text, !textView.hasMarkedText() {
            textView.string = text
            textView.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
            coordinator.noteProgrammaticTextChange()
        }
        coordinator.highlightMentions()
        coordinator.updatePaneFocus()
    }

    static func dismantleNSView(_ scrollView: NSScrollView, coordinator: Coordinator) {
        coordinator.stopTypeAhead()
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSScrollView, context: Context) -> CGSize? {
        context.coordinator.sizeThatFits(proposal: proposal, maxHeight: maxHeight)
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: ChatComposerTextView
        private var focusState = ChatComposerFocus()
        weak var textView: NSTextView?
        private var typeAheadMonitor: Any?
        private var appliedMentionRanges: [NSRange] = []
        private var pendingEditedRange: NSRange?
        private var textVersion: UInt64 = 0
        private var lastResolvedWidth: CGFloat = 320
        private var cachedSize: (version: UInt64, width: CGFloat, maxHeight: CGFloat, height: CGFloat)?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func noteProgrammaticTextChange() {
            textVersion &+= 1
            cachedSize = nil
            appliedMentionRanges = []
            pendingEditedRange = nil
        }

        func sizeThatFits(proposal: ProposedViewSize, maxHeight: CGFloat) -> CGSize? {
            let proposedWidth = proposal.width.flatMap { $0 > 0 && $0.isFinite ? $0 : nil }
            let width = proposedWidth ?? lastResolvedWidth
            if let proposedWidth { lastResolvedWidth = proposedWidth }
            let quantizedWidth = (width * 2).rounded() / 2
            let quantizedMax = (maxHeight * 2).rounded() / 2
            if let cached = cachedSize,
                cached.version == textVersion,
                cached.width == quantizedWidth,
                cached.maxHeight == quantizedMax
            {
                return CGSize(width: width, height: cached.height)
            }
            return ChatPerf.measure("composer.sizeThatFits") {
                guard let textView, let container = textView.textContainer,
                    let layout = textView.layoutManager
                else { return nil }
                if abs(container.containerSize.width - width) > 0.5
                    || container.containerSize.height < .greatestFiniteMagnitude / 2
                {
                    container.containerSize = NSSize(width: width, height: .greatestFiniteMagnitude)
                }
                layout.ensureLayout(for: container)
                let lineHeight = layout.defaultLineHeight(for: textView.font ?? .systemFont(ofSize: ChatComposerTextView.fontSize))
                let height = min(ceil(max(lineHeight, layout.usedRect(for: container).height)), maxHeight)
                cachedSize = (textVersion, quantizedWidth, quantizedMax, height)
                return CGSize(width: width, height: height)
            }
        }

        func updatePaneFocus() {
            guard focusState.paneFocusChanged(to: parent.isFocused) else { return }
            requestPaneFocus()
        }

        /// The text view joined a window, so an ask that waited for one can be answered, and
        /// keys typed in that window can reach the composer. Leaving the window stops that.
        func viewMovedToWindow() {
            guard textView?.window != nil else {
                stopTypeAhead()
                return
            }
            startTypeAhead()
            guard focusState.isPending else { return }
            requestPaneFocus()
        }

        private func startTypeAhead() {
            guard typeAheadMonitor == nil else { return }
            typeAheadMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
                self?.typeAhead(event) ?? event
            }
        }

        func stopTypeAhead() {
            guard let typeAheadMonitor else { return }
            NSEvent.removeMonitor(typeAheadMonitor)
            self.typeAheadMonitor = nil
        }

        /// A key typed in this composer's focused pane while nothing that takes text has the
        /// keyboard: Shift+Tab steps the mode, and typed text moves the keyboard to the composer
        /// and is delivered to it.
        private func typeAhead(_ event: NSEvent) -> NSEvent? {
            guard !parent.isCovered, let textView, let window = textView.window, event.window === window, window.isKeyWindow,
                window.attachedSheet == nil, window.firstResponder !== textView,
                !textView.isHiddenOrHasHiddenAncestor
            else { return event }
            let modifiers = ChatComposerModifiers(event.modifierFlags)
            let responderTakesText = Self.takesText(window.firstResponder)
            if let cycle = parent.onCycleMode,
                ChatComposerTypeAhead.cyclesMode(
                    isTab: event.keyCode == 48, modifiers: modifiers, paneFocused: parent.isFocused,
                    composerEditable: textView.isEditable, canCycle: true, responderTakesText: responderTakesText)
            {
                cycle()
                return nil
            }
            guard
                ChatComposerTypeAhead.redirects(
                    characters: event.characters ?? "", modifiers: modifiers,
                    paneFocused: parent.isFocused, composerEditable: textView.isEditable,
                    responderTakesText: responderTakesText),
                window.makeFirstResponder(textView)
            else { return event }
            textView.setSelectedRange(NSRange(location: (textView.string as NSString).length, length: 0))
            // The window sends the event on to its first responder, which is now the composer.
            return event
        }

        /// Whether the keyboard's current owner wants typed keys itself: an editable text view or
        /// field, a text input such as a terminal, or a view inside a web page or a browser canvas.
        private static func takesText(_ responder: NSResponder?) -> Bool {
            guard let view = responder as? NSView else { return false }
            if let text = view as? NSTextView { return text.isEditable }
            if view is NSTextInputClient { return true }
            let webView: AnyClass? = NSClassFromString("WKWebView")
            var current: NSView? = view
            while let candidate = current {
                if candidate is ChatComposerTypeAheadExempt { return true }
                if let webView, candidate.isKind(of: webView) { return true }
                current = candidate.superview
            }
            return false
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
            guard !parent.isCovered, let textView, let window = textView.window else { return }
            if window.firstResponder === textView || window.makeFirstResponder(textView) {
                focusState.keyboardFocusTaken()
            }
        }

        func textView(
            _ textView: NSTextView, shouldChangeTextIn affectedCharRange: NSRange, replacementString: String?
        ) -> Bool {
            if let replacementString {
                pendingEditedRange = NSRange(location: affectedCharRange.location, length: (replacementString as NSString).length)
            }
            return true
        }

        func textDidChange(_ notification: Notification) {
            guard let textView else { return }
            textVersion &+= 1
            cachedSize = nil
            ChatPerf.event("composer.keystroke")
            parent.text = textView.string
            reportTrigger()
        }

        /// Draws the chosen mentions as chips; skipped while an input method is composing or when
        /// mention ranges did not change (so normal typing never mutates `NSTextStorage`).
        func highlightMentions() {
            guard let textView, let storage = textView.textStorage, !textView.hasMarkedText() else { return }
            let edited = pendingEditedRange
            pendingEditedRange = nil
            let diff = ChatComposerMentionStyleDiff.compute(
                previous: appliedMentionRanges, current: parent.mentionRanges,
                textLength: storage.length, editedRange: edited)
            appliedMentionRanges = parent.mentionRanges.filter { NSMaxRange($0) <= storage.length }
            guard !diff.isEmpty else { return }
            ChatPerf.event("composer.highlightMentions")
            storage.beginEditing()
            for range in diff.clear where NSMaxRange(range) <= storage.length {
                storage.removeAttribute(.backgroundColor, range: range)
                storage.addAttribute(.foregroundColor, value: NSColor.labelColor, range: range)
            }
            for range in diff.apply where NSMaxRange(range) <= storage.length {
                storage.addAttribute(.foregroundColor, value: NSColor(AgentChatControlsStyle.mentionText), range: range)
                storage.addAttribute(.backgroundColor, value: NSColor(AgentChatControlsStyle.mentionBackground), range: range)
            }
            storage.endEditing()
            resetTypingAttributesIfOutsideMention(textView)
        }

        private func resetTypingAttributesIfOutsideMention(_ textView: NSTextView) {
            let caret = textView.selectedRange().location
            let inside = appliedMentionRanges.contains { caret > $0.location && caret < NSMaxRange($0) }
            guard !inside else { return }
            var attrs = textView.typingAttributes
            attrs.removeValue(forKey: .backgroundColor)
            attrs[.foregroundColor] = NSColor.labelColor
            textView.typingAttributes = attrs
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            if let textView, !appliedMentionRanges.isEmpty {
                resetTypingAttributesIfOutsideMention(textView)
            }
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
            case #selector(NSResponder.insertBacktab(_:)):
                key = .tab
                modifiers.insert(.shift)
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
            case .cycleMode:
                guard let cycle = parent.onCycleMode else { return false }
                cycle()
            case .focusPrevious:
                textView.window?.selectPreviousKeyView(nil)
                parent.onLeave?()
            case .ignore: break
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
            guard !parent.isCovered, let textView, let window = textView.window, window.firstResponder !== textView
            else { return }
            window.makeFirstResponder(textView)
        }

        private func replace(with text: String, cursor: Int) {
            guard let textView else { return }
            let whole = NSRange(location: 0, length: (textView.string as NSString).length)
            // Through the text system, so the edit can be undone like typing.
            if textView.shouldChangeText(in: whole, replacementString: text) {
                textView.replaceCharacters(in: whole, with: text)
                noteProgrammaticTextChange()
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

/// A view that handles typed keys itself without being a text input, such as a remote browser
/// canvas: keys typed while it has the keyboard are not moved to a chat composer.
protocol ChatComposerTypeAheadExempt: NSView {}

/// The macOS text view, handing pasted and dropped images to the composer.
final class ImageAcceptingTextView: NSTextView {
    var onImages: (([URL]) -> Void)?
    var onFileDrop: (([ChatComposerFileDrop.Item]) -> Void)?
    /// Reports that the view joined or left a window.
    var onMovedToWindow: (() -> Void)?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        onMovedToWindow?()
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
        if isFileDrop(sender.draggingPasteboard) { return onFileDrop == nil ? [] : .copy }
        return super.draggingEntered(sender)
    }

    override func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        if isFileDrop(sender.draggingPasteboard) { return onFileDrop == nil ? [] : .copy }
        return super.draggingUpdated(sender)
    }

    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        let pasteboard = sender.draggingPasteboard
        guard isFileDrop(pasteboard) else { return super.performDragOperation(sender) }
        guard let onFileDrop else { return false }
        if let paths = pasteboard.pasteboardItems?.compactMap({ $0.data(forType: .init(ChatComposerFilePath.type)) }),
           !paths.isEmpty {
            onFileDrop(paths.map { .pathData($0) })
            return true
        }
        if let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
            as? [URL], !urls.isEmpty {
            onFileDrop(urls.map { .file($0) })
            return true
        }
        if let image = imageFile(on: pasteboard) {
            onFileDrop([.file(image)])
            return true
        }
        return false
    }

    private func isFileDrop(_ pasteboard: NSPasteboard) -> Bool {
        pasteboard.availableType(from: [.init(ChatComposerFilePath.type), .fileURL, .png, .tiff]) != nil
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
        textView.handlesModeCycle = onCycleMode != nil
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
        textView.handlesModeCycle = onCycleMode != nil
        if textView.text != text, textView.markedTextRange == nil {
            textView.text = text
            let end = textView.endOfDocument
            textView.selectedTextRange = textView.textRange(from: end, to: end)
            coordinator.noteProgrammaticTextChange()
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
        var handlesModeCycle = false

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
            let presses = ChatComposerHardwareKeys.claimed(
                composing: markedTextRange != nil, completionOpen: completionOpen, handlesEscape: handlesEscape,
                handlesModeCycle: handlesModeCycle)
            return presses.compactMap(command) + (super.keyCommands ?? [])
        }

        private func command(_ press: ChatComposerHardwareKeys.Press) -> UIKeyCommand? {
            let input: String
            switch press.key {
            case .returnKey: input = "\r"
            case .tab: input = "\t"
            case .upArrow: input = UIKeyCommand.inputUpArrow
            case .downArrow: input = UIKeyCommand.inputDownArrow
            case .escape: input = UIKeyCommand.inputEscape
            case .other: return nil
            }
            var flags: UIKeyModifierFlags = []
            if press.modifiers.contains(.shift) { flags.insert(.shift) }
            if press.modifiers.contains(.option) { flags.insert(.alternate) }
            if press.modifiers.contains(.command) { flags.insert(.command) }
            if press.modifiers.contains(.control) { flags.insert(.control) }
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
            if onKey?(key, modifiers) != true,
                let text = ChatComposerHardwareKeys.fallbackText(.init(key, modifiers))
            {
                insertText(text)
            }
        }
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate, UITextDropDelegate {
        var parent: ChatComposerTextView
        private var focusState = ChatComposerFocus()
        weak var textView: KeyedTextView?
        private var appliedMentionRanges: [NSRange] = []
        private var pendingEditedRange: NSRange?

        init(parent: ChatComposerTextView) { self.parent = parent }

        func noteProgrammaticTextChange() {
            appliedMentionRanges = []
            pendingEditedRange = nil
        }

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
            guard !parent.isCovered, let textView, textView.window != nil else { return }
            if textView.isFirstResponder || textView.becomeFirstResponder() {
                focusState.keyboardFocusTaken()
            }
        }

        func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            pendingEditedRange = NSRange(location: range.location, length: (text as NSString).length)
            return true
        }

        func textViewDidChange(_ textView: UITextView) {
            ChatPerf.event("composer.keystroke")
            parent.text = textView.text
            reportTrigger()
        }

        /// Draws the chosen mentions as chips; skipped while an input method is composing or when
        /// mention ranges did not change.
        func highlightMentions() {
            guard let textView, textView.markedTextRange == nil else { return }
            let storage = textView.textStorage
            let edited = pendingEditedRange
            pendingEditedRange = nil
            let diff = ChatComposerMentionStyleDiff.compute(
                previous: appliedMentionRanges, current: parent.mentionRanges,
                textLength: storage.length, editedRange: edited)
            appliedMentionRanges = parent.mentionRanges.filter { NSMaxRange($0) <= storage.length }
            guard !diff.isEmpty else { return }
            ChatPerf.event("composer.highlightMentions")
            storage.beginEditing()
            for range in diff.clear where NSMaxRange(range) <= storage.length {
                storage.removeAttribute(.backgroundColor, range: range)
                storage.addAttribute(.foregroundColor, value: UIColor.label, range: range)
            }
            for range in diff.apply where NSMaxRange(range) <= storage.length {
                storage.addAttribute(.foregroundColor, value: UIColor(AgentChatControlsStyle.mentionText), range: range)
                storage.addAttribute(.backgroundColor, value: UIColor(AgentChatControlsStyle.mentionBackground), range: range)
            }
            storage.endEditing()
            var attrs = textView.typingAttributes
            attrs.removeValue(forKey: .backgroundColor)
            attrs[.foregroundColor] = UIColor.label
            textView.typingAttributes = attrs
        }

        func textDroppableView(
            _ textDroppableView: UIView & UITextDroppable, proposalForDrop drop: UITextDropRequest
        ) -> UITextDropProposal {
            guard drop.dropSession.items.contains(where: { ChatComposerFileDrop.accepts($0.itemProvider) })
            else { return drop.suggestedProposal }
            guard parent.onFileDrop != nil else { return UITextDropProposal(operation: .forbidden) }
            let proposal = UITextDropProposal(operation: .copy)
            proposal.dropPerformer = .delegate
            proposal.dropProgressMode = .custom
            return proposal
        }

        func textDroppableView(_ textDroppableView: UIView & UITextDroppable, willPerformDrop drop: UITextDropRequest) {
            let providers = drop.dropSession.items.map(\.itemProvider)
            guard providers.contains(where: ChatComposerFileDrop.accepts) else { return }
            parent.onFileDrop?(providers.map { .provider($0) })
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
            case .cycleMode:
                guard let cycle = parent.onCycleMode else { return false }
                cycle()
            case .focusPrevious:
                textView.resignFirstResponder()
                parent.onLeave?()
            case .ignore: break
            }
            return true
        }

        func apply(_ trigger: ChatComposerTrigger, replacement: String) {
            guard let textView else { return }
            let result = trigger.applying(replacement, to: textView.text)
            let whole = textView.textRange(from: textView.beginningOfDocument, to: textView.endOfDocument)
            // Through the text input system, so the edit can be undone like typing.
            if let whole {
                textView.replace(whole, withText: result.text)
                noteProgrammaticTextChange()
            }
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
            guard !parent.isCovered, let textView, textView.window != nil, !textView.isFirstResponder else { return }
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

/// The viewer paths carry the source machine because the same absolute path can exist on two hosts.
nonisolated struct ChatComposerFilePath: Codable, Sendable {
    static let type = "dev.purepoint.file-path"

    let absolutePath: String
    let host: String

    func path(on receiver: String?) throws -> String {
        guard receiver == host else { throw ChatComposerFileDrop.DropError.differentHost }
        guard absolutePath.hasPrefix("/") || absolutePath.hasPrefix("\\\\")
            || absolutePath.range(of: #"^[A-Za-z]:[\\/]"#, options: .regularExpression) != nil
        else { throw ChatComposerFileDrop.DropError.unreadable }
        return absolutePath
    }

    @MainActor func itemProvider() -> NSItemProvider {
        let provider = NSItemProvider()
        provider.registerDataRepresentation(forTypeIdentifier: Self.type, visibility: .ownProcess) { completion in
            do { completion(try JSONEncoder().encode(self), nil) }
            catch { completion(nil, error) }
            return nil
        }
        return provider
    }
}

extension View {
    @ViewBuilder
    func chatFileDrag(path: String?, host: String) -> some View {
        if let path {
            self.onDrag { ChatComposerFilePath(absolutePath: path, host: host).itemProvider() }
        } else {
            self
        }
    }
}

@MainActor
enum ChatComposerFileDrop {
    static let types = [ChatComposerFilePath.type, UTType.fileURL.identifier, UTType.image.identifier]
    #if os(iOS)
    static let paneTypes = types + [UTType.data.identifier]
    #else
    static let paneTypes = types
    #endif

    enum Item {
        case provider(NSItemProvider)
        case pathData(Data)
        case file(URL)
    }

    enum Resolved {
        case path(ChatComposerFilePath)
        case file(URL)
    }

    nonisolated enum DropError: LocalizedError {
        case differentHost
        case unreadable
        case invalidFile(String)
        case tooLarge(String)

        var errorDescription: String? {
            switch self {
            case .differentHost: "This file is on a different machine."
            case .unreadable: "The dropped file could not be read."
            case .invalidFile(let name): "\(name) is not a regular file."
            case .tooLarge(let name): "\(name) is larger than 64 MB."
            }
        }
    }

    static func accepts(_ provider: NSItemProvider) -> Bool {
        if types.contains(where: { provider.hasItemConformingToTypeIdentifier($0) }) { return true }
        #if os(iOS)
        return fileRepresentationType(provider) != nil
        #else
        return false
        #endif
    }

    static func resolve(_ item: Item) async throws -> Resolved {
        switch item {
        case .file(let url):
            return .file(url)
        case .pathData(let data):
            return .path(try JSONDecoder().decode(ChatComposerFilePath.self, from: data))
        case .provider(let provider):
            if provider.hasItemConformingToTypeIdentifier(ChatComposerFilePath.type) {
                let data = try await loadData(from: provider, type: ChatComposerFilePath.type)
                return .path(try JSONDecoder().decode(ChatComposerFilePath.self, from: data))
            }
            if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                return .file(try await loadFileURL(from: provider))
            }
            guard let image = provider.registeredContentTypes.first(where: { $0.conforms(to: .image) }) else {
                #if os(iOS)
                if let type = fileRepresentationType(provider) {
                    return .file(try await copyFile(from: provider, type: type))
                }
                #endif
                throw DropError.unreadable
            }
            let data = try await loadData(from: provider, type: image.identifier)
            guard let url = ChatComposerImageFile.write(
                data, fileExtension: image.preferredFilenameExtension ?? "png", name: "Dropped Image")
            else { throw DropError.unreadable }
            return .file(url)
        }
    }

    #if os(iOS)
    // Files can offer the document's type only. A filename with a matching type
    // distinguishes that provider from a drag of selected text in another view.
    private static func fileRepresentationType(_ provider: NSItemProvider) -> UTType? {
        guard let name = provider.suggestedName,
              let nominal = UTType(filenameExtension: (name as NSString).pathExtension) else { return nil }
        return provider.registeredContentTypes.first { $0.conforms(to: nominal) || $0 == .data }
    }

    private static func copyFile(from provider: NSItemProvider, type: UTType) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            _ = provider.loadFileRepresentation(for: type, openInPlace: false) { url, _, error in
                guard let url else {
                    continuation.resume(throwing: error ?? DropError.unreadable)
                    return
                }
                continuation.resume(with: Result {
                    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
                    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
                    let target = directory.appendingPathComponent(url.lastPathComponent)
                    try FileManager.default.copyItem(at: url, to: target)
                    return target
                })
            }
        }
    }
    #endif

    private static func loadFileURL(from provider: NSItemProvider) async throws -> URL {
        // iOS NSURL providers expose public.file-url but vend the URL as an object.
        let object: URL? = await withCheckedContinuation { continuation in
            _ = provider.loadObject(ofClass: NSURL.self) { object, _ in
                continuation.resume(returning: (object as? NSURL).map { $0 as URL })
            }
        }
        if let object, object.isFileURL { return object }

        let data = try await loadData(from: provider, type: UTType.fileURL.identifier)
        guard let url = URL(dataRepresentation: data, relativeTo: nil), url.isFileURL else {
            throw DropError.unreadable
        }
        return url
    }

    private static func loadData(from provider: NSItemProvider, type: String) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            _ = provider.loadDataRepresentation(forTypeIdentifier: type) { data, error in
                if let data { continuation.resume(returning: data) }
                else { continuation.resume(throwing: error ?? DropError.unreadable) }
            }
        }
    }

    nonisolated static func read(_ url: URL) throws -> Data {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        let name = url.lastPathComponent
        guard values.isRegularFile == true else { throw DropError.invalidFile(name) }
        let limit = 64 * 1024 * 1024
        guard let size = values.fileSize, size <= limit else { throw DropError.tooLarge(name) }
        let data = try Data(contentsOf: url)
        guard data.count <= limit else { throw DropError.tooLarge(name) }
        return data
    }

    nonisolated static func insertion(_ paths: [String]) -> String {
        let quoted = paths.map { path in
            if path.range(of: #"^[A-Za-z]:[\\/]"#, options: .regularExpression) != nil || path.hasPrefix("\\\\") {
                return "'" + path.replacingOccurrences(of: "'", with: "''") + "'"
            }
            return "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        }
        return " " + quoted.joined(separator: " ") + " "
    }
}
