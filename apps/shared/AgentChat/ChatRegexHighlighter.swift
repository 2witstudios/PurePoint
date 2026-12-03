import SwiftUI

/// A small keyword/string/comment/number highlighter for fenced code (CHAT-3.1).
///
/// macOS and iPad inject tree-sitter (`SyntaxHighlightManager.highlightRuns`) into
/// `ChatMarkdownCodeView`. The iPhone project does not carry the tree-sitter grammars (five are
/// local packages the macOS CI restructures, and the highlighter is built on the Mac app's editor
/// theme), so the iPhone injects this instead. It knows the families agents write most: C-like
/// languages, Swift, Rust, Go, Python, Ruby, shell, JSON, YAML and TOML.
nonisolated enum ChatRegexHighlighter {
    nonisolated enum Kind: Equatable, Sendable {
        case keyword, string, comment, number
    }

    nonisolated struct Token: Equatable, Sendable {
        let kind: Kind
        /// UTF-16 range in the code.
        let range: NSRange
    }

    /// Highlights longer than this are left plain: a paste of a whole file is still readable.
    static let maxLength = 40_000

    /// The tokens of `code` in `language` (a fence info string such as `swift` or `sh`), in
    /// order, without overlaps. An unknown language still gets strings, numbers and comments.
    static func tokens(in code: String, language: String) -> [Token] {
        let string = code as NSString
        guard string.length > 0, string.length <= maxLength else { return [] }
        let family = Family(fence: language)
        let whole = NSRange(location: 0, length: string.length)
        var tokens: [Token] = []
        // Comments and strings, left to right: whichever starts first owns its characters, so a
        // `//` inside a string stays string and a quote inside a comment stays comment. Each
        // pattern's next match is cached and searched again only once the scan has passed it.
        let spans = family.spanPatterns
        var next: [NSRange?] = spans.map { $0.1.firstMatch(in: code, range: whole)?.range }
        var position = 0
        while true {
            var best: (index: Int, range: NSRange)?
            for index in spans.indices {
                if let range = next[index], range.location < position {
                    let rest = NSRange(location: position, length: string.length - position)
                    next[index] = spans[index].1.firstMatch(in: code, range: rest)?.range
                }
                guard let range = next[index], range.length > 0 else { continue }
                if best == nil || range.location < best!.range.location { best = (index, range) }
            }
            guard let best else { break }
            tokens.append(Token(kind: spans[best.index].0, range: best.range))
            position = NSMaxRange(best.range)
        }
        // Numbers and keywords in the code between them.
        var covered = IndexSet()
        for token in tokens { covered.insert(integersIn: token.range.location..<NSMaxRange(token.range)) }
        for (kind, pattern) in family.wordPatterns {
            for match in pattern.matches(in: code, range: whole) where match.range.length > 0 {
                let span = IndexSet(integersIn: match.range.location..<NSMaxRange(match.range))
                guard covered.intersection(span).isEmpty else { continue }
                covered.formUnion(span)
                tokens.append(Token(kind: kind, range: match.range))
            }
        }
        return tokens.sorted { $0.range.location < $1.range.location }
    }

    /// `code` with token colors, or nil when nothing was highlighted.
    static func attributed(_ code: String, language: String) -> AttributedString? {
        let tokens = tokens(in: code, language: language)
        guard !tokens.isEmpty else { return nil }
        var result = AttributedString(code)
        for token in tokens {
            guard let range = Range(token.range, in: result) else { continue }
            result[range][AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = color(token.kind)
        }
        return result
    }

    /// The editor's syntax colors (`EditorTheme`), so chat code reads like the code editor.
    static func color(_ kind: Kind) -> Color {
        switch kind {
        case .keyword: return AgentChatTheme.adaptive(dark: (0.72, 0.53, 0.86, 1.0), light: (0.48, 0.25, 0.64, 1.0))
        case .string: return AgentChatTheme.adaptive(dark: (0.43, 0.68, 0.47, 1.0), light: (0.18, 0.49, 0.20, 1.0))
        case .comment: return AgentChatTheme.adaptive(dark: (0.50, 0.50, 0.52, 1.0), light: (0.50, 0.50, 0.52, 1.0))
        case .number: return AgentChatTheme.adaptive(dark: (0.79, 0.67, 0.40, 1.0), light: (0.55, 0.43, 0.12, 1.0))
        }
    }

    // MARK: - Language families

    private enum Family {
        case cLike, swift, rust, go, python, ruby, shell, json, yaml, toml, other

        init(fence: String) {
            switch fence.lowercased().split(separator: " ").first.map(String.init) ?? "" {
            case "c", "h", "cpp", "c++", "cc", "hpp", "java", "kotlin", "kt", "cs", "csharp", "scala",
                "js", "javascript", "jsx", "mjs", "cjs", "ts", "typescript", "tsx", "php", "dart":
                self = .cLike
            case "swift": self = .swift
            case "rs", "rust": self = .rust
            case "go", "golang": self = .go
            case "py", "python", "python3": self = .python
            case "rb", "ruby": self = .ruby
            case "sh", "bash", "zsh", "shell", "console", "fish", "dockerfile", "makefile": self = .shell
            case "json", "jsonc", "json5": self = .json
            case "yml", "yaml": self = .yaml
            case "toml", "ini": self = .toml
            default: self = .other
            }
        }

        var lineComment: String? {
            switch self {
            case .cLike, .swift, .rust, .go, .other: return "//"
            case .python, .ruby, .shell, .yaml, .toml: return "#"
            case .json: return nil
            }
        }

        var keywords: [String] {
            switch self {
            case .cLike:
                return [
                    "abstract", "async", "await", "break", "case", "catch", "class", "const", "continue", "default",
                    "delete", "do", "else", "enum", "export", "extends", "false", "final", "finally", "for",
                    "function", "if", "implements", "import", "in", "instanceof", "interface", "let", "new", "null",
                    "of", "package", "private", "protected", "public", "return", "static", "struct", "super",
                    "switch", "this", "throw", "throws", "true", "try", "type", "typeof", "undefined", "var",
                    "void", "while", "yield", "int", "char", "bool", "auto", "namespace", "using",
                ]
            case .swift:
                return [
                    "actor", "as", "async", "await", "break", "case", "catch", "class", "continue", "default",
                    "defer", "do", "else", "enum", "extension", "false", "fileprivate", "for", "func", "guard",
                    "if", "import", "in", "init", "inout", "internal", "is", "let", "nil", "nonisolated",
                    "private", "protocol", "public", "repeat", "return", "self", "Self", "some", "any", "static",
                    "struct", "super", "switch", "throw", "throws", "true", "try", "typealias", "var", "where",
                    "while",
                ]
            case .rust:
                return [
                    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
                    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
                    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe",
                    "use", "where", "while",
                ]
            case .go:
                return [
                    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
                    "false", "for", "func", "go", "goto", "if", "import", "interface", "map", "nil", "package",
                    "range", "return", "select", "struct", "switch", "true", "type", "var",
                ]
            case .python:
                return [
                    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
                    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
                    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "self", "True", "try",
                    "while", "with", "yield",
                ]
            case .ruby:
                return [
                    "begin", "break", "case", "class", "def", "do", "else", "elsif", "end", "ensure", "false",
                    "for", "if", "in", "module", "next", "nil", "not", "or", "and", "require", "rescue", "return",
                    "self", "super", "then", "true", "unless", "until", "when", "while", "yield",
                ]
            case .shell:
                return [
                    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in",
                    "local", "return", "then", "until", "while", "set", "unset", "cd", "echo", "exit",
                ]
            case .json, .yaml, .toml: return ["true", "false", "null", "yes", "no"]
            case .other: return []
            }
        }

        /// Comment and string patterns; of two starting at the same place, the earlier one wins.
        var spanPatterns: [(Kind, NSRegularExpression)] {
            var result: [(Kind, NSRegularExpression)] = []
            func add(_ kind: Kind, _ pattern: String) {
                if let regex = try? NSRegularExpression(pattern: pattern) { result.append((kind, regex)) }
            }
            switch self {
            case .cLike, .swift, .rust, .go, .other: add(.comment, #"/\*[\s\S]*?(\*/|\z)"#)
            case .python: add(.string, #"(\"\"\"[\s\S]*?(\"\"\"|\z)|'''[\s\S]*?('''|\z))"#)
            default: break
            }
            if let lineComment {
                // `#` only starts a comment at a word boundary, so `$#` and `a#b` stay text.
                let marker = NSRegularExpression.escapedPattern(for: lineComment)
                add(.comment, lineComment == "#" ? #"(?<![\w$])\#(marker).*"# : #"\#(marker).*"#)
            }
            add(.string, #""(?:[^"\\\n]|\\.)*"?"#)
            if self != .rust && self != .json {
                // Rust's `'a` lifetimes are not strings.
                add(.string, #"'(?:[^'\\\n]|\\.)*'"#)
            }
            if self == .cLike || self == .go || self == .shell { add(.string, #"`[^`]*`?"#) }
            return result
        }

        /// Number and keyword patterns, matched only outside comments and strings.
        var wordPatterns: [(Kind, NSRegularExpression)] {
            var result: [(Kind, NSRegularExpression)] = []
            func add(_ kind: Kind, _ pattern: String) {
                if let regex = try? NSRegularExpression(pattern: pattern) { result.append((kind, regex)) }
            }
            add(.number, #"\b(?:0[xX][0-9a-fA-F_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)\b"#)
            if !keywords.isEmpty {
                add(.keyword, #"\b(?:"# + keywords.map(NSRegularExpression.escapedPattern(for:)).joined(separator: "|") + #")\b"#)
            }
            return result
        }
    }
}

extension ChatCodeHighlighter {
    /// The shared regex highlighter: the iPhone's code highlighting.
    static let regex = ChatCodeHighlighter { code, language in
        ChatRegexHighlighter.attributed(code, language: language)
    }
}
