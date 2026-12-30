import CryptoKit
import Foundation

// A question that this device's own signature answers (HAND-5.3): a tool on a Windows PC writes it,
// and checks the answer itself. The bytes are the contract's, thirdhand's docs/questions.md, part 7.
// Nothing here holds a secret.

/// Base64url without padding, and only as an encoder writes it: one text for each value.
nonisolated enum Base64URL {
    static func encode(_ data: Data) -> String {
        data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }

    static func decode(_ text: String) -> Data? {
        let plain = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        let padded = plain + String(repeating: "=", count: (4 - plain.utf8.count % 4) % 4)
        guard let data = Data(base64Encoded: padded), encode(data) == text else { return nil }
        return data
    }
}

/// The public half of a key that signs answers.
nonisolated enum SigningKeyID {
    /// SHA-256 of the point (65 bytes), as a question names the phones that can answer it.
    static func of(point: Data) -> String { Base64URL.encode(Data(SHA256.hash(data: point))) }

    /// What the person compares with the PC: the first 10 bytes of SHA-256 over the contract's words
    /// and the point, in base32, in four groups of four.
    static func code(point: Data) -> [String] {
        let hash = SHA256.hash(data: Data("dev.thirdhand/connect/1\0".utf8) + point)
        let letters = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")
        var code: [Character] = []
        var (held, bits) = (0, 0)
        for byte in hash.prefix(10) {
            held = held << 8 | Int(byte)
            bits += 8
            while bits >= 5 {
                bits -= 5
                code.append(letters[held >> bits & 31])
            }
            held &= 1 << bits - 1
        }
        return stride(from: 0, to: code.count, by: 4).map { String(code[$0..<min($0 + 4, code.count)]) }
    }
}

/// One question, read once: what is shown and what is signed come from the same bytes.
nonisolated struct SignedQuestion: Equatable, Sendable {
    /// An answer that allows something, by the word it has on the way.
    enum Allow: String, CaseIterable, Sendable {
        case once, job

        fileprivate var number: UInt8 {
            switch self {
            case .once: 1
            case .job: 2
            }
        }
    }

    /// As the tool wrote it.
    let bytes: Data
    let id: String
    let computer: String
    let heading: String
    let words: [String]
    let offers: [Allow]

    static let longest = 16_384

    /// Nil unless all of it is as the contract has it: a question that isn't understood isn't shown.
    init?(text: String) {
        guard text.utf8.count <= Self.longest * 4 / 3 + 1, let bytes = Base64URL.decode(text), bytes.count <= Self.longest,
              var fields = StrictObject(bytes)?.fields,
              case .number(1)? = fields.take("v"),
              case let .text(id)? = fields.take("id"), Base64URL.decode(id)?.count == 32,
              // As thirdhand counts them: a person's idea of a character can hold many.
              case let .text(computer)? = fields.take("computer"), (1...60).contains(computer.unicodeScalars.count),
              case let .text(heading)? = fields.take("heading"), !heading.isEmpty,
              case let .texts(words)? = fields.take("words"), !words.isEmpty,
              case let .texts(offered)? = fields.take("offers"),
              case let .number(seconds)? = fields.take("seconds"), (1...600).contains(seconds),
              case let .number(ends)? = fields.take("ends"), ends > 0,
              fields.isEmpty
        else { return nil }
        let offers = offered.compactMap { word in Allow.allCases.first { Array($0.rawValue.utf8) == Array(word.utf8) } }
        guard offers.count == offered.count, offers == [.once] || offers == [.once, .job] else { return nil }
        self.bytes = bytes
        (self.id, self.computer, self.heading, self.words, self.offers) = (id, computer, heading, words, offers)
    }

    /// What is signed for `allow`: the contract's words, the hash of the question and the answer, 56 bytes.
    func signs(_ allow: Allow) -> Data {
        Data("dev.thirdhand/answer/1\0".utf8) + Data(SHA256.hash(data: bytes)) + Data([allow.number])
    }

    /// `text` in one line, with a mark for whatever nobody would see or could tell apart: `visible` in
    /// pu-core's roles/computer.rs, with one file of samples for both. Marks also what this device's
    /// tables don't know.
    static func exactly(_ text: String) -> String {
        var seen = String.UnicodeScalarView()
        var before: Unicode.Scalar = " "
        let all = Array(text.unicodeScalars)
        for (at, scalar) in all.enumerated() {
            let follows = before
            before = scalar
            switch scalar {
            case "\n": seen.append(contentsOf: "⟨line break⟩".unicodeScalars)
            // Many of them, or one at an end, are drawn as one or none.
            case " " where follows == " " || at == all.count - 1: seen.append(contentsOf: "⟨space⟩".unicodeScalars)
            case " ": seen.append(scalar)
            case _ where scalar == "⟨" || isHidden(scalar) || scalar.properties.isWhitespace || (shapes(scalar) && follows.isASCII):
                let number = String(scalar.value, radix: 16, uppercase: true)
                let zeros = String(repeating: "0", count: max(0, 4 - number.count))
                seen.append(contentsOf: "⟨U+\(zeros)\(number)⟩".unicodeScalars)
            default: seen.append(scalar)
            }
        }
        return String(seen)
    }

    /// What shapes the character before it, in emoji and in some scripts.
    private static func shapes(_ scalar: Unicode.Scalar) -> Bool {
        [0x200C, 0x200D].contains(scalar.value) || (0xFE00...0xFE0F).contains(scalar.value)
    }

    private static func isHidden(_ scalar: Unicode.Scalar) -> Bool {
        if shapes(scalar) { return false }
        // Drawn as nothing, though Unicode has it as a sign.
        if scalar.value == 0x2800 || scalar.properties.isDefaultIgnorableCodePoint { return true }
        return switch scalar.properties.generalCategory {
        case .control, .format, .surrogate, .privateUse, .unassigned, .lineSeparator, .paragraphSeparator: true
        default: (0x13430...0x1345F).contains(scalar.value)
        }
    }
}

/// One JSON object of whole numbers, texts and lists of texts, and nothing else. Foundation's readers
/// let too much through: they keep one of two names that are the same, and take `1.0` for a number
/// that is whole.
private nonisolated struct StrictObject {
    enum Value { case number(Int), text(String), texts([String]) }

    /// In the order they came.
    struct Fields {
        fileprivate var all: [(name: [UInt8], value: Value)] = []
        var isEmpty: Bool { all.isEmpty }

        /// Compared as bytes: Swift takes texts for the same that are written in different ones.
        mutating func take(_ name: String) -> Value? {
            guard let at = all.firstIndex(where: { $0.name == Array(name.utf8) }) else { return nil }
            return all.remove(at: at).value
        }
    }

    private(set) var fields = Fields()
    private let bytes: [UInt8]
    private var at = 0

    init?(_ data: Data) {
        bytes = Array(data)
        guard next("{") else { return nil }
        repeat {
            guard let name = text().map({ Array($0.utf8) }), !fields.all.contains(where: { $0.name == name }),
                  next(":"), let value = value()
            else { return nil }
            fields.all.append((name, value))
        } while next(",")
        guard next("}") else { return nil }
        skipBlanks()
        guard at == bytes.count else { return nil }
    }

    private mutating func skipBlanks() {
        while at < bytes.count, [0x20, 0x09, 0x0A, 0x0D].contains(bytes[at]) { at += 1 }
    }

    private mutating func next(_ sign: Unicode.Scalar) -> Bool {
        skipBlanks()
        guard at < bytes.count, bytes[at] == UInt8(ascii: sign) else { return false }
        at += 1
        return true
    }

    private mutating func value() -> Value? {
        skipBlanks()
        guard at < bytes.count else { return nil }
        switch bytes[at] {
        case UInt8(ascii: "\""): return text().map(Value.text)
        case UInt8(ascii: "["):
            at += 1
            var texts: [String] = []
            if next("]") { return .texts(texts) }
            repeat {
                guard let one = text() else { return nil }
                texts.append(one)
            } while next(",")
            return next("]") ? .texts(texts) : nil
        default:
            let digits = bytes[at...].prefix { (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) }
            guard let first = digits.first, first != UInt8(ascii: "0") || digits.count == 1 else { return nil }
            at = digits.endIndex
            return Int(String(decoding: digits, as: UTF8.self)).map(Value.number)
        }
    }

    private mutating func text() -> String? {
        guard next("\"") else { return nil }
        var said: [UInt8] = []
        while at < bytes.count {
            let byte = bytes[at]
            at += 1
            switch byte {
            case UInt8(ascii: "\""):
                // Repaired text is no longer what stood there.
                let text = String(decoding: said, as: UTF8.self)
                return Array(text.utf8) == said ? text : nil
            case UInt8(ascii: "\\"):
                guard let scalar = escaped() else { return nil }
                said.append(contentsOf: Array(String(scalar).utf8))
            case 0..<0x20: return nil
            default: said.append(byte)
            }
        }
        return nil
    }

    /// What stands after a backslash. No NUL, and no half of a pair.
    private mutating func escaped() -> Unicode.Scalar? {
        guard at < bytes.count else { return nil }
        let byte = bytes[at]
        at += 1
        switch byte {
        case UInt8(ascii: "\""), UInt8(ascii: "\\"), UInt8(ascii: "/"): return Unicode.Scalar(byte)
        case UInt8(ascii: "b"): return "\u{8}"
        case UInt8(ascii: "f"): return "\u{C}"
        case UInt8(ascii: "n"): return "\n"
        case UInt8(ascii: "r"): return "\r"
        case UInt8(ascii: "t"): return "\t"
        case UInt8(ascii: "u"):
            guard let unit = unit(), unit != 0 else { return nil }
            guard (0xD800..<0xDC00).contains(unit) else { return Unicode.Scalar(unit) }
            guard bytes[at...].starts(with: Array("\\u".utf8)) else { return nil }
            at += 2
            guard let low = self.unit(), (0xDC00..<0xE000).contains(low) else { return nil }
            return Unicode.Scalar(0x10000 + (unit - 0xD800) << 10 + (low - 0xDC00))
        default: return nil
        }
    }

    private mutating func unit() -> UInt32? {
        let digits = bytes[at...].prefix(4)
        guard digits.count == 4, digits.allSatisfy({ Character(Unicode.Scalar($0)).isHexDigit }) else { return nil }
        at += 4
        return UInt32(String(decoding: digits, as: UTF8.self), radix: 16)
    }
}
