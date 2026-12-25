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
        if let identifier = Self.said(element.identifier) { details.append("id \"\(identifier)\"") }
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

/// What a person types for the simulator, as the daemon takes it.
nonisolated enum SimEntry {
    /// An address or deep link. Without a scheme it is a web page, on this machine's own ports
    /// and addresses without encryption.
    static func link(_ typed: String) -> String? {
        let typed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !typed.isEmpty else { return nil }
        if let colon = typed.firstIndex(of: ":") {
            let scheme = typed[..<colon], rest = typed[typed.index(after: colon)...]
            let isScheme = scheme.first?.isASCIILetter == true
                && scheme.allSatisfy { $0.isASCIILetter || $0.isASCIIDigit || "+-.".contains($0) }
            // "localhost:3000" has a port, not a scheme.
            let port = rest.prefix { $0 != "/" && $0 != "?" && $0 != "#" }
            let isPort = !port.isEmpty && port.allSatisfy(\.isASCIIDigit) && !["tel", "sms"].contains(scheme.lowercased())
            if isScheme, !isPort { return typed }
        }
        let host = typed.prefix { !":/?#".contains($0) }
        let isLocal = host.lowercased() == "localhost" || host.allSatisfy { $0.isASCIIDigit || $0 == "." }
        return (isLocal ? "http://" : "https://") + typed
    }

    /// "37.33, -122.03", as maps copy it.
    static func location(_ typed: String) -> SimPlace? {
        let parts = typed.split { $0 == "," || $0.isWhitespace }.map { Double($0) }
        guard parts.count == 2, let latitude = parts[0], let longitude = parts[1],
            (-90...90).contains(latitude), (-180...180).contains(longitude)
        else { return nil }
        return SimPlace(latitude: latitude, longitude: longitude)
    }

    /// Whether a dropped file is an app a simulator can install.
    static func isApp(_ url: URL) -> Bool { ["app", "ipa", "apk"].contains(url.pathExtension.lowercased()) }
}

private nonisolated extension Character {
    var isASCIILetter: Bool { isASCII && isLetter }
    var isASCIIDigit: Bool { isASCII && isNumber }
}
