import CoreGraphics
import Foundation

/// Select Element, step by step. The simulator is only read: no touch is sent and whoever
/// drives it goes on driving.
nonisolated enum SimSelection: Equatable, Sendable {
    case off
    /// The next click picks.
    case aiming
    case asking
    case picked(SimPicked)

    var isOn: Bool { self != .off }
}

/// A chat an element can go to: one in the pane's workspace.
@MainActor struct SimChat {
    let name: String
    /// The chat's agent can open the simulator's files.
    var sharesFiles = true
    /// Puts text in its message box, after what is typed there. Never sends.
    let add: (String) -> Void
}

nonisolated extension SimPicked {
    /// How much of one text from the simulator's app is told.
    static let longest = 200

    /// What Add to Chat inserts, the same in every app
    /// (`docs/reference/fixtures/sim-pick-text.json`). Only the app's own words are cleaned.
    func text(on simulator: String, withPicture: Bool) -> String {
        var line = "On \(simulator): \(element.kind)"
        if let label = Self.said(element.label) { line += " \"\(label)\"" }
        var details: [String] = []
        if let identifier = Self.said(element.identifier) { details.append("id \(identifier)") }
        if let value = Self.said(element.value) { details.append("value \"\(value)\"") }
        if !details.isEmpty { line += " (\(details.joined(separator: ", ")))" }
        line += "."
        if withPicture, !path.isEmpty { line += " Picture: \(path)" }
        return line
    }

    /// The app on the simulator wrote it, so it stays on one line and inside its quotes, and
    /// hides nothing: what cannot be seen is left out, but for the joiners that scripts and
    /// emoji need.
    static func plain(_ text: String) -> String {
        var scalars = String.UnicodeScalarView()
        var count = 0
        for scalar in text.unicodeScalars {
            if isHidden(scalar) { continue }
            if count == longest { return String(scalars) + "\u{2026}" }
            switch scalar.properties.generalCategory {
            case .control, .lineSeparator, .paragraphSeparator: scalars.append(" ")
            default: scalars.append(scalar == "\"" ? "'" : scalar)
            }
            count += 1
        }
        return String(scalars)
    }

    /// Not the two joiners, nor the two selectors that emoji use (U+FE0E and U+FE0F).
    private static func isHidden(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x200C, 0x200D: false
        case 0xFE00...0xFE0D, 0xE0000...0xE0FFF: true
        default: scalar.properties.generalCategory == .format
        }
    }

    /// Nil when there is nothing to read in it.
    static func said(_ text: String?) -> String? {
        guard let text = text.map(plain), !text.unicodeScalars.allSatisfy({ $0 == " " }) else { return nil }
        return text
    }

    /// `draft` with `text` on a line of its own after it, ready for more.
    static func draft(_ draft: String, adding text: String) -> String {
        let gap = draft.isEmpty || draft.hasSuffix("\n") ? "" : "\n"
        return draft + gap + text + "\n"
    }

    /// The chat used last, else the first one on screen, else the first.
    static func chat<Chat>(of chats: [Chat], usedAt: (Chat) -> Date?, isShown: (Chat) -> Bool) -> Chat? {
        chats.filter { usedAt($0) != nil }.max { usedAt($0)! < usedAt($1)! } ?? chats.first(where: isShown) ?? chats.first
    }
}
