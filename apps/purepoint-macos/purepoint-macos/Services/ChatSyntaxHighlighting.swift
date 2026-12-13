import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

extension ChatCodeHighlighter {
    /// Two-stage Tree-sitter highlighting for chat code blocks:
    /// Stage 1 tokenizes off the main actor into `SyntaxTokenCache`;
    /// Stage 2 applies presentation colors on `@MainActor` (instant on cache hit and theme-reactive).
    static let treeSitter = ChatCodeHighlighter(
        cached: { code, fence in
            guard let language = EditorLanguage(fence: fence),
                let tokens = SyntaxHighlightManager.cachedTokens(in: code, language: language)
            else { return nil }
            return ChatSyntaxHighlighting.attributed(code, tokens: tokens)
        },
        async: { code, fence in
            guard let language = EditorLanguage(fence: fence) else { return nil }
            let tokens = await Task.detached(priority: .userInitiated) {
                SyntaxHighlightManager.tokenize(in: code, language: language)
            }.value
            guard !Task.isCancelled else { return nil }
            return await MainActor.run {
                ChatSyntaxHighlighting.attributed(code, tokens: tokens)
            }
        },
        sync: { code, fence in
            guard let language = EditorLanguage(fence: fence) else { return nil }
            return ChatSyntaxHighlighting.attributed(
                code, tokens: SyntaxHighlightManager.tokenize(in: code, language: language))
        }
    )
}

enum ChatSyntaxHighlighting {
    /// `code` colored by `runs`, or nil when there are none (unknown language, too large).
    static func attributed(_ code: String, runs: [SyntaxHighlightManager.HighlightRun]) -> AttributedString? {
        guard !runs.isEmpty else { return nil }
        var result = AttributedString(code)
        for run in runs {
            guard let color = run.attributes[.foregroundColor] as? NSColor,
                let range = Range(run.range, in: result)
            else { continue }
            result[range].foregroundColor = Color(nsColor: color)
        }
        return result
    }

    /// Stage 2 (`@MainActor`): turns cached `SyntaxToken` ranges into colored `AttributedString`.
    @MainActor
    static func attributed(_ code: String, tokens: [SyntaxToken]) -> AttributedString? {
        guard !tokens.isEmpty else { return nil }
        var result = AttributedString(code)
        for token in tokens {
            guard let range = Range(token.range, in: result) else { continue }
            result[range].foregroundColor = Color(nsColor: SyntaxHighlightManager.color(for: token.kind))
        }
        return result
    }
}

extension EditorLanguage {
    /// The language a Markdown fence names (`swift`, `rs`, `bash`, `tsx`), or nil for none or
    /// plain text.
    nonisolated init?(fence: String) {
        let name = fence.lowercased().split(separator: " ").first.map(String.init) ?? ""
        guard !name.isEmpty else { return nil }
        let aliases: [String: EditorLanguage] = [
            "sh": .shell, "bash": .shell, "zsh": .shell, "console": .shell, "shell": .shell,
            "js": .javascript, "ts": .typescript, "py": .python, "rs": .rust, "rb": .ruby,
            "yml": .yaml, "md": .markdown, "c++": .cpp, "cs": .csharp, "golang": .go,
        ]
        let language = aliases[name] ?? EditorLanguage(rawValue: name) ?? EditorLanguage.detect(from: "code.\(name)")
        guard language != .plaintext else { return nil }
        self = language
    }
}
