import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Testing

@testable import PurePoint

/// Chat code blocks on macOS and iPad are highlighted by tree-sitter through the
/// `ChatMarkdownCodeView` highlighter seam (CHAT-3.1).
@MainActor
struct ChatSyntaxHighlightingTests {
    @Test func fenceNamesMapToEditorLanguages() {
        #expect(EditorLanguage(fence: "swift") == .swift)
        #expect(EditorLanguage(fence: "rs") == .rust)
        #expect(EditorLanguage(fence: "bash") == .shell)
        #expect(EditorLanguage(fence: "sh") == .shell)
        #expect(EditorLanguage(fence: "TSX") == .tsx)
        #expect(EditorLanguage(fence: "json title=x") == .json)
        #expect(EditorLanguage(fence: "py") == .python)
        #expect(EditorLanguage(fence: "") == nil)
        #expect(EditorLanguage(fence: "text") == nil)
    }

    @Test func runsBecomeForegroundColors() throws {
        let runs = [
            SyntaxHighlightManager.HighlightRun(
                range: NSRange(location: 0, length: 3), attributes: [.foregroundColor: NSColor.red])
        ]
        let attributed = try #require(ChatSyntaxHighlighting.attributed("let x", runs: runs))
        #expect(String(attributed.characters) == "let x")
        let colored = attributed.runs.filter { $0.foregroundColor != nil }
        #expect(colored.count == 1)
        #expect(ChatSyntaxHighlighting.attributed("let x", runs: []) == nil)
    }

    @Test func treeSitterHighlightsSwiftAndLeavesUnknownPlain() throws {
        let highlighted = try #require(ChatCodeHighlighter.treeSitter.highlight("let value = 1\n", "swift"))
        #expect(String(highlighted.characters) == "let value = 1\n")
        #expect(highlighted.runs.contains { $0.foregroundColor != nil })
        #expect(ChatCodeHighlighter.treeSitter.highlight("hello", "") == nil)
    }

    @Test func theRegexHighlighterIsTheSharedFallback() {
        #expect(ChatCodeHighlighter.regex.highlight("let a = 1", "swift") != nil)
        #expect(ChatCodeHighlighter.plain.highlight("let a = 1", "swift") == nil)
    }
}
