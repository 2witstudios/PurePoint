import Foundation

// The composer's keyboard and completion rules as pure functions (CHAT-3.1), so the macOS
// NSTextView and the iOS UITextView behave the same and the rules are testable without a view.

/// A key the composer acts on. Everything else goes to the text view.
nonisolated enum ChatComposerKey: Equatable, Sendable {
    case returnKey, tab, escape, upArrow, downArrow, other
}

nonisolated struct ChatComposerModifiers: OptionSet, Equatable, Sendable {
    let rawValue: Int
    static let shift = ChatComposerModifiers(rawValue: 1 << 0)
    static let option = ChatComposerModifiers(rawValue: 1 << 1)
    static let command = ChatComposerModifiers(rawValue: 1 << 2)
    static let control = ChatComposerModifiers(rawValue: 1 << 3)
}

/// What a key press does in the composer.
nonisolated enum ChatComposerKeyAction: Equatable, Sendable {
    /// Send the draft.
    case send
    /// Insert a line break at the cursor.
    case insertNewline
    /// Move the open completion menu's selection by this many rows.
    case moveCompletion(Int)
    /// Insert the completion menu's selected row.
    case acceptCompletion
    /// Close the completion menu, keeping the text.
    case dismissCompletion
    /// Shift+Tab with no menu open: step to the next mode in the agent's order (KEY-A).
    case cycleMode
    /// Control+Shift+Tab: move focus back out of the composer.
    case focusPrevious
    /// Swallow the key: Shift+Tab while a menu is open does nothing.
    case ignore
    /// Not the composer's key: the text view handles it as usual.
    case passThrough
}

nonisolated enum ChatComposerKeyHandling {
    /// The composer's rule for one key press.
    ///
    /// - Return sends; Shift-Return or Option-Return inserts a line break.
    /// - While a `/` or `@` menu is open, Return and Tab insert the selected row, the arrows move
    ///   through it and Escape closes it.
    /// - While an input method is composing (`hasMarkedText`), every key belongs to the input
    ///   method, so Return confirms the composition instead of sending a half-typed word.
    /// - Shift+Tab steps the mode, even with text typed, and does nothing while a menu is open.
    ///   Control+Shift+Tab leaves the composer (Apple's reverse focus escape).
    static func action(
        for key: ChatComposerKey, modifiers: ChatComposerModifiers, hasMarkedText: Bool, completionOpen: Bool
    ) -> ChatComposerKeyAction {
        if hasMarkedText { return .passThrough }
        let newlineModifiers: ChatComposerModifiers = [.shift, .option]
        if key == .tab, modifiers.contains(.shift) {
            if modifiers.contains(.control) { return .focusPrevious }
            guard modifiers.isDisjoint(with: [.command, .option]) else { return .passThrough }
            return completionOpen ? .ignore : .cycleMode
        }
        if completionOpen {
            switch key {
            case .returnKey where !modifiers.isDisjoint(with: newlineModifiers): return .insertNewline
            case .returnKey, .tab: return .acceptCompletion
            case .upArrow: return .moveCompletion(-1)
            case .downArrow: return .moveCompletion(1)
            case .escape: return .dismissCompletion
            case .other: return .passThrough
            }
        }
        guard key == .returnKey else { return .passThrough }
        return modifiers.isDisjoint(with: newlineModifiers) ? .send : .insertNewline
    }
}

/// The keys the iPhone and iPad composer claims from a hardware keyboard (`UIKeyCommand`; the
/// on-screen keyboard has no Shift+Tab). The text view registers exactly these, and a claimed key
/// the composer leaves alone types as usual.
/// Type-ahead into the composer: a key typed while the chat pane is focused but nothing that
/// takes text has the keyboard (the transcript, a button, the sidebar, the window itself) moves
/// the keyboard to the composer and types there, as a chat app does. Shortcuts, navigation keys
/// and keys meant for another text input are left alone.
nonisolated enum ChatComposerTypeAhead {
    /// Whether a key press with these `characters` and `modifiers` goes to the composer.
    /// `responderTakesText` is true when the keyboard is in a text field, editor, terminal or
    /// web page, which keeps its keys.
    static func redirects(
        characters: String, modifiers: ChatComposerModifiers, paneFocused: Bool, composerEditable: Bool,
        responderTakesText: Bool
    ) -> Bool {
        guard paneFocused, composerEditable, !responderTakesText else { return false }
        guard modifiers.isDisjoint(with: [.command, .control]) else { return false }
        return isTyping(characters)
    }

    /// Whether a Tab press with these `modifiers` steps the composer's mode from outside it:
    /// Shift+Tab does what it does in the composer (`ChatComposerKeyHandling`), under the same
    /// conditions as typed text, when the composer has modes to step.
    static func cyclesMode(
        isTab: Bool, modifiers: ChatComposerModifiers, paneFocused: Bool, composerEditable: Bool,
        canCycle: Bool, responderTakesText: Bool
    ) -> Bool {
        guard isTab, canCycle, paneFocused, composerEditable, !responderTakesText else { return false }
        return ChatComposerKeyHandling.action(
            for: .tab, modifiers: modifiers, hasMarkedText: false, completionOpen: false) == .cycleMode
    }

    /// Printable text. A lone space is left to the focused control (it presses buttons), and
    /// control characters and the function-key range (arrows, F-keys, Home, End) are not text.
    static func isTyping(_ characters: String) -> Bool {
        guard !characters.isEmpty, characters != " " else { return false }
        return characters.unicodeScalars.allSatisfy { scalar in
            !(scalar.value < 0x20 || scalar.value == 0x7F || (0xF700...0xF8FF).contains(scalar.value))
        }
    }
}

nonisolated enum ChatComposerHardwareKeys {
    nonisolated struct Press: Equatable, Sendable {
        let key: ChatComposerKey
        let modifiers: ChatComposerModifiers
        init(_ key: ChatComposerKey, _ modifiers: ChatComposerModifiers = []) {
            self.key = key
            self.modifiers = modifiers
        }
    }

    /// Return (plain, Shift, Option, Command); the menu's keys while it is open; Escape when the
    /// chat uses it; Shift+Tab when the agent has a mode order or a menu is open; and
    /// Control+Shift+Tab to leave the composer. Nothing while an input method is composing.
    static func claimed(composing: Bool, completionOpen: Bool, handlesEscape: Bool, handlesModeCycle: Bool) -> [Press] {
        guard !composing else { return [] }
        var presses = [Press(.returnKey), Press(.returnKey, .shift), Press(.returnKey, .option), Press(.returnKey, .command)]
        if completionOpen {
            presses += [Press(.tab), Press(.upArrow), Press(.downArrow), Press(.escape)]
        } else if handlesEscape {
            presses.append(Press(.escape))
        }
        if handlesModeCycle || completionOpen { presses.append(Press(.tab, .shift)) }
        presses.append(Press(.tab, [.shift, .control]))
        return presses
    }

    /// What a claimed key types when the composer leaves it alone: Return a line break, a
    /// plain Tab a tab; nil for the rest.
    static func fallbackText(_ press: Press) -> String? {
        switch press.key {
        case .returnKey: return "\n"
        case .tab where press.modifiers.isEmpty: return "\t"
        default: return nil
        }
    }
}

/// An open `/` or `@` completion: what the user has typed after the trigger character, and the
/// span (UTF-16, trigger included) that choosing a row replaces.
nonisolated struct ChatComposerTrigger: Equatable, Sendable {
    nonisolated enum Kind: Equatable, Sendable {
        /// `/` at the start of the message: commands, skills and saved prompts.
        case command
        /// `/` later in the message: skills.
        case skill
        /// `@` at the start of a word: files.
        case mention
    }

    let kind: Kind
    let query: String
    let range: NSRange

    /// The trigger the cursor is in, if any. `cursor` is a UTF-16 offset, as text views report it.
    ///
    /// Both triggers open at the start of a word. A second slash or backslash makes it a path.
    /// The query runs from the trigger to the cursor and must not contain whitespace.
    static func find(in text: String, cursor: Int) -> ChatComposerTrigger? {
        let string = text as NSString
        guard cursor > 0, cursor <= string.length else { return nil }
        // The word the cursor ends: back to the previous whitespace or the start.
        var start = cursor
        while start > 0, !isWhitespace(string.character(at: start - 1)) { start -= 1 }
        guard start < cursor else { return nil }
        let range = NSRange(location: start, length: cursor - start)
        let query = string.substring(with: NSRange(location: start + 1, length: cursor - start - 1))
        switch string.character(at: start) {
        case slash:
            var end = start + 1
            while end < string.length, !isWhitespace(string.character(at: end)) { end += 1 }
            let token = string.substring(with: NSRange(location: start + 1, length: end - start - 1))
            guard !token.contains("/"), !token.contains("\\") else { return nil }
            if start == 0 { return ChatComposerTrigger(kind: .command, query: query, range: range) }
            guard query.range(of: #"[^\p{L}\p{M}\p{N}_:-]"#, options: .regularExpression) == nil else { return nil }
            // A colon can be typed as part of a namespaced skill. After the caret it can belong to prose.
            let boundary = string.range(
                of: #"[^\p{L}\p{M}\p{N}_-]"#, options: .regularExpression,
                range: NSRange(location: cursor, length: end - cursor))
            if boundary.location != NSNotFound { end = boundary.location }
            return ChatComposerTrigger(
                kind: .skill, query: query, range: NSRange(location: start, length: end - start))
        case at: return ChatComposerTrigger(kind: .mention, query: query, range: range)
        default: return nil
        }
    }

    /// Replace the trigger with the selected text and move the cursor to the end of the insertion.
    func applying(_ replacement: String, to text: String) -> (text: String, cursor: Int) {
        let string = text as NSString
        guard NSMaxRange(range) <= string.length else { return (text, string.length) }
        var replacedRange = range
        var insertion = replacement
        if kind == .skill, insertion.hasSuffix(" "), NSMaxRange(range) < string.length {
            let next = string.character(at: NSMaxRange(range))
            if next == 32 {
                replacedRange.length += 1
            } else {
                insertion.removeLast()
            }
        }
        let result = string.replacingCharacters(in: replacedRange, with: insertion)
        return (result, range.location + (insertion as NSString).length)
    }

    private static let slash = UInt16(UInt8(ascii: "/"))
    private static let at = UInt16(UInt8(ascii: "@"))

    private static func isWhitespace(_ unit: UInt16) -> Bool {
        guard let scalar = Unicode.Scalar(unit) else { return false }
        return CharacterSet.whitespacesAndNewlines.contains(scalar)
    }
}
