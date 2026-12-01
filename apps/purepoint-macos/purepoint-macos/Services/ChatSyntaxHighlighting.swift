import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

extension ChatCodeHighlighter {
    /// Tree-sitter highlighting for chat code blocks on macOS and iPad: the code editor's
    /// grammars, queries and colors (`SyntaxHighlightManager.highlightRuns`).
    static let treeSitter = ChatCodeHighlighter { code, fence in
        guard let language = EditorLanguage(fence: fence) else { return nil }
        return ChatSyntaxHighlighting.attributed(
            code, runs: SyntaxHighlightManager.highlightRuns(in: code, language: language, fontSize: 13))
    }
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
}

extension EditorLanguage {
    /// The language a Markdown fence names (`swift`, `rs`, `bash`, `tsx`), or nil for none or
    /// plain text.
    init?(fence: String) {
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
