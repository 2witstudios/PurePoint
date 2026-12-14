#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Neon
import SwiftTreeSitter
import TreeSitterSwift
import TreeSitterRust
import TreeSitterJavaScript
import TreeSitterTypeScript
import TreeSitterTSX
import TreeSitterPython
import TreeSitterJSON
import TreeSitterBash
import TreeSitterHTML
import TreeSitterCSS
import TreeSitterYAML
import TreeSitterTOML
import TreeSitterMarkdown
import TreeSitterMarkdownInline
import TreeSitterCPP
import TreeSitterGo
import TreeSitterRuby
import TreeSitterPHP
import TreeSitterCSharp
import TreeSitterScala
import TreeSitterHaskell
import TreeSitterLua
import TreeSitterXML

@MainActor
final class SyntaxHighlightManager {
    #if os(macOS)
    private weak var textView: NSTextView?
    #else
    private weak var textView: UITextView?
    #endif
    private var highlighter: TextViewHighlighter?
    private var currentLanguage: EditorLanguage = .plaintext
    private let fontSize: CGFloat

    private nonisolated static let maxHighlightSize = 1_000_000
    private nonisolated static let languageRegistry = SyntaxLanguageRegistry()
    private static let regularFont = NSFont.monospacedSystemFont(ofSize: 13, weight: .regular)
    private static let boldFont = NSFont.monospacedSystemFont(ofSize: 13, weight: .bold)
    #if os(macOS)
    private static let italicFont: NSFont = {
        NSFontManager.shared.convert(regularFont, toHaveTrait: .italicFontMask)
    }()

    init(textView: NSTextView, fontSize: CGFloat = 13) {
        self.textView = textView
        self.fontSize = fontSize
    }
    #else
    private static let italicFont: NSFont = {
        guard let descriptor = regularFont.fontDescriptor.withSymbolicTraits(.traitItalic) else { return regularFont }
        return NSFont(descriptor: descriptor, size: regularFont.pointSize)
    }()

    /// Highlights a TextKit 2 `UITextView` through Neon's `TextViewHighlighter`, which styles
    /// with the text layout manager's rendering attributes (the TextKit 2 counterpart of the
    /// Mac's temporary attributes).
    init(textView: UITextView, fontSize: CGFloat = 13) {
        self.textView = textView
        self.fontSize = fontSize
    }
    #endif

    func setLanguage(_ language: EditorLanguage) {
        guard language != currentLanguage else { return }
        currentLanguage = language
        rebuildHighlighter()
    }

    func invalidate() {
        rebuildHighlighter()
    }

    // MARK: - Private

    #if os(macOS)
    private func rebuildHighlighter() {
        highlighter = nil

        guard let textView else {
            clearTemporaryAttributes()
            return
        }

        if textView.string.utf8.count > Self.maxHighlightSize {
            clearTemporaryAttributes()
            return
        }

        guard let langConfig = Self.languageConfiguration(for: currentLanguage) else {
            clearTemporaryAttributes()
            return
        }

        do {
            let config = TextViewHighlighter.Configuration(
                languageConfiguration: langConfig,
                attributeProvider: { [fontSize] token in
                    var attributes = Self.attributeProvider(token)
                    if let font = attributes[.font] as? NSFont {
                        attributes[.font] = NSFontManager.shared.convert(font, toSize: fontSize)
                    }
                    return attributes
                },
                languageProvider: { name in
                    Self.languageConfigurationForInjection(name)
                },
                locationTransformer: { [weak textView] offset in
                    guard let textView, let storage = textView.textStorage else { return nil }
                    let string = storage.string as NSString
                    guard offset <= string.length else { return nil }
                    let head = string.substring(to: offset)
                    let lines = head.components(separatedBy: "\n")
                    let row = lines.count - 1
                    let col = (lines.last ?? "").utf16.count
                    return Point(row: row, column: col)
                }
            )
            highlighter = try TextViewHighlighter(textView: textView, configuration: config)
        } catch {
            clearTemporaryAttributes()
        }
    }

    private func clearTemporaryAttributes() {
        guard let textView, let layoutManager = textView.layoutManager,
            let storage = textView.textStorage, storage.length > 0
        else { return }
        let range = NSRange(location: 0, length: storage.length)
        layoutManager.removeTemporaryAttribute(.foregroundColor, forCharacterRange: range)
        layoutManager.removeTemporaryAttribute(.font, forCharacterRange: range)
    }
    #else
    private func rebuildHighlighter() {
        highlighter = nil

        guard let textView else { return }

        if textView.text.utf8.count > Self.maxHighlightSize {
            clearRenderingAttributes()
            return
        }

        guard let langConfig = Self.languageConfiguration(for: currentLanguage) else {
            clearRenderingAttributes()
            return
        }

        do {
            let config = TextViewHighlighter.Configuration(
                languageConfiguration: langConfig,
                attributeProvider: { [fontSize] token in
                    var attributes = Self.attributeProvider(token)
                    if let font = attributes[.font] as? NSFont {
                        attributes[.font] = font.withSize(fontSize)
                    }
                    return attributes
                },
                languageProvider: { name in
                    Self.languageConfigurationForInjection(name)
                },
                locationTransformer: { [weak textView] offset in
                    guard let textView else { return nil }
                    let string = textView.textStorage.string as NSString
                    guard offset <= string.length else { return nil }
                    let head = string.substring(to: offset)
                    let lines = head.components(separatedBy: "\n")
                    let row = lines.count - 1
                    let col = (lines.last ?? "").utf16.count
                    return Point(row: row, column: col)
                }
            )
            highlighter = try TextViewHighlighter(textView: textView, configuration: config)
        } catch {
            clearRenderingAttributes()
        }
    }

    private func clearRenderingAttributes() {
        guard let textView, let layoutManager = textView.textLayoutManager,
            !textView.textStorage.string.isEmpty
        else { return }
        let range = layoutManager.documentRange
        layoutManager.removeRenderingAttribute(.foregroundColor, for: range)
        layoutManager.removeRenderingAttribute(.font, for: range)
    }
    #endif

    // MARK: - Language Configuration Registry

    private nonisolated static func languageConfiguration(for language: EditorLanguage) -> LanguageConfiguration? {
        languageRegistry.configuration(for: language)
    }

    // MARK: - Language Injection Provider

    private nonisolated static func languageConfigurationForInjection(_ name: String) -> LanguageConfiguration? {
        languageRegistry.configurationForInjection(name)
    }

    // MARK: - Token Attribute Provider

    private static let attributeProvider: TokenAttributeProvider = { token in
        let name = token.name
        let color: NSColor
        let font: NSFont

        if name.hasPrefix("keyword") {
            color = EditorTheme.keyword
            font = boldFont
        } else if name.hasPrefix("string") {
            color = EditorTheme.string
            font = regularFont
        } else if name.hasPrefix("comment") {
            color = EditorTheme.comment
            font = regularFont
        } else if name.hasPrefix("number") || name.hasPrefix("float") || name.hasPrefix("integer") {
            color = EditorTheme.number
            font = regularFont
        } else if name.hasPrefix("type") || name.hasPrefix("constructor") {
            color = EditorTheme.type
            font = regularFont
        } else if name.hasPrefix("function") || name.hasPrefix("method") {
            color = EditorTheme.function
            font = regularFont
        } else if name.hasPrefix("property") || name.hasPrefix("field") {
            color = EditorTheme.property
            font = regularFont
        } else if name.hasPrefix("tag") {
            color = EditorTheme.keyword
            font = boldFont
        } else if name.hasPrefix("attribute") || name.hasPrefix("include") || name.hasPrefix("preproc") {
            color = EditorTheme.preprocessor
            font = regularFont
        } else if name.hasPrefix("variable") || name.hasPrefix("constant") {
            color = EditorTheme.type
            font = regularFont
        } else if name.hasPrefix("label") {
            color = EditorTheme.property
            font = regularFont
        } else if name.hasPrefix("operator") || name.hasPrefix("punctuation") {
            color = .secondaryLabelColor
            font = regularFont
        } else if name.hasPrefix("text.title") {
            color = EditorTheme.keyword
            font = boldFont
        } else if name.hasPrefix("text.literal") {
            color = EditorTheme.string
            font = regularFont
        } else if name.hasPrefix("text.uri") {
            color = EditorTheme.function
            font = regularFont
        } else if name.hasPrefix("text.reference") {
            color = EditorTheme.type
            font = regularFont
        } else if name.hasPrefix("text.emphasis") {
            color = .labelColor
            font = italicFont
        } else if name.hasPrefix("text.strong") {
            color = .labelColor
            font = boldFont
        } else if name.hasPrefix("text") {
            color = .labelColor
            font = regularFont
        } else {
            color = .labelColor
            font = regularFont
        }

        return [.font: font, .foregroundColor: color]
    }
}

// MARK: - Two-stage background tokenization & LRU cache

/// Pure, UI-independent syntax token classification produced off the main actor by Tree-sitter.
/// Stage 2 maps `SyntaxTokenKind` to theme colors/fonts on `@MainActor`, so theme switches never
/// re-run Tree-sitter parsing.
nonisolated enum SyntaxTokenKind: UInt8, Equatable, Hashable, Sendable {
    case keyword, string, comment, number, type, function, property, preprocessor
    case punctuation, emphasis, strong, plain

    static func classify(_ name: String) -> SyntaxTokenKind {
        if name.hasPrefix("keyword") || name.hasPrefix("tag") || name.hasPrefix("text.title") { return .keyword }
        if name.hasPrefix("string") || name.hasPrefix("text.literal") { return .string }
        if name.hasPrefix("comment") { return .comment }
        if name.hasPrefix("number") || name.hasPrefix("float") || name.hasPrefix("integer") { return .number }
        if name.hasPrefix("type") || name.hasPrefix("constructor") || name.hasPrefix("variable")
            || name.hasPrefix("constant") || name.hasPrefix("text.reference")
        {
            return .type
        }
        if name.hasPrefix("function") || name.hasPrefix("method") || name.hasPrefix("text.uri") { return .function }
        if name.hasPrefix("property") || name.hasPrefix("field") || name.hasPrefix("label") { return .property }
        if name.hasPrefix("attribute") || name.hasPrefix("include") || name.hasPrefix("preproc") { return .preprocessor }
        if name.hasPrefix("operator") || name.hasPrefix("punctuation") { return .punctuation }
        if name.hasPrefix("text.emphasis") { return .emphasis }
        if name.hasPrefix("text.strong") { return .strong }
        return .plain
    }
}

nonisolated struct SyntaxToken: Equatable, Sendable {
    let range: NSRange
    let kind: SyntaxTokenKind
}

/// Character-budgeted LRU cache of parsed Tree-sitter syntax tokens, safe from any executor.
nonisolated final class SyntaxTokenCache: @unchecked Sendable {
    static let shared = SyntaxTokenCache()
    static let defaultCostLimit = 500_000
    /// Increment if query/classification rules change.
    static let configVersion = 1

    private struct Key: Hashable {
        let code: String
        let language: EditorLanguage
        let version: Int
    }

    let costLimit: Int
    private let lock = NSLock()
    private var entries: [Key: (tokens: [SyntaxToken], used: UInt64)] = [:]
    private var clock: UInt64 = 0
    private var cost = 0

    init(costLimit: Int = SyntaxTokenCache.defaultCostLimit) {
        self.costLimit = max(1, costLimit)
    }

    func tokens(for code: String, language: EditorLanguage) -> [SyntaxToken]? {
        let key = Key(code: code, language: language, version: Self.configVersion)
        return lock.withLock {
            guard let entry = entries[key] else { return nil }
            clock += 1
            entries[key] = (entry.tokens, clock)
            return entry.tokens
        }
    }

    func store(_ tokens: [SyntaxToken], for code: String, language: EditorLanguage) {
        let key = Key(code: code, language: language, version: Self.configVersion)
        lock.withLock {
            clock += 1
            if entries.updateValue((tokens, clock), forKey: key) == nil { cost += max(1, code.utf8.count) }
            guard cost > costLimit else { return }
            for (old, _) in entries.sorted(by: { $0.value.used < $1.value.used }) where cost > costLimit * 3 / 4 {
                guard old != key else { continue }
                entries[old] = nil
                cost -= max(1, old.code.utf8.count)
            }
        }
    }
}

/// Lock-protected Tree-sitter `LanguageConfiguration` cache so background tokenizers and the
/// main-actor editor share grammars safely without blocking `@MainActor`.
private nonisolated final class SyntaxLanguageRegistry: @unchecked Sendable {
    private let lock = NSLock()
    private var configs: [EditorLanguage: LanguageConfiguration] = [:]
    private var markdownInlineConfig: LanguageConfiguration?

    func configuration(for language: EditorLanguage) -> LanguageConfiguration? {
        if let cached = lock.withLock({ configs[language] }) { return cached }
        let config = buildConfiguration(for: language)
        if let config { lock.withLock { configs[language] = config } }
        return config
    }

    func configurationForInjection(_ name: String) -> LanguageConfiguration? {
        switch name {
        case "javascript": return configuration(for: .javascript)
        case "css": return configuration(for: .css)
        case "html": return configuration(for: .html)
        case "json": return configuration(for: .json)
        case "bash": return configuration(for: .shell)
        case "python": return configuration(for: .python)
        case "typescript": return configuration(for: .typescript)
        case "yaml": return configuration(for: .yaml)
        case "toml": return configuration(for: .toml)
        case "markdown_inline":
            if let cached = lock.withLock({ markdownInlineConfig }) { return cached }
            let lang = Language(tree_sitter_markdown_inline())
            let built = try? LanguageConfiguration(
                lang, name: "MarkdownInline",
                bundleName: "TreeSitterMarkdown_TreeSitterMarkdownInline"
            )
            if let built { lock.withLock { markdownInlineConfig = built } }
            return built
        case "regex", "jsdoc": return nil
        default: return nil
        }
    }

    private func buildConfiguration(for language: EditorLanguage) -> LanguageConfiguration? {
        do {
            switch language {
            case .swift: return try LanguageConfiguration(tree_sitter_swift(), name: "Swift")
            case .rust: return try LanguageConfiguration(tree_sitter_rust(), name: "Rust")
            case .javascript: return try LanguageConfiguration(tree_sitter_javascript(), name: "JavaScript")
            case .typescript: return try makeTypeScriptConfig()
            case .tsx: return try makeTSXConfig()
            case .python: return try LanguageConfiguration(tree_sitter_python(), name: "Python")
            case .json: return try LanguageConfiguration(tree_sitter_json(), name: "JSON")
            case .shell: return try LanguageConfiguration(tree_sitter_bash(), name: "Bash")
            case .html: return try LanguageConfiguration(tree_sitter_html(), name: "HTML")
            case .css: return try LanguageConfiguration(tree_sitter_css(), name: "CSS")
            case .yaml: return try LanguageConfiguration(tree_sitter_yaml(), name: "YAML")
            case .toml: return try LanguageConfiguration(tree_sitter_toml(), name: "TOML")
            case .markdown: return try LanguageConfiguration(tree_sitter_markdown(), name: "Markdown")
            case .c: return nil
            case .cpp:
                return try LanguageConfiguration(tree_sitter_cpp(), name: "C++", bundleName: "TreeSitterCPP_TreeSitterCPP")
            case .go: return try LanguageConfiguration(tree_sitter_go(), name: "Go")
            case .ruby: return try LanguageConfiguration(tree_sitter_ruby(), name: "Ruby")
            case .php: return try LanguageConfiguration(tree_sitter_php(), name: "PHP")
            case .java: return nil
            case .csharp:
                return try LanguageConfiguration(
                    tree_sitter_c_sharp(), name: "C#", bundleName: "TreeSitterCSharp_TreeSitterCSharp")
            case .scala: return try LanguageConfiguration(tree_sitter_scala(), name: "Scala")
            case .haskell: return try LanguageConfiguration(tree_sitter_haskell(), name: "Haskell")
            case .lua: return try LanguageConfiguration(tree_sitter_lua(), name: "Lua")
            case .xml:
                guard let xmlBundle = Bundle.main.url(forResource: "TreeSitterXML_TreeSitterXML", withExtension: "bundle")
                else { return nil }
                let flat = xmlBundle.appendingPathComponent("xml", isDirectory: true)
                let xmlQueriesURL = FileManager.default.fileExists(atPath: flat.path)
                    ? flat : xmlBundle.appendingPathComponent("Contents/Resources/xml", isDirectory: true)
                return try LanguageConfiguration(tree_sitter_xml(), name: "XML", queriesURL: xmlQueriesURL)
            case .plaintext: return nil
            }
        } catch {
            return nil
        }
    }

    private func makeTypeScriptConfig() throws -> LanguageConfiguration {
        let lang = Language(tree_sitter_typescript())
        let queries = try mergedQueries(
            language: lang,
            baseBundleName: "TreeSitterJavaScript_TreeSitterJavaScript",
            overlayBundleName: "TreeSitterTypeScript_TreeSitterTypeScript")
        return LanguageConfiguration(lang, name: "TypeScript", queries: queries)
    }

    private func makeTSXConfig() throws -> LanguageConfiguration {
        let lang = Language(tree_sitter_tsx())
        let queries = try mergedQueries(
            language: lang,
            baseBundleName: "TreeSitterJavaScript_TreeSitterJavaScript",
            overlayBundleName: "TreeSitterTypeScript_TreeSitterTypeScript",
            extraBaseHighlights: ["highlights-jsx"])
        return LanguageConfiguration(lang, name: "TSX", queries: queries)
    }

    private func mergedQueries(
        language: Language, baseBundleName: String, overlayBundleName: String, extraBaseHighlights: [String] = []
    ) throws -> [Query.Definition: Query] {
        guard let baseURL = queriesDirectoryURL(for: baseBundleName),
            let overlayURL = queriesDirectoryURL(for: overlayBundleName)
        else { throw MergedQueryError.bundleNotFound }
        var queries = [Query.Definition: Query]()
        for definition: Query.Definition in [.highlights, .locals, .injections] {
            var combined = Data()
            let baseFile = baseURL.appendingPathComponent(definition.filename)
            if let data = try? Data(contentsOf: baseFile) {
                combined.append(data)
                combined.append(Data("\n".utf8))
            }
            if definition == .highlights {
                for extra in extraBaseHighlights {
                    let extraFile = baseURL.appendingPathComponent("\(extra).scm")
                    if let data = try? Data(contentsOf: extraFile) {
                        combined.append(data)
                        combined.append(Data("\n".utf8))
                    }
                }
            }
            let overlayFile = overlayURL.appendingPathComponent(definition.filename)
            if let data = try? Data(contentsOf: overlayFile) { combined.append(data) }
            if !combined.isEmpty { queries[definition] = try Query(language: language, data: combined) }
        }
        return queries
    }

    private func queriesDirectoryURL(for bundleName: String) -> URL? {
        guard let bundlePath = Bundle.main.url(forResource: bundleName, withExtension: "bundle") else { return nil }
        let short = bundlePath.appendingPathComponent("queries", isDirectory: true)
        if FileManager.default.fileExists(atPath: short.path) { return short }
        return bundlePath.appendingPathComponent("Contents/Resources/queries", isDirectory: true)
    }

    private enum MergedQueryError: Error { case bundleNotFound }
}

// MARK: - Highlight runs for views without a text view

extension SyntaxHighlightManager {
    /// One highlighted token: the attributes the text view highlighter would apply to `range`.
    struct HighlightRun {
        let range: NSRange
        let attributes: [NSAttributedString.Key: Any]
    }

    /// Cached Stage-1 token ranges if already parsed; safe from any thread.
    nonisolated static func cachedTokens(in text: String, language: EditorLanguage) -> [SyntaxToken]? {
        guard text.utf8.count <= maxHighlightSize else { return nil }
        return SyntaxTokenCache.shared.tokens(for: text, language: language)
    }

    /// Stage 1: runs Tree-sitter off the main actor into pure `SyntaxToken` ranges and stores them
    /// in `SyntaxTokenCache`. Safe to invoke from background tasks.
    nonisolated static func tokenize(in text: String, language: EditorLanguage) -> [SyntaxToken] {
        guard text.utf8.count <= maxHighlightSize else { return [] }
        if let cached = SyntaxTokenCache.shared.tokens(for: text, language: language) { return cached }
        guard let config = languageConfiguration(for: language) else { return [] }
        let tokens = ChatPerf.measure("highlight.parse") {
            tokenize(in: text, offset: 0, config: config, depth: 0)
        }
        SyntaxTokenCache.shared.store(tokens, for: text, language: language)
        return tokens
    }

    private nonisolated static func tokenize(
        in text: String, offset: Int, config: LanguageConfiguration, depth: Int
    ) -> [SyntaxToken] {
        let parser = Parser()
        guard (try? parser.setLanguage(config.language)) != nil, let tree = parser.parse(text) else { return [] }
        let context = Predicate.Context(string: text)
        var tokens: [SyntaxToken] = []
        if let query = config.queries[.highlights] {
            for highlight in query.execute(in: tree).resolve(with: context).highlights() {
                tokens.append(
                    SyntaxToken(
                        range: NSRange(location: highlight.range.location + offset, length: highlight.range.length),
                        kind: SyntaxTokenKind.classify(highlight.name)))
            }
        }
        guard depth < 3, let injections = config.queries[.injections] else { return tokens }
        let string = text as NSString
        for injection in injections.execute(in: tree).resolve(with: context).injections(with: context.textProvider) {
            guard let injected = languageConfigurationForInjection(injection.name),
                NSMaxRange(injection.range) <= string.length, injection.range.length > 0
            else { continue }
            tokens += tokenize(
                in: string.substring(with: injection.range), offset: offset + injection.range.location,
                config: injected, depth: depth + 1)
        }
        return tokens
    }

    /// Stage 2 (`@MainActor`): maps cached token ranges to platform colors and fonts.
    static func color(for kind: SyntaxTokenKind) -> NSColor {
        switch kind {
        case .keyword: return EditorTheme.keyword
        case .string: return EditorTheme.string
        case .comment: return EditorTheme.comment
        case .number: return EditorTheme.number
        case .type: return EditorTheme.type
        case .function: return EditorTheme.function
        case .property: return EditorTheme.property
        case .preprocessor: return EditorTheme.preprocessor
        case .punctuation: return .secondaryLabelColor
        case .emphasis, .strong, .plain: return .labelColor
        }
    }

    /// The highlights for `text` as attribute runs, for views that draw their own text (the
    /// iPad's Core Text code bodies, chat code blocks on macOS and iPad).
    static func highlightRuns(in text: String, language: EditorLanguage, fontSize: CGFloat) -> [HighlightRun] {
        let tokens = tokenize(in: text, language: language)
        return tokens.map { token in
            let baseFont: NSFont
            switch token.kind {
            case .keyword, .strong: baseFont = boldFont
            case .emphasis: baseFont = italicFont
            default: baseFont = regularFont
            }
            #if os(macOS)
            let sized = NSFontManager.shared.convert(baseFont, toSize: fontSize)
            #else
            let sized = baseFont.withSize(fontSize)
            #endif
            return HighlightRun(
                range: token.range,
                attributes: [.font: sized, .foregroundColor: color(for: token.kind)])
        }
    }
}
