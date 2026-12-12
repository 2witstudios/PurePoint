import XCTest

final class ChatMarkdownTests: XCTestCase {
    func testGivenMultilineReplyShouldPreserveLinesAndSeparateParagraphs() {
        XCTAssertEqual(ChatMarkdown.parse("First\nsecond\n\nThird"), [.paragraph("First\nsecond"), .paragraph("Third")])
    }
    func testGivenStructuredReplyShouldRenderHeadingsTasksAndNestedLists() {
        XCTAssertEqual(ChatMarkdown.parse("## Plan\n\n3. Ship\n   - [x] Desktop\n   - [ ] Phone"), [
            .heading(level: 2, text: "Plan"),
            .listItem(depth: 0, marker: "3.", checked: nil, text: "Ship"),
            .listItem(depth: 1, marker: "•", checked: true, text: "Desktop"),
            .listItem(depth: 1, marker: "•", checked: false, text: "Phone")])
    }
    func testGivenStreamingFenceShouldRetainCodeAndRespectFenceLength() {
        XCTAssertEqual(ChatMarkdown.parse("````swift\n```\nlet x = 1"), [.code(language: "swift", text: "```\nlet x = 1")])
        XCTAssertEqual(ChatMarkdown.parse("~~~sh\necho hi\n~~~\nDone"), [.code(language: "sh", text: "echo hi"), .paragraph("Done")])
    }
    func testGivenTableShouldKeepEscapedPipesAndCodeCells() {
        XCTAssertEqual(ChatMarkdown.parse("| Name | Value |\n| :--- | ---: |\n| a\\|b | `x|y` |"), [
            .table(headers: ["Name", "Value"], alignments: [.leading, .trailing], rows: [["a|b", "`x|y`"]])])
    }
    func testGivenWindowsLineEndingsShouldRenderParagraphsNormally() {
        XCTAssertEqual(ChatMarkdown.parse("First\r\nsecond\r\n\r\nThird"), [.paragraph("First\nsecond"), .paragraph("Third")])
    }
    func testGivenEmptyCodeFenceShouldRetainItsCopyablePanel() {
        XCTAssertEqual(ChatMarkdown.parse("```swift\n```"), [.code(language: "swift", text: "")])
    }
    func testGivenShortTableRowsShouldRetainColumnPositions() {
        XCTAssertEqual(ChatMarkdown.parse("A | B | C\n--- | --- | ---\nfirst | second"), [.table(headers: ["A", "B", "C"], alignments: [.leading, .leading, .leading], rows: [["first", "second", ""]])])
    }
    func testGivenImageReplyShouldExposeAnAccessibleRemoteImage() {
        XCTAssertEqual(ChatMarkdown.parse("![Release preview](https://example.com/preview.png)"), [.image(alt: "Release preview", url: URL(string: "https://example.com/preview.png")!)])
        XCTAssertEqual(ChatMarkdown.parse("![private](file:///tmp/private.png)"), [.paragraph("![private](file:///tmp/private.png)")])
    }
    func testGivenListWithCodeShouldRenderItsNestedPanelAndKeepCodeWhitespace() {
        XCTAssertEqual(ChatMarkdown.parse("1. Run this:\n   ```swift\n   if ready {\n       run()\n   }\n   ```\n2. Continue"), [
            .listItem(depth: 0, marker: "1.", checked: nil, text: "Run this:"),
            .listContinuation(depth: 1, blocks: [.code(language: "swift", text: "if ready {\n    run()\n}")]),
            .listItem(depth: 0, marker: "2.", checked: nil, text: "Continue")])
    }
    func testGivenListWithQuotedAdviceShouldRenderItsQuote() {
        XCTAssertEqual(ChatMarkdown.parse("- Check this:\n  > **Keep it readable.**\n- Done"), [
            .listItem(depth: 0, marker: "•", checked: nil, text: "Check this:"),
            .listContinuation(depth: 1, blocks: [.quote([.paragraph("**Keep it readable.**")])]),
            .listItem(depth: 0, marker: "•", checked: nil, text: "Done")])
    }
    func testGivenQuotedReplyShouldKeepItsStructure() {
        XCTAssertEqual(ChatMarkdown.parse("> ## Note\n> Text\n\n---"), [.quote([.heading(level: 2, text: "Note"), .paragraph("Text")]), .rule])
    }
    func testGivenIndentedListContinuationShouldKeepItWithItsItem() {
        XCTAssertEqual(ChatMarkdown.parse("- First\n  continued\n- Second"), [
            .listItem(depth: 0, marker: "•", checked: nil, text: "First\ncontinued"),
            .listItem(depth: 0, marker: "•", checked: nil, text: "Second")])
    }
    func testGivenDeepQuotesShouldBoundNestingAndRetainRemainingText() {
        let source = String(repeating: ">", count: 3_000) + " text"
        var blocks = ChatMarkdown.parse(source)
        var depth = 0
        while case .quote(let nested) = blocks.first {
            depth += 1
            blocks = nested
        }
        XCTAssertEqual(depth, 32)
        XCTAssertEqual(blocks, [.paragraph(String(repeating: ">", count: 2_968) + " text")])
    }
    func testGivenTableCodeSpanShouldMatchDelimiterLength() {
        XCTAssertEqual(ChatMarkdown.parse("A | B\n--- | ---\n``x|y`` | end"), [
            .table(headers: ["A", "B"], alignments: [.leading, .leading], rows: [["``x|y``", "end"]])])
        XCTAssertEqual(ChatMarkdown.cells("``x`|y`` | end"), ["``x`|y``", "end"])
        XCTAssertEqual(ChatMarkdown.cells("`unfinished | end"), ["`unfinished", "end"])
    }

    func testGivenCancelledParseShouldDiscardObsoleteReply() async {
        let result = await Task.detached {
            withUnsafeCurrentTask { $0?.cancel() }
            return ChatMarkdown.parse(String(repeating: "Long obsolete reply\n", count: 10_000))
        }.value
        XCTAssertTrue(result.isEmpty)
    }

    func testGivenDocumentShouldPrepareInlineContentForNestedBlocksAndTables() {
        let document = ChatMarkdown.document("# **Heading**\n> - *Nested*\n\nA | B\n--- | ---\n`code` | [safe](https://example.com)\n\n[unsafe](file:///tmp/private)")
        XCTAssertEqual(String(document.inlineContent["**Heading**"]!.characters), "Heading")
        XCTAssertEqual(String(document.inlineContent["*Nested*"]!.characters), "Nested")
        XCTAssertEqual(String(document.inlineContent["`code`"]!.characters), "code")
        XCTAssertEqual(document.inlineContent["[safe](https://example.com)"]!.runs.first?.link, URL(string: "https://example.com"))
        XCTAssertNil(document.inlineContent["[unsafe](file:///tmp/private)"]!.runs.first?.link)
    }

    func testGivenLargeTableShouldBoundNativeGridAndExplainTruncation() {
        let header = (1...13).map { "Column \($0)" }.joined(separator: " | ")
        let delimiter = Array(repeating: "---", count: 13).joined(separator: " | ")
        let row = (1...13).map { "Cell \($0)" }.joined(separator: " | ")
        let blocks = ChatMarkdown.parse(([header, delimiter] + Array(repeating: row, count: 101)).joined(separator: "\n"))
        guard case .table(let headers, let alignments, let rows) = blocks.first else { return XCTFail("Expected table") }
        XCTAssertEqual(headers.count, 12)
        XCTAssertEqual(alignments.count, 12)
        XCTAssertEqual(rows.count, 99)
        XCTAssertTrue(rows.allSatisfy { $0.count == 12 })
        XCTAssertEqual(rows.last?.last, "Cell 12")
        XCTAssertTrue(blocks.contains(.paragraph("Table preview limited to 100 rows and 12 columns.")))
        XCTAssertEqual(blocks.last, .paragraph("Markdown preview limited to 256 blocks and 1,200 table cells."))
    }
    func testGivenCancelledQueuedPreparationShouldSkipInlineParsing() async {
        let result = await Task.detached {
            withUnsafeCurrentTask { $0?.cancel() }
            return await ChatMarkdownPreparation.shared.prepare("**obsolete**")
        }.value
        XCTAssertTrue(result.blocks.isEmpty)
        XCTAssertTrue(result.inlineContent.isEmpty)
    }

    func testGivenManyBlocksShouldBoundTheCompleteDocumentAndExplainTruncation() {
        let blocks = ChatMarkdown.parse(String(repeating: "---\n", count: 10_000))
        XCTAssertEqual(blocks.count, 257)
        XCTAssertEqual(blocks.last, .paragraph("Markdown preview limited to 256 blocks and 1,200 table cells."))
        let nested = ChatMarkdown.parse(String(repeating: "> ---\n", count: 10_000))
        guard case .quote(let children) = nested.first else { return XCTFail("Expected quote") }
        XCTAssertEqual(children.count, 255)
        XCTAssertEqual(nested.last, blocks.last)
    }
    func testGivenUnmatchedDelimiterRunsShouldRetainTableCellSeparators() {
        let cell = (1...1_000).map { String(repeating: "`", count: $0) + "x" }.joined()
        XCTAssertEqual(ChatMarkdown.cells(cell + " | end"), [cell, "end"])
    }

    func testGivenRepeatedOrderedMarkersShouldNumberConsecutiveItemsByDepth() {
        let blocks = ChatMarkdown.parse("3. First\n   1. Nested A\n   1. Nested B\n1. Second\n\n1. Third\n\nNew list:\n7. Restart")
        let markers = blocks.compactMap { block -> String? in
            guard case .listItem(_, let marker, _, _) = block else { return nil }
            return marker
        }
        XCTAssertEqual(markers, ["3.", "1.", "2.", "4.", "5.", "7."])
    }

    func testGivenSpacedRuleShouldRestartOrderedListNumbering() {
        for rule in ["* * *", "- - -"] {
            XCTAssertEqual(ChatMarkdown.parse("1. Before\n\n" + rule + "\n\n1. After"), [
                .listItem(depth: 0, marker: "1.", checked: nil, text: "Before"), .rule,
                .listItem(depth: 0, marker: "1.", checked: nil, text: "After")])
        }
    }

    func testGivenExactBlockBudgetShouldAvoidFalseTruncationAndCountContainers() {
        let exact = ChatMarkdown.parse(String(repeating: "---\n", count: 256))
        XCTAssertEqual(exact.count, 256)
        XCTAssertTrue(exact.allSatisfy { $0 == .rule })
        let source = String(repeating: "---\n", count: 253) + "- Item\n  > Advice\nAfter"
        let blocks = ChatMarkdown.parse(source)
        XCTAssertEqual(blocks.count, 256)
        XCTAssertEqual(blocks.last, .paragraph("Markdown preview limited to 256 blocks and 1,200 table cells."))
    }

    func testGivenTruncatedTableShouldRetainFollowingConclusion() {
        let header = Array(repeating: "Column", count: 12).joined(separator: " | ")
        let delimiter = Array(repeating: "---", count: 12).joined(separator: " | ")
        let row = Array(repeating: "Cell", count: 12).joined(separator: " | ")
        let source = ([header, delimiter] + Array(repeating: row, count: 100) + ["", "Important conclusion.", "", header, delimiter, row, "", "Final advice."]).joined(separator: "\n")
        let blocks = ChatMarkdown.parse(source)
        XCTAssertTrue(blocks.contains(.paragraph("Important conclusion.")))
        XCTAssertTrue(blocks.contains(.paragraph("Final advice.")))
        XCTAssertEqual(blocks.last, .paragraph("Markdown preview limited to 256 blocks and 1,200 table cells."))
    }
    func testGivenFinalListItemShouldMergeProseWithoutAdditionalBlocks() {
        let blocks = ChatMarkdown.parse(String(repeating: "---\n", count: 255) + "- Item\n  continued")
        XCTAssertEqual(blocks.count, 256)
        XCTAssertEqual(blocks.last, .listItem(depth: 0, marker: "•", checked: nil, text: "Item\ncontinued"))
    }

}

extension ChatMarkdownTests {
    func testGivenScopedRosterShouldResolveProseAndLabelsWhileKeepingExecutableTextAndLinks() {
        let names = ["ag-f8luidyr": "River [Price]"]
        let prose = "**ag-f8luidyr** met ag-unknown1 and ag-f8luidyr-extra. See [ag-f8luidyr](https://example.com/ag-f8luidyr)."
        let code = "`pu send ag-f8luidyr`"
        let command = "pu --project /repo send ag-f8luidyr hello"
        let url = "https://example.com/?to=ag-f8luidyr"
        let source = [prose, code, command, url, "```sh\npu read ag-f8luidyr\n```"].joined(separator: "\n\n")
        let prepared = ChatMarkdown.document(source, agentNames: names)

        let content = prepared.inlineContent[prose]!
        XCTAssertTrue(String(content.characters).contains("River [Price] met ag-unknown1 and ag-f8luidyr-extra."))
        let link = content.runs.first { $0.link != nil }!
        XCTAssertEqual(String(content[link.range].characters), "River [Price]")
        XCTAssertEqual(link.link?.absoluteString, "https://example.com/ag-f8luidyr")
        XCTAssertEqual(String(prepared.inlineContent[code]!.characters), "pu send ag-f8luidyr")
        XCTAssertEqual(String(prepared.inlineContent[command]!.characters), command)
        XCTAssertEqual(String(prepared.inlineContent[url]!.characters), url)
        XCTAssertEqual(prepared.blocks.last, .code(language: "sh", text: "pu read ag-f8luidyr"))
        XCTAssertEqual(ChatAgentNameDisplay.prose("Agent ag-f8luidyr", names: names), "Agent River [Price]")
        XCTAssertEqual(ChatMarkdown.parse(source), prepared.blocks)
    }

    func testGivenStreamedReferenceShouldResolveAssembledTokenWithCurrentRoster() {
        let partial = "Checking ag-f8l"
        let assembled = partial + "uidyr."
        let names = ["ag-f8luidyr": "River"]
        func display(_ text: String, names: [String: String]) -> String {
            String(ChatMarkdown.document(text, agentNames: names).inlineContent[text]!.characters)
        }

        XCTAssertEqual(display(partial, names: names), partial)
        XCTAssertEqual(display("Check `ag-f8luidyr", names: names), "Check `ag-f8luidyr")
        XCTAssertEqual(display("Check ag-f8luidyr/path", names: names), "Check ag-f8luidyr/path")
        XCTAssertEqual(display(assembled, names: names), "Checking River.")
        XCTAssertEqual(display(assembled, names: ["ag-f8luidyr": "Renamed"]), "Checking Renamed.")
        XCTAssertEqual(display(assembled, names: [:]), assembled)
    }
    func testGivenNeighbouringParagraphsAndHeadingsShouldJoinOneSelectableSection() {
        let blocks: [ChatMarkdownBlock] = [.heading(level: 2, text: "Plan"), .paragraph("First"), .paragraph("Second")]
        XCTAssertEqual(ChatMarkdown.segments(blocks), [.prose(blocks)])
    }
    func testGivenCodeTablesImagesQuotesListsAndRulesShouldStandAloneBetweenProseRunsInOrder() {
        let image = URL(string: "https://example.com/a.png")!
        let blocks: [ChatMarkdownBlock] = [
            .paragraph("Intro"), .code(language: "sh", text: "ls"),
            .heading(level: 3, text: "Data"), .paragraph("Below"),
            .table(headers: ["A"], alignments: [.leading], rows: [["1"]]),
            .listItem(depth: 0, marker: "•", checked: nil, text: "Item"),
            .quote([.paragraph("Quoted")]), .rule, .image(alt: "", url: image), .paragraph("End")]
        XCTAssertEqual(ChatMarkdown.segments(blocks), [
            .prose([.paragraph("Intro")]), .standalone(.code(language: "sh", text: "ls")),
            .prose([.heading(level: 3, text: "Data"), .paragraph("Below")]),
            .standalone(.table(headers: ["A"], alignments: [.leading], rows: [["1"]])),
            .standalone(.listItem(depth: 0, marker: "•", checked: nil, text: "Item")),
            .standalone(.quote([.paragraph("Quoted")])), .standalone(.rule), .standalone(.image(alt: "", url: image)),
            .prose([.paragraph("End")])])
    }
    func testGivenNoBlocksShouldHaveNoSegments() {
        XCTAssertEqual(ChatMarkdown.segments([]), [])
    }
}

/// PERF-NAV-7 follow-up: a reply drawn again reuses its parse.
final class ChatMarkdownDocumentCacheTests: XCTestCase {
    func testGivenAStoredDocumentShouldHitForUnrelatedRosterChangesAndMissForReferencedAgents() {
        let cache = ChatMarkdownDocumentCache()
        let plain = "**bold** and `code`"
        let plainDoc = ChatMarkdown.document(plain)
        XCTAssertNil(cache.document(for: plain))
        cache.store(plainDoc, for: plain)
        XCTAssertEqual(cache.document(for: plain)?.blocks, plainDoc.blocks)
        // Unrelated agent in the roster must not bust the cache for a message without agent refs.
        XCTAssertEqual(cache.document(for: plain, agentNames: ["ag-abcdefgh": "Builder"])?.blocks, plainDoc.blocks)

        let referencing = "Ask ag-abcdefgh to review [docs](https://purepoint.dev)."
        let refDoc = ChatMarkdown.document(referencing, agentNames: ["ag-abcdefgh": "Builder"])
        XCTAssertEqual(refDoc.dependencies.agentIDs, ["ag-abcdefgh"])
        XCTAssertEqual(refDoc.dependencies.linkTargets, ["https://purepoint.dev"])
        cache.store(refDoc, for: referencing, agentNames: ["ag-abcdefgh": "Builder"])
        // Adding an unrelated agent still hits.
        XCTAssertNotNil(cache.document(
            for: referencing, agentNames: ["ag-abcdefgh": "Builder", "ag-zzzz9999": "Other"]))
        // Renaming the referenced agent misses.
        XCTAssertNil(cache.document(for: referencing, agentNames: ["ag-abcdefgh": "Reviewer"]))
    }

    func testGivenTheCostLimitShouldDropTheLeastRecentlyUsedFirst() {
        let cache = ChatMarkdownDocumentCache(costLimit: 11)
        for source in ["aaaa", "bbbb"] { cache.store(ChatMarkdown.document(source), for: source) }
        XCTAssertNotNil(cache.document(for: "aaaa"))
        cache.store(ChatMarkdown.document("cccc"), for: "cccc")
        XCTAssertNotNil(cache.document(for: "aaaa"))
        XCTAssertNil(cache.document(for: "bbbb"))
        XCTAssertNotNil(cache.document(for: "cccc"))
        XCTAssertLessThanOrEqual(cache.heldCost, 11)
    }

    func testGivenADocumentLargerThanTheLimitShouldStillKeepTheNewest() {
        let cache = ChatMarkdownDocumentCache(costLimit: 4)
        cache.store(ChatMarkdown.document("ab"), for: "ab")
        cache.store(ChatMarkdown.document("long reply"), for: "long reply")
        XCTAssertNotNil(cache.document(for: "long reply"))
        XCTAssertNil(cache.document(for: "ab"))
    }

    func testGivenAPreparedReplyShouldDrawFromTheSharedCacheNextTime() async {
        let source = "## \(UUID().uuidString)\n\n- one\n- two"
        XCTAssertNil(ChatMarkdownDocumentCache.shared.document(for: source))
        let prepared = await ChatMarkdownPreparation.shared.prepare(source)
        XCTAssertEqual(ChatMarkdownDocumentCache.shared.document(for: source)?.blocks, prepared.blocks)
    }
}
