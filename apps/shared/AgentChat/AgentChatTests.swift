import SwiftUI
import XCTest

@testable import PurePoint

/// The shared agent chat's pure rules (CHAT-3.1): composer keys, `/` and `@` triggers, the
/// regex highlighter and the token scale. Compiled into the macOS, iPad and iPhone test
/// bundles, and run on its own by `apps/shared/AgentChat/check-agent-chat.py`.
final class AgentChatComposerTypeAheadTests: XCTestCase {
    private func redirects(
        _ characters: String, _ modifiers: ChatComposerModifiers = [], paneFocused: Bool = true,
        editable: Bool = true, takesText: Bool = false
    ) -> Bool {
        ChatComposerTypeAhead.redirects(
            characters: characters, modifiers: modifiers, paneFocused: paneFocused, composerEditable: editable,
            responderTakesText: takesText)
    }

    func testPrintableKeysGoToTheComposer() {
        XCTAssertTrue(redirects("h"))
        XCTAssertTrue(redirects("H", .shift))
        XCTAssertTrue(redirects("é", .option))
        XCTAssertTrue(redirects("/"))
        XCTAssertTrue(redirects("@", .shift))
    }

    func testShortcutsStayWithTheApp() {
        XCTAssertFalse(redirects("c", .command))
        XCTAssertFalse(redirects("a", .control))
        XCTAssertFalse(redirects("k", [.command, .shift]))
    }

    func testNavigationAndControlKeysAreNotTyping() {
        XCTAssertFalse(redirects("\u{F700}"))  // up arrow
        XCTAssertFalse(redirects("\u{F704}"))  // F1
        XCTAssertFalse(redirects("\r"))
        XCTAssertFalse(redirects("\t"))
        XCTAssertFalse(redirects("\u{1B}"))  // escape
        XCTAssertFalse(redirects("\u{7F}"))  // delete
        XCTAssertFalse(redirects(" "))
        XCTAssertFalse(redirects(""))
    }

    func testOnlyAFocusedEditableComposerTakesKeys() {
        XCTAssertFalse(redirects("h", paneFocused: false))
        XCTAssertFalse(redirects("h", editable: false))
    }

    func testAnotherTextInputKeepsItsKeys() {
        XCTAssertFalse(redirects("h", takesText: true))
    }

    private func cycles(
        _ modifiers: ChatComposerModifiers, isTab: Bool = true, paneFocused: Bool = true, editable: Bool = true,
        canCycle: Bool = true, takesText: Bool = false
    ) -> Bool {
        ChatComposerTypeAhead.cyclesMode(
            isTab: isTab, modifiers: modifiers, paneFocused: paneFocused, composerEditable: editable,
            canCycle: canCycle, responderTakesText: takesText)
    }

    func testShiftTabStepsTheModeFromOutsideTheComposer() {
        XCTAssertTrue(cycles(.shift))
    }

    func testOtherTabPressesAreLeftAlone() {
        XCTAssertFalse(cycles([]))
        XCTAssertFalse(cycles([.shift, .control]))
        XCTAssertFalse(cycles([.shift, .command]))
        XCTAssertFalse(cycles([.shift, .option]))
        XCTAssertFalse(cycles(.shift, isTab: false))
    }

    func testShiftTabStepsTheModeOnlyForAFocusedComposerWithModes() {
        XCTAssertFalse(cycles(.shift, paneFocused: false))
        XCTAssertFalse(cycles(.shift, editable: false))
        XCTAssertFalse(cycles(.shift, canCycle: false))
        XCTAssertFalse(cycles(.shift, takesText: true))
    }
}

final class AgentChatComposerKeyTests: XCTestCase {
    private func action(
        _ key: ChatComposerKey, _ modifiers: ChatComposerModifiers = [], marked: Bool = false, menu: Bool = false
    ) -> ChatComposerKeyAction {
        ChatComposerKeyHandling.action(for: key, modifiers: modifiers, hasMarkedText: marked, completionOpen: menu)
    }

    func testReturnSends() {
        XCTAssertEqual(action(.returnKey), .send)
        XCTAssertEqual(action(.returnKey, .command), .send)
    }

    func testShiftOrOptionReturnInsertsNewline() {
        XCTAssertEqual(action(.returnKey, .shift), .insertNewline)
        XCTAssertEqual(action(.returnKey, .option), .insertNewline)
        XCTAssertEqual(action(.returnKey, [.shift, .command]), .insertNewline)
    }

    func testInputMethodCompositionOwnsEveryKey() {
        for key in [ChatComposerKey.returnKey, .tab, .escape, .upArrow, .downArrow] {
            XCTAssertEqual(action(key, marked: true), .passThrough)
            XCTAssertEqual(action(key, marked: true, menu: true), .passThrough)
        }
    }

    func testOpenMenuTakesReturnTabArrowsAndEscape() {
        XCTAssertEqual(action(.returnKey, menu: true), .acceptCompletion)
        XCTAssertEqual(action(.tab, menu: true), .acceptCompletion)
        XCTAssertEqual(action(.upArrow, menu: true), .moveCompletion(-1))
        XCTAssertEqual(action(.downArrow, menu: true), .moveCompletion(1))
        XCTAssertEqual(action(.escape, menu: true), .dismissCompletion)
        XCTAssertEqual(action(.returnKey, .shift, menu: true), .insertNewline)
        XCTAssertEqual(action(.other, menu: true), .passThrough)
    }

    func testOtherKeysPassThroughWithoutAMenu() {
        for key in [ChatComposerKey.tab, .escape, .upArrow, .downArrow, .other] {
            XCTAssertEqual(action(key), .passThrough)
        }
    }

    // KEY-A: Shift+Tab steps the mode with no menu open, even with text typed; does nothing while
    // a menu is open; Control+Shift+Tab leaves the composer either way.
    func testGivenShiftTabShouldCycleTheModeOnlyWithoutAMenu() {
        XCTAssertEqual(action(.tab, .shift), .cycleMode)
        XCTAssertEqual(action(.tab, .shift, menu: true), .ignore)
        XCTAssertEqual(action(.tab, [.shift, .control]), .focusPrevious)
        XCTAssertEqual(action(.tab, [.shift, .control], menu: true), .focusPrevious)
        XCTAssertEqual(action(.tab, [.shift, .command]), .passThrough)
        XCTAssertEqual(action(.tab, .shift, marked: true), .passThrough, "an input method still owns the key")
    }
}

final class AgentChatTriggerTests: XCTestCase {
    private func find(_ text: String, _ cursor: Int? = nil) -> ChatComposerTrigger? {
        ChatComposerTrigger.find(in: text, cursor: cursor ?? (text as NSString).length)
    }

    func testSlashOpensCommandsAtTheStartAndSkillsLater() {
        XCTAssertEqual(find("/"), ChatComposerTrigger(kind: .command, query: "", range: NSRange(location: 0, length: 1)))
        XCTAssertEqual(find("/rev")?.query, "rev")
        XCTAssertEqual(find("/rev")?.kind, .command)
        XCTAssertEqual(find("see /")?.kind, .skill)
        XCTAssertEqual(find("see /rev")?.query, "rev")
        XCTAssertEqual(find("see /plugin:rev")?.query, "plugin:rev")
        XCTAssertNil(find("see /rev,then"))
        XCTAssertEqual(find("see\n/rev")?.kind, .skill)
        XCTAssertNil(find("a/b"))
        XCTAssertNil(find("see /src/main.rs", 7), "the rest of the word identifies the path")
        XCTAssertNil(find("/review now"), "a finished command with an argument is no longer completing")
    }

    func testInlineSkillReplacesTheWordAndKeepsProseAndPunctuation() {
        let draft = "Use /revie, then /sim on the diff"
        let first = find(draft, 8)!.applying("/review ", to: draft)
        XCTAssertEqual(first.text, "Use /review, then /sim on the diff")
        let second = find(first.text, 22)!.applying("/simplify ", to: first.text)
        XCTAssertEqual(second.text, "Use /review, then /simplify on the diff")
        XCTAssertEqual(second.cursor, 28)
    }

    func testInlineSkillStopsBeforePunctuationEvenWhenMoreProseFollows() throws {
        for tail in [",then continue", ": then continue", ":then continue", "—then continue"] {
            let draft = "Use /rev" + tail
            let trigger = try XCTUnwrap(find(draft, 8))
            let completion = trigger.applying("/review ", to: draft)
            XCTAssertEqual(completion.text, "Use /review" + tail)
            XCTAssertEqual(completion.cursor, 11)
        }
    }

    func testAtOpensAtTheStartOfAWord() {
        XCTAssertEqual(find("@"), ChatComposerTrigger(kind: .mention, query: "", range: NSRange(location: 0, length: 1)))
        let mention = find("look at @src/ma")
        XCTAssertEqual(mention?.kind, .mention)
        XCTAssertEqual(mention?.query, "src/ma")
        XCTAssertEqual(mention?.range, NSRange(location: 8, length: 7))
        XCTAssertEqual(find("line\n@Read")?.query, "Read")
        XCTAssertNil(find("me@example.com"), "an email address is not a mention")
        XCTAssertNil(find("@src/main.rs "), "a space ends the mention")
    }

    func testTriggerFollowsTheCursorNotTheEnd() {
        XCTAssertEqual(find("@ab and more", 3)?.query, "ab")
        XCTAssertNil(find("text", 0))
        XCTAssertNil(find("text", 99))
    }

    func testCursorIsAUTF16Offset() {
        let text = "😀 @fi"
        XCTAssertEqual(find(text)?.query, "fi")
        XCTAssertEqual(find(text)?.range, NSRange(location: 3, length: 3))
    }

    func testApplyingReplacesTheTriggerAndAddsASpace() {
        let trigger = find("check @src/ma please", 13)!
        let result = trigger.applying("@src/main.rs ", to: "check @src/ma please")
        XCTAssertEqual(result.text, "check @src/main.rs  please")
        XCTAssertEqual(result.cursor, 19)
        let command = find("/re")!.applying("/review ", to: "/re")
        XCTAssertEqual(command.text, "/review ")
        XCTAssertEqual(command.cursor, 8)
    }
}

final class AgentChatHighlighterTests: XCTestCase {
    private func kinds(_ code: String, _ language: String) -> [(ChatRegexHighlighter.Kind, String)] {
        ChatRegexHighlighter.tokens(in: code, language: language).map {
            ($0.kind, (code as NSString).substring(with: $0.range))
        }
    }

    func testSwiftKeywordsStringsNumbersAndComments() {
        let tokens = kinds("let x = \"if\" // return 1\nreturn 42", "swift")
        XCTAssertEqual(tokens.map(\.0), [.keyword, .string, .comment, .keyword, .number])
        XCTAssertEqual(tokens.map(\.1), ["let", "\"if\"", "// return 1", "return", "42"])
    }

    func testHashCommentsInScriptingLanguages() {
        XCTAssertEqual(kinds("echo $# # done", "sh").map(\.1), ["echo", "# done"])
        XCTAssertEqual(kinds("def f(): # note", "python").first?.1, "def")
        XCTAssertEqual(kinds("def f(): # note", "python").last?.0, .comment)
    }

    func testRustLifetimesAreNotStrings() {
        XCTAssertFalse(kinds("fn f<'a>(x: &'a str)", "rust").contains { $0.0 == .string })
    }

    func testTokensDoNotOverlapAndAreOrdered() {
        let code = "/* if */ let s = 'a // b' + 0x1F"
        let tokens = ChatRegexHighlighter.tokens(in: code, language: "ts")
        for (a, b) in zip(tokens, tokens.dropFirst()) {
            XCTAssertLessThanOrEqual(NSMaxRange(a.range), b.range.location)
        }
        XCTAssertEqual(tokens.map(\.kind), [.comment, .keyword, .string, .number])
    }

    func testUnknownLanguageStillGetsStringsAndNoKeywords() {
        XCTAssertEqual(kinds("let \"x\"", "brainfart").map(\.0), [.string])
    }

    func testOversizedOrEmptyCodeStaysPlain() {
        XCTAssertTrue(ChatRegexHighlighter.tokens(in: "", language: "swift").isEmpty)
        let huge = String(repeating: "let ", count: ChatRegexHighlighter.maxLength)
        XCTAssertTrue(ChatRegexHighlighter.tokens(in: huge, language: "swift").isEmpty)
        XCTAssertNil(ChatRegexHighlighter.attributed("plain words", language: "other"))
    }

    func testAttributedKeepsTheText() {
        let attributed = ChatRegexHighlighter.attributed("let a = 1", language: "swift")
        XCTAssertEqual(attributed.map { String($0.characters) }, "let a = 1")
    }
}

final class AgentChatThemeTests: XCTestCase {
    func testSpacingAndRadiusScale() {
        XCTAssertEqual(
            [
                AgentChatTheme.space4, AgentChatTheme.space8, AgentChatTheme.space12, AgentChatTheme.space16,
                AgentChatTheme.space20, AgentChatTheme.space24, AgentChatTheme.space32,
            ], [4, 8, 12, 16, 20, 24, 32])
        XCTAssertEqual(
            [
                AgentChatTheme.radius8, AgentChatTheme.radius10, AgentChatTheme.radius12, AgentChatTheme.radius14,
                AgentChatTheme.radius16, AgentChatTheme.radius20,
            ], [8, 10, 12, 14, 16, 20])
        XCTAssertGreaterThan(AgentChatTheme.radiusPill, 100)
    }

    func testBodyLineHeightIsFifteenAtOnePointFiveFive() {
        XCTAssertEqual(AgentChatTheme.bodyLineHeight, 15 * 1.55, accuracy: 0.001)
        XCTAssertEqual(AgentChatTheme.bodyLineSpacing, 8.25, accuracy: 0.001)
    }

    func testWelcomeLogoFitsItsCircle() {
        XCTAssertLessThan(AgentChatTheme.welcomeLogoSize, AgentChatTheme.welcomeLogoFrame)
    }
}
