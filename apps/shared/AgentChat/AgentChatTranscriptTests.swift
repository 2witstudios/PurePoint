import XCTest

@testable import PurePoint

// The transcript's pure rules (CHAT-3.2, CHAT-3.3): activity grouping and summaries, rows,
// durations, the diff rendering model, banner derivation and following. Compiled into the macOS,
// iPad and iPhone test bundles, and run on its own by `check-agent-chat.py`.

private func item(
    _ id: String, _ body: ConversationItemBody, status: ConversationItemStatus = .completed, turn: String? = "t1",
    parent: String? = nil, started: Int64? = nil, ended: Int64? = nil
) -> ConversationItem {
    ConversationItem(
        id: id, turnId: turn, status: status, parentItemId: parent, startedAtMs: started, endedAtMs: ended, body: body)
}

private func read(_ id: String, _ path: String = "/repo/a.swift", output: String = "", status: ConversationItemStatus = .completed) -> ConversationItem {
    item(id, .tool(name: "Read", category: "read", title: path, input: "", output: output), status: status)
}

private func search(_ id: String, _ pattern: String = "foo", output: String = "") -> ConversationItem {
    item(id, .tool(name: "Grep", category: "search", title: pattern, input: "", output: output))
}

private func command(_ id: String, _ command: String = "cargo test", exit: Int? = 0, status: ConversationItemStatus = .completed, started: Int64? = nil) -> ConversationItem {
    item(id, .command(command: command, output: "", exitCode: exit), status: status, started: started)
}

private func text(_ id: String, _ value: String, turn: String? = "t1", parent: String? = nil) -> ConversationItem {
    item(id, .assistantMessage(text: value), turn: turn, parent: parent)
}

private func thought(_ id: String, _ value: String = "", status: ConversationItemStatus = .completed) -> ConversationItem {
    item(id, .reasoning(text: value), status: status, started: 1_000, ended: 13_000)
}

final class AgentChatDeliveryTests: XCTestCase {
    func testJoinedSnapshotOrReceiptClearsPendingSteeringFeedback() throws {
        let decoder = JSONDecoder()
        let pending = try decoder.decode(ConversationDelivery.self, from: Data(
            #"{"request_id":"req","message_id":"user-1","turn_id":"reserved","state":"starting","steer_outcome":"pending"}"#.utf8))
        let joined = try decoder.decode(ConversationDelivery.self, from: Data(
            #"{"request_id":"req","message_id":"user-1","turn_id":"reserved","accepted_turn_id":"active","state":"accepted","steer_outcome":"joined_running_turn"}"#.utf8))
        var snapshot = try decoder.decode(ConversationSnapshot.self, from: Data(
            #"{"agent_id":"ag-1","revision":1,"thread":{"driver":"codex"},"capabilities":{},"items":[],"requests":[]}"#.utf8))
        snapshot.apply(.delivery(pending))
        XCTAssertEqual(pending.steeringStatus(in: snapshot), "Awaiting steering acknowledgement")
        XCTAssertNil(joined.steeringStatus(in: snapshot), "A final action receipt takes precedence over a pending snapshot")

        snapshot.apply(.item(item("user-1", .userMessage(text: "Follow up"), turn: "active")))
        snapshot.apply(.delivery(joined))
        XCTAssertNil(pending.steeringStatus(in: snapshot), "A final snapshot supersedes the pending action receipt")
        let delivery = try XCTUnwrap(snapshot.deliveries["req"])
        XCTAssertEqual(snapshot.items.first?.id, delivery.messageId)
        XCTAssertNil(delivery.label)
        XCTAssertEqual(delivery.steerOutcome, "joined_running_turn")
        XCTAssertEqual(delivery.turnId, "reserved")
        XCTAssertEqual(delivery.effectiveTurnId, "active")
    }
}

final class AgentChatHistoryTests: XCTestCase {
    private func makeSnapshot(
        _ ids: [String], omitted: Int, revision: Int, nativeSessionId: String? = nil
    ) throws -> ConversationSnapshot {
        var thread = ["driver": "claude"]
        thread["native_session_id"] = nativeSessionId
        let payload: [String: Any] = [
            "agent_id": "agent", "revision": revision, "thread": thread,
            "capabilities": [:], "requests": [],
            "items": ids.map { ["id": $0, "status": "completed", "type": "assistant_message", "text": $0] },
            "omitted_items": omitted,
        ]
        return try JSONDecoder().decode(
            ConversationSnapshot.self, from: JSONSerialization.data(withJSONObject: payload))
    }

    func testTopEdgeRequestsTheOldestCursorOnceUntilTheReaderReturns() {
        var paging = AgentChatHistoryPaging()
        XCTAssertNil(paging.request(atTop: false, cursor: "c"))
        XCTAssertEqual(paging.request(atTop: true, cursor: "c"), "c")
        XCTAssertNil(paging.request(atTop: true, cursor: "c"))
        XCTAssertNil(paging.request(atTop: false, cursor: "c"))
        XCTAssertNil(paging.request(atTop: true, cursor: "c"))
        paging.finish()
        XCTAssertNil(paging.request(atTop: true, cursor: "b"))
        XCTAssertNil(paging.request(atTop: false, cursor: "b"))
        XCTAssertEqual(paging.request(atTop: true, cursor: "b"), "b")
    }

    func testOlderPageKeepsLiveItemsAndRevisionAndAdvancesTheCursor() throws {
        var current = try makeSnapshot(["c", "d", "live"], omitted: 2, revision: 12)
        XCTAssertEqual(current.historyCursor, "c")
        let page = try makeSnapshot(["a", "b", "c"], omitted: 0, revision: 10)
        XCTAssertTrue(current.prependHistory(page, before: "c"))
        XCTAssertEqual(current.items.map(\.id), ["a", "b", "c", "d", "live"])
        XCTAssertEqual(current.revision, 12)
        XCTAssertNil(current.historyCursor)
    }

    func testPageForAnOldCursorCannotOverwriteTheCurrentTranscript() throws {
        var current = try makeSnapshot(["d", "e"], omitted: 3, revision: 12)
        let page = try makeSnapshot(["a", "b"], omitted: 0, revision: 9)
        XCTAssertFalse(current.prependHistory(page, before: "c"))
        XCTAssertEqual(current.items.map(\.id), ["d", "e"])
        XCTAssertEqual(current.historyCursor, "d")
    }

    func testPrependingHistoryKeepsThePreviouslyVisibleContentAtTheSameOffset() {
        XCTAssertEqual(AgentChatHistoryPaging.restoredOffset(offset: 24, oldHeight: 500, newHeight: 800), 324)
        XCTAssertNil(AgentChatHistoryPaging.restoredOffset(offset: 24, oldHeight: 500, newHeight: 500))
    }

    func testReconnectRetainsHistoryAcrossAnOverlappingSnapshot() throws {
        let held = try makeSnapshot(["a", "b", "c", "d"], omitted: 0, revision: 12)
        var reconnected = try makeSnapshot(["c", "d", "e"], omitted: 2, revision: 15)
        reconnected.retainHistory(from: held)
        XCTAssertEqual(reconnected.items.map(\.id), ["a", "b", "c", "d", "e"])
        XCTAssertEqual(reconnected.revision, 15)
        XCTAssertNil(reconnected.historyCursor)
    }

    func testNativeSessionSwitchRejectsAnOlderPageEvenWhenItemIDsOverlap() throws {
        let old = try makeSnapshot(["old", "boundary"], omitted: 0, revision: 8, nativeSessionId: "A")
        var current = try makeSnapshot(["boundary", "new"], omitted: 2, revision: 9, nativeSessionId: "B")
        current.retainHistory(from: old)
        XCTAssertFalse(current.prependHistory(old, before: "boundary"))
        XCTAssertEqual(current.items.map(\.id), ["boundary", "new"])
    }

    func testLeavingTrimsHistoryLoadedPastTheWindowBackToOmitted() throws {
        var current = try makeSnapshot(["a", "b", "c", "d", "e"], omitted: 1, revision: 12)
        XCTAssertTrue(current.trimHistory(keepingNewest: 3))
        XCTAssertEqual(current.items.map(\.id), ["c", "d", "e"])
        XCTAssertEqual(current.omittedItems, 3)
        XCTAssertEqual(current.historyCursor, "c")
        XCTAssertEqual(current.itemPosition(id: "e"), 2)
        XCTAssertFalse(current.trimHistory(keepingNewest: 3))
        XCTAssertEqual(current.items.map(\.id), ["c", "d", "e"])
    }

    func testTheTrimmedHistoryPagesBackIn() throws {
        var current = try makeSnapshot(["a", "b", "c", "d"], omitted: 0, revision: 12)
        current.trimHistory(keepingNewest: 2)
        let page = try makeSnapshot(["a", "b", "c"], omitted: 0, revision: 12)
        XCTAssertTrue(current.prependHistory(page, before: "c"))
        XCTAssertEqual(current.items.map(\.id), ["a", "b", "c", "d"])
        XCTAssertEqual(current.omittedItems, 0)
    }
}

/// PERF-NAV-7: a long chat draws only its newest rows and pages older ones in near the top.
final class AgentChatTranscriptWindowTests: XCTestCase {
    private func rows(_ count: Int, from start: Int = 0) -> [AgentChatTranscriptRow] {
        AgentChatTranscriptCache().rows(for: (start..<start + count).flatMap { index in
            [item("u\(index)", .userMessage(text: "ask \(index)"), turn: "t\(index)"),
             text("a\(index)", "answer \(index)", turn: "t\(index)")]
        })
    }

    func testAShortTranscriptDrawsEveryRow() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(3)
        XCTAssertEqual(Array(window.visible(all)), all)
        XCTAssertFalse(window.hasHiddenRows)
        XCTAssertFalse(window.revealOlder())
    }

    func testALongTranscriptDrawsItsNewestPage() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(20)
        XCTAssertEqual(all.count, 40)
        XCTAssertEqual(Array(window.visible(all)), Array(all.suffix(10)))
        XCTAssertEqual(window.hiddenRows, 30)
    }

    func testRowsStreamedInAtTheBottomKeepTheFirstDrawnRow() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(20)
        let first = window.visible(all).first?.id
        let grown = rows(22)
        XCTAssertEqual(window.visible(grown).first?.id, first)
        XCTAssertEqual(window.visible(grown).count, 14)
    }

    func testRevealingDrawsTheNextOlderPageOnce() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(20)
        _ = window.visible(all)
        let generation = window.generation
        XCTAssertTrue(window.revealOlder())
        XCTAssertGreaterThan(window.generation, generation)
        XCTAssertEqual(Array(window.visible(all)), Array(all.suffix(20)))
        XCTAssertEqual(Array(window.visible(all)), Array(all.suffix(20)))
        XCTAssertEqual(window.hiddenRows, 20)
    }

    func testRevealingStopsAtTheOldestLoadedRow() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(7)
        _ = window.visible(all)
        XCTAssertTrue(window.revealOlder())
        XCTAssertEqual(Array(window.visible(all)), all)
        XCTAssertFalse(window.revealOlder())
    }

    func testAPrependedPageIsDrawnWhenForced() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let loaded = rows(5, from: 20)
        XCTAssertEqual(Array(window.visible(loaded)), loaded)
        XCTAssertFalse(window.revealOlder())
        let withHistory = rows(25)
        XCTAssertTrue(window.revealOlder(force: true))
        XCTAssertEqual(Array(window.visible(withHistory)), Array(withHistory.suffix(20)))
    }

    func testResetReturnsToTheNewestPage() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(20)
        _ = window.visible(all)
        window.revealOlder()
        _ = window.visible(all)
        window.reset()
        XCTAssertEqual(Array(window.visible(all)), Array(all.suffix(10)))
    }

    func testAPageCountsTheBlocksAnAgentRowDraws() {
        // One turn: the question, then three replies around a folded command.
        let turn = [
            item("u", .userMessage(text: "ask"), turn: "t"), text("a1", "one", turn: "t"),
            item("c1", .command(command: "ls", output: "", exitCode: 0), turn: "t"),
            text("a2", "two", turn: "t"), text("a3", "three", turn: "t"),
        ]
        let older = AgentChatTranscriptCache().rows(for: (0..<3).flatMap { index in
            [item("u\(index)", .userMessage(text: "ask \(index)"), turn: "t\(index)"),
             text("a\(index)", "answer \(index)", turn: "t\(index)")]
        } + turn)
        guard let last = older.last else { return XCTFail("no rows") }
        XCTAssertGreaterThan(last.drawnCount, 1)
        let window = AgentChatTranscriptWindow(pageSize: last.drawnCount + 1)
        // The last agent row and the question before it fill the page.
        XCTAssertEqual(window.visible(older).map(\.id), older.suffix(2).map(\.id))
    }

    func testReturningToTheLatestDropsRevealedPagesOnly() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        let all = rows(20)
        _ = window.visible(all)
        XCTAssertFalse(window.drawsOlderPages)
        let generation = window.generation
        window.returnToNewestPage()
        XCTAssertEqual(window.generation, generation, "Nothing revealed: no redraw")
        window.revealOlder()
        _ = window.visible(all)
        XCTAssertTrue(window.drawsOlderPages)
        window.returnToNewestPage()
        XCTAssertEqual(Array(window.visible(all)), Array(all.suffix(10)))
        XCTAssertFalse(window.drawsOlderPages)
    }

    func testRowsStreamedInDoNotCountAsRevealedPages() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        _ = window.visible(rows(20))
        // The anchored first row now starts more than a page from the end.
        _ = window.visible(rows(30))
        XCTAssertTrue(window.drawsOlderPages)
        window.returnToNewestPage()
        XCTAssertEqual(window.visible(rows(30)).count, 10)
    }

    func testFollowingDrawsEveryChange() {
        let window = AgentChatTranscriptWindow()
        XCTAssertEqual(window.items([text("a", "one")]).map(\.id), ["a"])
        XCTAssertEqual(window.items([text("a", "one"), text("b", "two")]).map(\.id), ["a", "b"])
    }

    func testAwayFromTheLatestChangesWaitForTheNextBatch() {
        let window = AgentChatTranscriptWindow()
        let first = [text("a", "one")]
        let streamed = [text("a", "one two")]
        let more = [text("a", "one two three")]
        window.batchChanges(true)
        XCTAssertEqual(window.items(first), first)
        let generation = window.generation
        XCTAssertEqual(window.items(streamed), first, "Held until the next batch")
        XCTAssertEqual(window.items(more), first)
        XCTAssertEqual(window.generation, generation, "Holding asks for no draw")
        window.applyBatch()
        XCTAssertGreaterThan(window.generation, generation, "A batch asks for a draw")
        XCTAssertEqual(window.items(more), more)
        XCTAssertEqual(window.items(streamed), more, "The next chunk waits for the batch after")
    }

    func testABatchWithNothingNewAsksForNoDraw() {
        let window = AgentChatTranscriptWindow()
        window.batchChanges(true)
        _ = window.items([text("a", "one")])
        let generation = window.generation
        window.applyBatch()
        XCTAssertEqual(window.generation, generation)
        XCTAssertFalse(window.batchChanges(false), "Nothing held: nothing to follow")
        XCTAssertEqual(window.generation, generation)
    }

    func testBackAtTheLatestHeldChangesAreDrawnAtOnce() {
        let window = AgentChatTranscriptWindow()
        window.batchChanges(true)
        _ = window.items([text("a", "one")])
        _ = window.items([text("a", "one two")])
        let generation = window.generation
        XCTAssertTrue(window.batchChanges(false), "Held changes are drawn, and followed")
        XCTAssertGreaterThan(window.generation, generation)
        XCTAssertEqual(window.items([text("a", "one two")]).first?.body, text("a", "one two").body)
    }

    func testPrependedHistoryIsDrawnWithoutWaiting() {
        let window = AgentChatTranscriptWindow()
        window.batchChanges(true)
        let newest = [text("b", "two")]
        _ = window.items(newest)
        window.applyBatch(force: true)
        let withHistory = [text("a", "one")] + newest
        XCTAssertEqual(window.items(withHistory).map(\.id), ["a", "b"])
    }

    func testResetStopsBatching() {
        let window = AgentChatTranscriptWindow()
        window.batchChanges(true)
        _ = window.items([text("a", "one")])
        window.reset()
        XCTAssertFalse(window.batchesChanges)
        XCTAssertEqual(window.items([text("a", "one two")]).first?.body, text("a", "one two").body)
    }

    func testAReplacedTranscriptFallsBackToItsNewestPage() {
        let window = AgentChatTranscriptWindow(pageSize: 10)
        _ = window.visible(rows(20))
        let other = rows(20, from: 100)
        XCTAssertEqual(Array(window.visible(other)), Array(other.suffix(10)))
    }
}

final class AgentChatAttachmentPreviewTests: XCTestCase {
    @MainActor
    func testLocalBubbleUsesStoredPreviewAfterTheOriginalIsReplacedAndRemoved() async throws {
        let original = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
        defer { try? FileManager.default.removeItem(at: original) }
        let stored = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jInsAAAAASUVORK5CYII=")!
        try stored.write(to: original)

        var message = item("local-image", .userMessage(text: ""))
        message.attachments = [ConversationAttachment(path: original.path, mime: "image/png", name: "shot.png")]
        let bubble = AgentChatUserBubble(item: message) { itemId, index in
            XCTAssertEqual(itemId, "local-image")
            XCTAssertEqual(index, 0)
            return stored
        }

        try Data([1, 2, 3]).write(to: original, options: .atomic)
        let afterReplacement = await bubble.storedThumbnail(at: 0)?.loadPreview()
        XCTAssertEqual(afterReplacement, stored)

        try FileManager.default.removeItem(at: original)
        let afterExpiry = await bubble.storedThumbnail(at: 0)?.loadPreview()
        XCTAssertEqual(afterExpiry, stored)
    }

    @MainActor
    func testRemoteImageUsesTheItemAndAttachmentIndexToFetchPreviewBytes() async {
        var message = item("image-only", .userMessage(text: ""))
        message.attachments = [
            ConversationAttachment(path: "/remote/shot.png", mime: "image/png", name: "shot.png"),
        ]
        let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jInsAAAAASUVORK5CYII=")!
        let result = await AgentChatAttachmentPreview.load(item: message, index: 0) { itemId, index in
            XCTAssertEqual(itemId, "image-only")
            XCTAssertEqual(index, 0)
            return png
        }
        XCTAssertEqual(result, png)
    }

    @MainActor
    func testNonImageDoesNotRequestPreviewBytes() async {
        var message = item("document", .userMessage(text: ""))
        message.attachments = [
            ConversationAttachment(path: "/remote/notes.txt", mime: "text/plain", name: "notes.txt"),
        ]
        let result = await AgentChatAttachmentPreview.load(item: message, index: 0) { _, _ in
            XCTFail("unexpected thumbnail request")
            return Data()
        }
        XCTAssertNil(result)
    }

    @MainActor
    func testDownloadAdvancesByTheDecodedByteCountAndRejectsAStalledChunk() async {
        var offsets: [Int] = []
        let image = await AgentChatAttachmentPreview.download { offset in
            offsets.append(offset)
            return offset == 0
                ? AgentChatAttachmentChunk(data: Data([1, 2]), done: false)
                : AgentChatAttachmentChunk(data: Data([3]), done: true)
        }
        XCTAssertEqual(offsets, [0, 2])
        XCTAssertEqual(image, Data([1, 2, 3]))

        let stalled = await AgentChatAttachmentPreview.download { offset in
            XCTAssertEqual(offset, 0)
            return AgentChatAttachmentChunk(data: Data(), done: false)
        }
        XCTAssertNil(stalled)
    }
}

final class AgentChatDurationTests: XCTestCase {
    func testShortDurationsReadAsSecondsMinutesAndHours() {
        XCTAssertEqual(AgentChatDuration.short(ms: 0), "1s")
        XCTAssertEqual(AgentChatDuration.short(ms: 12_400), "12s")
        XCTAssertEqual(AgentChatDuration.short(ms: 59_400), "59s")
        XCTAssertEqual(AgentChatDuration.short(ms: 134_000), "2m 14s")
        XCTAssertEqual(AgentChatDuration.short(ms: 120_000), "2m")
        XCTAssertEqual(AgentChatDuration.short(ms: 3_780_000), "1h 3m")
        XCTAssertEqual(AgentChatDuration.short(ms: 7_200_000), "2h")
    }

    func testClockDurationsReadAsMinutesAndSeconds() {
        XCTAssertEqual(AgentChatDuration.clock(ms: 0), "0:00")
        XCTAssertEqual(AgentChatDuration.clock(ms: 14_900), "0:14")
        XCTAssertEqual(AgentChatDuration.clock(ms: 723_000), "12:03")
        XCTAssertEqual(AgentChatDuration.clock(ms: 3_723_000), "1:02:03")
        XCTAssertEqual(AgentChatDuration.clock(ms: -5), "0:00")
    }

    func testElapsedRunsToTheEndOrToNow() {
        XCTAssertEqual(AgentChatDuration.elapsedMs(startedAtMs: 1_000, endedAtMs: 13_000, nowMs: 99_000), 12_000)
        XCTAssertEqual(AgentChatDuration.elapsedMs(startedAtMs: 1_000, endedAtMs: nil, nowMs: 15_000), 14_000)
        XCTAssertNil(AgentChatDuration.elapsedMs(startedAtMs: nil, endedAtMs: 5, nowMs: 9))
    }

    func testThoughtLineTitleComesFromTheItemTimes() {
        XCTAssertEqual(AgentChatDuration.thoughtTitle(thought("r"), nowMs: 0), "Thought 12s")
        let running = item("r", .reasoning(text: ""), status: .running, started: 1_000)
        XCTAssertEqual(AgentChatDuration.thoughtTitle(running, nowMs: 5_000), "Thinking 4s")
        XCTAssertEqual(AgentChatDuration.thoughtTitle(item("r", .reasoning(text: "")), nowMs: 0), "Thought")
    }
}

final class AgentChatActivitySummaryTests: XCTestCase {
    func testSummaryCountsInOrderOfFirstAppearance() {
        let items = [read("1"), search("2"), read("3"), command("4"), search("5"), read("6")]
        XCTAssertEqual(AgentChatActivity.summary(items), "Read 3 files, searched 2, ran 1")
    }

    func testSummaryCapitalisesWhicheverComesFirst() {
        XCTAssertEqual(AgentChatActivity.summary([search("1"), read("2")]), "Searched 1, read 1 file")
        XCTAssertEqual(AgentChatActivity.summary([command("1"), command("2")]), "Ran 2")
        let web = item("w", .webSearch(query: "swift", results: []))
        XCTAssertEqual(AgentChatActivity.summary([web]), "Searched the web 1")
        let tool = item("t", .tool(name: "mcp__x", category: "other", title: "", input: "", output: ""))
        XCTAssertEqual(AgentChatActivity.summary([tool, tool]), "Used 2 tools")
        XCTAssertEqual(AgentChatActivity.summary([tool]), "Used 1 tool")
    }

    func testSummaryAppendsFailures() {
        let failed = read("2", status: .failed)
        XCTAssertEqual(AgentChatActivity.summary([read("1"), failed, command("3", exit: 1)]), "Read 2 files, ran 1, 2 failed")
    }

    func testSummaryIncludesThoughtsInFirstAppearanceOrder() {
        let reason = item("r", .reasoning(text: "Thinking"), started: 1_000, ended: 9_000)
        let items = [reason, read("1"), read("2"), read("3"), read("4"), search("5"), search("6")]
        XCTAssertEqual(AgentChatActivity.summary(items), "Thought 8s, read 4 files, searched 2")
        XCTAssertEqual(AgentChatActivity.summary([read("1"), thought("r"), read("2")]), "Read 2 files, thought 12s")
    }

    func testSummaryColorsDiffCountsAndFailures() {
        let files = item("f", .fileChange(changes: [
            ConversationFileChange(path: "a", kind: "modify", diff: "+one\n+two"),
            ConversationFileChange(path: "b", kind: "modify", diff: "-three"),
            ConversationFileChange(path: "c", kind: "modify", diff: "+four"),
        ]))
        let items = [files, command("1"), command("2", exit: 1)]
        XCTAssertEqual(AgentChatActivity.summary(items), "Edited 3 files +3 −1, ran 2, 1 failed")
        XCTAssertEqual(AgentChatActivity.summaryParts(items).filter {
            if case .plain = $0 { return false }
            return true
        }, [.added(3), .removed(1), .failure("1 failed")])
        XCTAssertEqual(AgentChatActivity.lineCounts(added: 2, removed: 0).map(\.text).joined(), " +2")
        XCTAssertEqual(AgentChatDiff.fileName("C:\\repo\\agentChat.css"), "agentChat.css")
    }

    func testKindsFollowTheToolCategory() {
        func kind(_ name: String, _ category: String) -> AgentChatActivityKind? {
            AgentChatActivity.kind(of: item("x", .tool(name: name, category: category, title: "", input: "", output: "")))
        }
        XCTAssertEqual(kind("Read", "read"), .read)
        XCTAssertEqual(kind("Glob", "search"), .search)
        XCTAssertEqual(kind("BashOutput", "execute"), .command)
        XCTAssertEqual(kind("WebSearch", "fetch"), .web)
        XCTAssertEqual(kind("WebFetch", "fetch"), .tool)
        XCTAssertEqual(kind("NotebookEdit", "edit"), .edit)
        XCTAssertEqual(AgentChatActivity.kind(of: command("c")), .command)
        XCTAssertNil(AgentChatActivity.kind(of: text("a", "hi")))
        XCTAssertNil(AgentChatActivity.kind(of: thought("r")))
    }
}

final class AgentChatActivityRowTests: XCTestCase {
    func testReadRowShowsTheRelativePathAndLineCount() {
        let row = AgentChatActivity.row(
            read("1", "/repo/Services/Daemon.swift", output: "     1→a\n     2→b\n     3→c\n"), projectRoot: "/repo", nowMs: 0)
        XCTAssertEqual(row?.verb, "Read")
        XCTAssertEqual(row?.target, "Services/Daemon.swift")
        XCTAssertEqual(row?.meta, "3 lines")
        XCTAssertEqual(AgentChatActivity.row(read("1", output: "x"), nowMs: 0)?.meta, "1 line")
        XCTAssertNil(AgentChatActivity.row(read("1"), nowMs: 0)?.meta)
    }

    func testSearchRowCountsMatches() {
        XCTAssertEqual(AgentChatActivity.row(search("1", output: "Found 6 files\na\nb"), nowMs: 0)?.meta, "6 matches")
        XCTAssertEqual(AgentChatActivity.row(search("1", output: "a.swift\nb.swift\n\n"), nowMs: 0)?.meta, "2 matches")
        XCTAssertEqual(AgentChatActivity.row(search("1", output: "only.swift"), nowMs: 0)?.meta, "1 match")
        XCTAssertEqual(AgentChatActivity.row(search("1", output: "No files found"), nowMs: 0)?.meta, "0 matches")
        XCTAssertNil(AgentChatActivity.row(search("1"), nowMs: 0)?.meta)
        XCTAssertEqual(AgentChatActivity.row(search("1", "PROTOCOL_VERSION"), nowMs: 0)?.target, "PROTOCOL_VERSION")
    }

    func testCommandRowShowsExitOrRunningTime() {
        let failed = AgentChatActivity.row(command("1", "pu health\n--verbose", exit: 1), nowMs: 0)
        XCTAssertEqual(failed?.verb, "Ran")
        XCTAssertEqual(failed?.target, "pu health")
        XCTAssertEqual(failed?.meta, "exit 1")
        XCTAssertEqual(failed?.failed, true)
        XCTAssertNil(AgentChatActivity.row(command("1"), nowMs: 0)?.meta)
        let running = AgentChatActivity.row(command("1", exit: nil, status: .running, started: 10_000), nowMs: 24_000)
        XCTAssertEqual(running?.meta, "running 0:14")
        XCTAssertEqual(AgentChatActivity.row(command("1", exit: nil, status: .failed), nowMs: 0)?.meta, "failed")
    }

    func testWebSearchRowShowsTheQueryAndResultCount() {
        let web = item("w", .webSearch(query: "swiftui scroll", results: [
            ConversationWebResult(title: "A", url: "https://a.example"), ConversationWebResult(title: "B", url: "https://b.example"),
        ]))
        let row = AgentChatActivity.row(web, nowMs: 0)
        XCTAssertEqual(row?.verb, "Searched web")
        XCTAssertEqual(row?.target, "swiftui scroll")
        XCTAssertEqual(row?.meta, "2 results")
    }

    func testPathsOutsideTheProjectStayWhole() {
        XCTAssertEqual(AgentChatActivity.relativePath("/repo/a/b.swift", to: "/repo/"), "a/b.swift")
        XCTAssertEqual(AgentChatActivity.relativePath("/other/b.swift", to: "/repo"), "/other/b.swift")
        XCTAssertEqual(AgentChatActivity.relativePath("/repository/b.swift", to: "/repo"), "/repository/b.swift")
        XCTAssertEqual(AgentChatActivity.relativePath("b.swift", to: nil), "b.swift")
    }
}

final class AgentChatTranscriptBuilderTests: XCTestCase {
    func testUserMessagesSplitAgentSections() {
        let items = [
            item("u1", .userMessage(text: "fix it")), text("a1", "Looking"), item("u2", .userMessage(text: "thanks")),
            text("a2", "Done"),
        ]
        XCTAssertEqual(AgentChatTranscriptBuilder.entries(items).map(\.id), ["u1", "agent-a1", "u2", "agent-a2"])
    }

    func testConsecutiveActivityFoldsIntoOneGroup() {
        let blocks = AgentChatTranscriptBuilder.blocks([
            thought("r"), read("1"), search("2"), command("3"), text("a", "Found it"), read("4"),
        ])
        XCTAssertEqual(blocks.map(\.id), ["group-r", "a", "group-4"])
        guard case .activity(_, let grouped) = blocks[0] else { return XCTFail("expected a group") }
        XCTAssertEqual(grouped.map(\.id), ["r", "1", "2", "3"])
    }

    func testFileChangesFoldIntoTheGroupAndTheSeparatePlanPanelDoesNotSplitIt() {
        let change = item("f", .fileChange(changes: [ConversationFileChange(path: "a", kind: "modify", diff: "+x")]))
        let plan = item("p", .plan(entries: [ConversationPlanEntry(text: "x", status: "pending")]))
        let blocks = AgentChatTranscriptBuilder.blocks([read("1"), change, read("2"), plan, read("3")])
        XCTAssertEqual(blocks.map(\.id), ["group-1"])
        guard case .activity(_, let grouped) = blocks[0] else { return XCTFail("expected a group") }
        XCTAssertEqual(grouped.map(\.id), ["1", "f", "2", "3"])
    }

    func testThoughtsBetweenActivityStayInTheGroup() {
        let blocks = AgentChatTranscriptBuilder.blocks([read("1"), thought("r"), read("2"), thought("s"), text("a", "ok")])
        XCTAssertEqual(blocks.map(\.id), ["group-1", "a"])
        guard case .activity(_, let grouped) = blocks[0] else { return XCTFail("expected a group") }
        XCTAssertEqual(grouped.map(\.id), ["1", "r", "2", "s"])
    }

    func testEmptyMillisecondThoughtsDoNotAffectTheTranscript() {
        let noise: [ConversationItem] = (0..<13).map { index in
            item("empty-\(index)", .reasoning(text: ""), turn: "other", started: 0, ended: Int64(index % 4))
        }
        let first = read("read", output: "first line\nsecond line")
        let second = command("test", exit: 1)
        let reply = text("reply", "Done")
        let user = item("user", .userMessage(text: "Check the sample"))
        let notice = item("notice", .notice(level: "error", text: "Command failed"))
        var items: [ConversationItem] = [user]
        items.append(contentsOf: noise.prefix(4))
        items.append(first)
        items.append(contentsOf: noise[4..<9])
        items.append(second)
        items.append(contentsOf: noise.suffix(4))
        items.append(reply)
        items.append(notice)

        let expectedBlocks: [AgentChatBlock] = [
            .activity(id: first.id, items: [first, second]),
            .text(reply),
            .notice(notice),
        ]
        let expectedEntries: [AgentChatEntry] = [
            .user(user),
            .agent(id: first.id, blocks: expectedBlocks),
        ]
        let entries = AgentChatTranscriptBuilder.entries(items)
        XCTAssertEqual(entries, expectedEntries)
        XCTAssertTrue(AgentChatTranscriptBuilder.entries(noise).isEmpty)
        XCTAssertTrue(AgentChatTranscriptBuilder.isWelcome(noise, requestCount: 0))
        XCTAssertFalse(AgentChatTranscriptBuilder.isWelcome(noise, requestCount: 1))
        XCTAssertFalse(AgentChatTranscriptBuilder.isWelcome(noise + [user], requestCount: 0))
    }

    func testThoughtVisibilityUsesTextStatusAndMeasuredDuration() {
        let hidden: [ConversationItem] = [
            item("short", .reasoning(text: " \n\t"), started: 0, ended: 999),
            item("start-only", .reasoning(text: ""), started: 0),
            item("end-only", .reasoning(text: ""), ended: 1000),
            item("no-time", .reasoning(text: "")),
            item("reversed", .reasoning(text: ""), started: 2000, ended: 0),
        ]
        let timed = item("one-second", .reasoning(text: ""), started: 0, ended: 1000)
        let explained = item("fast", .reasoning(text: "Checking the model"), started: 0, ended: 1)
        let running = item("thinking", .reasoning(text: ""), status: .running, started: 0)
        let items: [ConversationItem] = hidden + [timed, explained, running]
        let expectedBlocks: [AgentChatBlock] = [
            .activity(id: timed.id, items: [timed, explained]),
            .live(running),
        ]
        XCTAssertEqual(AgentChatTranscriptBuilder.blocks(items), expectedBlocks)
        XCTAssertTrue(AgentChatTranscriptBuilder.showsLiveActivity([running] + hidden))
    }

    func testARunningCommandGetsItsOwnCommandDisclosureUntilItJoinsTheGroup() {
        let blocks = AgentChatTranscriptBuilder.blocks([read("1"), search("2"), command("3", exit: nil, status: .running)])
        XCTAssertEqual(blocks.map(\.id), ["group-1", "3"])
        guard case .live = blocks.last else { return XCTFail("expected the running line") }
        // When it ends it folds into the group.
        let done = AgentChatTranscriptBuilder.blocks([read("1"), search("2"), command("3")])
        XCTAssertEqual(done.map(\.id), ["group-1"])
    }

    func testARunningToolGetsItsOwnLiveDisclosure() {
        let blocks = AgentChatTranscriptBuilder.blocks([read("1", status: .running)])
        guard case .live = blocks.first else { return XCTFail("expected the live tool row") }
    }

    func testACommandOnItsOwnRemainsASingleStep() {
        let blocks = AgentChatTranscriptBuilder.blocks([text("a", "Running the tests"), command("1"), text("b", "Green")])
        guard case .activity(_, let grouped) = blocks[1] else { return XCTFail("expected an activity line") }
        XCTAssertEqual(grouped.map(\.id), ["1"])
        let single = AgentChatTranscriptBuilder.blocks([read("1")])
        guard case .activity = single[0] else { return XCTFail("a single read is a group") }
    }

    func testSubagentChildrenOnlyAppearInItsCard() {
        let sub = item("s", .subagent(title: "Map the chat UI", agent: "Explore"), status: .completed)
        let items = [
            item("u", .userMessage(text: "go")), sub,
            item("c1", .tool(name: "Read", category: "read", title: "/repo/a", input: "", output: ""), parent: "s"),
            text("c2", "Chat agents render on macOS.", parent: "s"),
            text("orphan", "lost", parent: "missing"),
            text("a", "Summary"),
        ]
        let entries = AgentChatTranscriptBuilder.entries(items)
        XCTAssertEqual(entries.count, 2)
        guard case .agent(_, let blocks) = entries[1] else { return XCTFail("expected an agent section") }
        XCTAssertEqual(blocks.map(\.id), ["s", "a"])
        guard case .subagent(_, let children, let reply, _) = blocks[0] else { return XCTFail("expected a subagent") }
        XCTAssertEqual(children.map(\.id), ["c1", "c2"])
        XCTAssertEqual(reply, "Chat agents render on macOS.")
        XCTAssertEqual(children.compactMap { AgentChatActivity.row($0, projectRoot: "/repo", nowMs: 0)?.target }, ["a"])
    }

    func testNestedSubagentKeepsItsOwnActivityAndReply() {
        let parent = item("parent", .subagent(title: "Review", agent: "Explore"))
        let child = item("child", .subagent(title: "Read the model", agent: "Explore"), parent: parent.id)
        let activity = item("read", .command(command: "cat Model.swift", output: "", exitCode: 0), parent: child.id)
        let reply = text("reply", "Model reviewed.", parent: child.id)
        let empty = item("empty", .reasoning(text: ""), parent: child.id, started: 0, ended: 3)
        let entries = AgentChatTranscriptBuilder.entries([parent, child, activity, empty, reply])
        guard case .agent(_, let blocks) = entries.first,
            case .subagent(_, let directChildren, let parentReply, let nested) = blocks.first,
            case .subagent(let nestedItem, let childItems, let childReply, _) = nested.first
        else { return XCTFail("expected nested subagent cards") }
        XCTAssertEqual(blocks.map(\.id), [parent.id])
        XCTAssertEqual(directChildren.map(\.id), [child.id])
        XCTAssertNil(parentReply)
        XCTAssertEqual(nestedItem.id, child.id)
        XCTAssertEqual(childItems.map(\.id), [activity.id, empty.id, reply.id])
        XCTAssertEqual(childItems.filter(AgentChatTranscriptBuilder.isInlineActivity).map(\.id), [activity.id])
        XCTAssertEqual(childReply, "Model reviewed.")
    }

    func testSubagentTitleNamesTheAgentType() {
        XCTAssertEqual(
            AgentChatSubagent.title(item("s", .subagent(title: "Map the chat UI", agent: "Explore"))),
            "Explore agent, map the chat UI")
        XCTAssertEqual(AgentChatSubagent.title(item("s", .subagent(title: "Fix", agent: "general-purpose"))), "General-purpose agent, fix")
        XCTAssertEqual(AgentChatSubagent.title(item("s", .subagent(title: "Fix", agent: nil))), "Fix")
        XCTAssertEqual(
            AgentChatSubagent.title(item("s", .subagent(title: "HTTP routing", agent: "Explore"))),
            "Explore agent, HTTP routing")
    }

    func testCompactionIsADividerBetweenSections() {
        let entries = AgentChatTranscriptBuilder.entries([text("a", "x"), item("c", .compaction(summary: nil)), text("b", "y")])
        XCTAssertEqual(entries.map(\.id), ["agent-a", "c", "agent-b"])
    }

    func testAnUnpromptedTurnStartsItsOwnSection() {
        let entries = AgentChatTranscriptBuilder.entries([text("a", "x", turn: "t1"), text("b", "y", turn: "t2")])
        XCTAssertEqual(entries.map(\.id), ["agent-a", "agent-b"])
    }

    func testEmptyTextAndSilentThoughtsDrawNothing() {
        let silent = item("r", .reasoning(text: ""))
        let blocks = AgentChatTranscriptBuilder.blocks([text("a", ""), silent, thought("t")])
        XCTAssertEqual(blocks.map(\.id), ["group-t"])
    }

    func testSubagentDurationFreezesWhenItsTurnEndsWithoutAnItemEndTime() {
        let subagent = item("s", .subagent(title: "Review", agent: "Explore"), status: .running, started: 100)
        let finished = ConversationTurn(id: "t1", status: "completed", endedAtMs: 500)
        let unrelated = ConversationTurn(id: "t2", status: "completed", endedAtMs: 1000)
        XCTAssertEqual(AgentChatSubagent.endedAtMs(subagent, turn: finished), 500)
        XCTAssertNil(AgentChatSubagent.endedAtMs(subagent, turn: unrelated))
        var reportedEnd = subagent
        reportedEnd.endedAtMs = 300
        XCTAssertEqual(AgentChatSubagent.endedAtMs(reportedEnd, turn: finished), 300)
    }

    func testAttachmentOnlyMessageKeepsTheUserBubble() {
        var message = item("user", .userMessage(text: ""))
        message.attachments = [ConversationAttachment(path: "/uploads/shot.png", mime: "image/png", name: "shot.png")]
        XCTAssertEqual(AgentChatTranscriptBuilder.entries([message]), [.user(message)])
    }

    func testLiveActivityHidesTheWorkingIndicator() {
        XCTAssertTrue(AgentChatTranscriptBuilder.showsLiveActivity([read("1", status: .running)]))
        XCTAssertFalse(AgentChatTranscriptBuilder.showsLiveActivity([read("1")]))
        XCTAssertFalse(AgentChatTranscriptBuilder.showsLiveActivity([]))
    }
}

final class AgentChatDiffTests: XCTestCase {
    func testHunksNumberAddedAndContextByTheNewFileAndRemovedByTheOld() {
        let change = ConversationFileChange(
            path: "Services/DaemonLifecycle.swift", kind: "modify", diff: "",
            hunks: [ConversationHunk(oldStart: 108, oldLines: 2, newStart: 108, newLines: 3, lines: [
                " let a = 1", "-let restart = healthy", "+let decision = decide()", "+print(decision)", "\\ No newline at end of file",
            ])])
        let lines = AgentChatDiff.lines(change)
        XCTAssertEqual(lines.map(\.kind), [.header, .context, .removed, .added, .added])
        XCTAssertEqual(lines.map(\.number), [nil, 108, 109, 109, 110])
        XCTAssertEqual(lines[0].text, "@@ -108,2 +108,3 @@")
        XCTAssertEqual(lines[2].text, "let restart = healthy")
        XCTAssertTrue(AgentChatDiff.counts(lines) == (2, 1))
    }

    func testWithoutHunksLinesHaveNoNumbers() {
        let change = ConversationFileChange(
            path: "a.rs", kind: "modify", diff: "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+new\n same\n")
        let lines = AgentChatDiff.lines(change)
        XCTAssertEqual(lines.map(\.kind), [.header, .removed, .added, .context])
        XCTAssertEqual(lines.map(\.text), ["@@ -1 +1 @@", "old", "new", "same"])
        XCTAssertTrue(lines.allSatisfy { $0.number == nil })
    }

    func testOpenedDiffStartsWithTheFirst24RowsThenOffersTheRest() {
        let diff = (["@@ x @@", " context"] + (1...30).map { "+line \($0)" }).joined(separator: "\n")
        let lines = AgentChatDiff.lines(ConversationFileChange(path: "a", kind: "add", diff: diff))
        let collapsed = AgentChatDiff.visible(lines, expanded: false)
        XCTAssertEqual(collapsed.shown.count, 24)
        XCTAssertEqual(collapsed.shown.prefix(2).map(\.kind), [.header, .context])
        XCTAssertEqual(collapsed.more, 8)
        let expanded = AgentChatDiff.visible(lines, expanded: true)
        XCTAssertEqual(expanded.shown.count, 32)
        XCTAssertEqual(expanded.more, 0)
        XCTAssertEqual(AgentChatDiff.visible(Array(lines.prefix(4)), expanded: false).more, 0)
    }

    func testHunklessPreviewPreservesChangedLinesThatLookLikeFileHeaders() {
        let change = ConversationFileChange(
            path: "notes.md", kind: "modify",
            diff: "--- a/notes.md\n+++ b/notes.md\n@@ -1 +1 @@\n--- old heading\n+++ new heading\n")
        let lines = AgentChatDiff.lines(change)
        XCTAssertEqual(lines.map(\.kind), [.header, .removed, .added])
        XCTAssertEqual(lines.dropFirst().map(\.text), ["-- old heading", "++ new heading"])
    }

    func testExpandedCardStopsAtTheLineLimit() {
        let diff = (1...900).map { "+\($0)" }.joined(separator: "\n")
        let lines = AgentChatDiff.lines(ConversationFileChange(path: "a", kind: "add", diff: diff))
        XCTAssertEqual(AgentChatDiff.visible(lines, expanded: true).shown.count, AgentChatDiff.expandedLineLimit)
    }

    func testVerbsAndLanguages() {
        XCTAssertEqual(AgentChatDiff.verb(kind: "add"), "Created")
        XCTAssertEqual(AgentChatDiff.verb(kind: "delete"), "Deleted")
        XCTAssertEqual(AgentChatDiff.verb(kind: "modify"), "Edited")
        XCTAssertEqual(AgentChatDiff.language(forPath: "crates/pu-core/src/lib.rs"), "rs")
        XCTAssertEqual(AgentChatDiff.language(forPath: "App.TSX"), "tsx")
        XCTAssertEqual(AgentChatDiff.language(forPath: "docker/Dockerfile"), "dockerfile")
        XCTAssertEqual(AgentChatDiff.language(forPath: ".gitignore"), "")
        XCTAssertEqual(AgentChatDiff.language(forPath: "LICENSE"), "")
    }
}

final class AgentChatToolDisclosureTests: XCTestCase {
    func testOpenedLiveDetailSurvivesGroupingAndAnExplicitlyClosedGroupStaysClosed() {
        let command = command("c", "npm test")
        let items = [read("r"), command]
        var disclosure = AgentChatToolDisclosure()
        XCTAssertFalse(disclosure.isOpen("item:c"))
        XCTAssertFalse(disclosure.hasOpenStep(in: items))

        disclosure.toggle("item:c")
        XCTAssertTrue(disclosure.isOpen("item:c"))
        XCTAssertTrue(disclosure.isOpen("group:r", fallback: disclosure.hasOpenStep(in: items)))
        disclosure.toggle("group:r", fallback: true)
        XCTAssertFalse(disclosure.isOpen("group:r", fallback: true))
        XCTAssertTrue(disclosure.isOpen("item:c"))
    }
    func testAnOpenGroupStaysOpenWhenItMergesWithAnEarlierStep() {
        let items = [command("c"), read("r")]
        var disclosure = AgentChatToolDisclosure()
        disclosure.toggle("group:r")
        XCTAssertTrue(disclosure.isOpen("group:c", fallback: disclosure.hasOpenStep(in: items)))
    }
}

final class AgentChatBannerTests: XCTestCase {
    private let now: Int64 = 1_800_000_000_000

    private func turn(_ status: String, failure: String? = nil, retryAt: Int64? = nil) -> ConversationTurn {
        ConversationTurn(id: "t", status: status, failure: failure, retryAtMs: retryAt)
    }

    /// VIS-E: a provider error the agent put on the failed turn (OpenCode) is shown in its own
    /// words with Retry; when an error notice in the turn already says it (Claude), the banner
    /// stays "Lost connection" so it is not said twice (as Windows).
    func testAFailedTurnsOwnErrorIsShownUnlessANoticeSaysIt() throws {
        let failed = ConversationTurn(
            id: "t", status: "failed", error: " This model's maximum context length is 100 tokens. ", failure: "other")
        XCTAssertEqual(
            AgentChatBanner.derive(turn: failed, rateLimit: nil, nowMs: now),
            .turnError("This model's maximum context length is 100 tokens."))
        let notice = try JSONDecoder().decode(
            [ConversationItem].self,
            from: Data(#"[{"id":"n","turn_id":"t","status":"completed","type":"notice","level":"error","text":"x"}]"#.utf8))
        XCTAssertEqual(AgentChatBanner.derive(turn: failed, rateLimit: nil, nowMs: now, items: notice), .lostConnection)
        let otherTurn = try JSONDecoder().decode(
            [ConversationItem].self,
            from: Data(#"[{"id":"n","turn_id":"t0","status":"completed","type":"notice","level":"error","text":"x"}]"#.utf8))
        XCTAssertEqual(
            AgentChatBanner.derive(turn: failed, rateLimit: nil, nowMs: now, items: otherTurn),
            .turnError("This model's maximum context length is 100 tokens."), "an earlier turn's notice")
        XCTAssertEqual(AgentChatBanner.derive(turn: turn("failed", failure: "other"), rateLimit: nil, nowMs: now), .lostConnection)
        let limited = ConversationTurn(id: "t", status: "failed", error: "quota", failure: "usage_limit")
        XCTAssertEqual(AgentChatBanner.derive(turn: limited, rateLimit: nil, nowMs: now), .usageLimit(resetsAtMs: nil))
    }

    func testAuthFailureAsksToSignIn() {
        XCTAssertEqual(AgentChatBanner.derive(turn: turn("failed", failure: "auth"), rateLimit: nil, nowMs: now), .signIn)
        XCTAssertEqual(AgentChatBanner.derive(turn: nil, rateLimit: nil, signedIn: false, nowMs: now), .signIn)
    }

    func testFreshSignedInHealthOffersRetryForAnAuthFailure() {
        let failed = turn("failed", failure: "auth")
        XCTAssertEqual(AgentChatBanner.derive(turn: failed, rateLimit: nil, signedIn: true, nowMs: now), .retryAfterSignIn)
    }

    func testACompletedTurnClearsTheSignInBanner() {
        XCTAssertNil(AgentChatBanner.derive(turn: turn("completed"), rateLimit: nil, signedIn: false, nowMs: now))
        XCTAssertNil(AgentChatBanner.derive(turn: turn("completed"), rateLimit: nil, nowMs: now))
        XCTAssertNil(AgentChatBanner.derive(turn: turn("running"), rateLimit: nil, nowMs: now))
    }

    func testUsageLimitCarriesAFutureResetTime() {
        let reset = now + 3_600_000
        XCTAssertEqual(
            AgentChatBanner.derive(turn: turn("failed", failure: "usage_limit", retryAt: reset), rateLimit: nil, nowMs: now),
            .usageLimit(resetsAtMs: reset))
        XCTAssertEqual(
            AgentChatBanner.derive(turn: turn("failed", failure: "usage_limit", retryAt: now - 1), rateLimit: nil, nowMs: now),
            .usageLimit(resetsAtMs: nil))
        let limited = ConversationRateLimit(status: "limited", utilization: 1, resetsAtMs: reset)
        XCTAssertEqual(AgentChatBanner.derive(turn: turn("completed"), rateLimit: limited, nowMs: now), .usageLimit(resetsAtMs: reset))
        let warning = ConversationRateLimit(status: "warning", utilization: 0.93, resetsAtMs: reset)
        XCTAssertNil(AgentChatBanner.derive(turn: turn("completed"), rateLimit: warning, nowMs: now))
    }

    func testResetTimeIsRemovedWhenItPasses() {
        XCTAssertEqual(
            AgentChatBanner.usageLimitTitle(resetsAtMs: now, nowMs: now),
            "Usage limit reached")
    }

    func testAnyOtherFailureIsALostConnection() {
        XCTAssertEqual(AgentChatBanner.derive(turn: turn("failed", failure: "other"), rateLimit: nil, nowMs: now), .lostConnection)
        XCTAssertEqual(AgentChatBanner.derive(turn: turn("failed"), rateLimit: nil, nowMs: now), .lostConnection)
        XCTAssertNil(AgentChatBanner.derive(turn: turn("interrupted"), rateLimit: nil, nowMs: now))
    }

    func testBannerTitles() {
        let utc = TimeZone(identifier: "UTC")!
        let locale = Locale(identifier: "en_US")
        // 2027-01-15 12:00 UTC; the reset at 16:00 the same day.
        let noon: Int64 = 1_800_014_400_000
        let reset = noon + 4 * 3_600_000
        func clean(_ s: String) -> String { s.replacingOccurrences(of: "\u{202F}", with: " ") }
        XCTAssertEqual(
            clean(AgentChatBanner.usageLimitTitle(resetsAtMs: reset, nowMs: noon, locale: locale, timeZone: utc)),
            "Usage limit reached · resets at 4:00 PM")
        let nextDay = clean(AgentChatBanner.usageLimitTitle(resetsAtMs: reset + 86_400_000, nowMs: noon, locale: locale, timeZone: utc))
        XCTAssertTrue(nextDay.hasPrefix("Usage limit reached · resets at "), nextDay)
        XCTAssertTrue(nextDay.contains("4:00 PM"), nextDay)
        XCTAssertNotEqual(nextDay, "Usage limit reached · resets at 4:00 PM")
        XCTAssertEqual(AgentChatBanner.usageLimitTitle(resetsAtMs: nil, nowMs: noon), "Usage limit reached")
        XCTAssertEqual(AgentChatBanner.lostConnectionTitle(agentName: "Claude"), "Lost connection to Claude")
        XCTAssertEqual(AgentChatBanner.signInTitle(agentName: "Codex"), "Codex isn’t signed in")
    }

    func testLoginCommands() {
        XCTAssertEqual(AgentChatBanner.loginCommand(agentType: "claude"), "claude auth login")
        XCTAssertEqual(AgentChatBanner.loginCommand(agentType: "codex"), "codex login")
        XCTAssertEqual(AgentChatBanner.loginCommand(agentType: "opencode"), "opencode auth login")
        XCTAssertNil(AgentChatBanner.loginCommand(agentType: "terminal"))
    }
}

final class AgentChatFollowStateTests: XCTestCase {
    func testFollowsUntilTheReaderScrollsUp() {
        var state = AgentChatFollowState()
        XCTAssertTrue(state.shouldFollowNewOutput)
        XCTAssertFalse(state.showsJumpToLatest)
        state.userBeganScrolling()
        XCTAssertFalse(state.shouldFollowNewOutput)
        state.userEndedScrolling(distanceFromBottom: 400)
        XCTAssertFalse(state.shouldFollowNewOutput)
        XCTAssertTrue(state.showsJumpToLatest)
    }

    func testScrollingBackToTheBottomFollowsAgain() {
        var state = AgentChatFollowState()
        state.userBeganScrolling()
        state.userEndedScrolling(distanceFromBottom: 10)
        XCTAssertTrue(state.shouldFollowNewOutput)
    }

    func testReachingTheBottomResumesButMidGestureDoesNot() {
        var state = AgentChatFollowState()
        state.userBeganScrolling()
        XCTAssertFalse(state.resumes(atDistanceFromBottom: 0))
        state.userEndedScrolling(distanceFromBottom: 300)
        XCTAssertFalse(state.resumes(atDistanceFromBottom: 300))
        XCTAssertTrue(state.resumes(atDistanceFromBottom: 0))
        // Growing content while the reader is away never resumes by itself.
        XCTAssertFalse(AgentChatFollowState().resumes(atDistanceFromBottom: 0))
    }

    func testJumpToLatestFollowsAgain() {
        var state = AgentChatFollowState()
        state.userBeganScrolling()
        state.jumpToLatest()
        XCTAssertTrue(state.shouldFollowNewOutput)
        XCTAssertFalse(state.showsJumpToLatest)
    }

    func testDistanceFromBottom() {
        XCTAssertEqual(AgentChatFollowState.distanceFromBottom(contentHeight: 1000, viewportHeight: 400, offsetY: 500), 100)
        XCTAssertEqual(AgentChatFollowState.distanceFromBottom(contentHeight: 300, viewportHeight: 400, offsetY: 0), 0)
    }
}


final class PiChatPresentationTests: XCTestCase {
    func testGivenPiEditsWithoutFileTargetsShouldSummarizeToolCalls() {
        let items = [
            PiChatPresentation.tool(id: "first", name: "edit", state: "finished", text: "Changed the first file"),
            PiChatPresentation.tool(id: "second", name: "edit", state: "finished", text: "Changed the second file"),
        ]

        XCTAssertEqual(AgentChatActivity.summary(items), "Used 2 tools")
    }

    func testGivenPiRowsShouldKeepTheNativeTextToolIdentityAndError() {
        let items = PiChatPresentation.message(id: "user", role: "user", text: "Read the fixture", error: nil)
            + [PiChatPresentation.tool(id: "read-with-hyphens", name: "read", state: "running", text: "partial")]
            + PiChatPresentation.message(id: "reply", role: "assistant", text: "**Done**", error: "Provider disconnected")

        XCTAssertEqual(items.map(\.id), ["message:user", "tool:read-with-hyphens", "message:reply", "error:reply"])
        XCTAssertEqual(items.map(\.status), [.completed, .running, .completed, .failed])
        XCTAssertEqual(items.map(\.body), [
            .userMessage(text: "Read the fixture"),
            .tool(name: "read", category: "read", title: "read", input: "", output: "partial"),
            .assistantMessage(text: "**Done**"),
            .notice(level: "error", text: "Provider disconnected"),
        ])
    }
}

// MARK: - Rewind and undo (CLI parity, round 1)

final class AgentChatRewindTests: XCTestCase {
    private let options = """
        [{"id":"files","label":"Restore files","description":"Puts files back.","restores_files":true,"rewinds_conversation":false},
         {"id":"conversation","label":"Rewind conversation","description":"Forgets this message.","restores_files":false,"rewinds_conversation":true},
         {"id":"undo","label":"Undo to here","description":"Undoes messages and files.","restores_files":true,"rewinds_conversation":true}]
        """

    private func snapshot(capabilities: String, running: Bool = false, items: String) -> ConversationSnapshot {
        try! JSONDecoder().decode(
            ConversationSnapshot.self,
            from: Data("""
                {"agent_id":"a1","revision":1,"thread":{"driver":"claude"},"capabilities":\(capabilities),
                 "turn":\(running ? #"{"id":"t2","status":"running"}"# : #"{"id":"t1","status":"completed"}"#),
                 "items":\(items),"requests":[],"session":{"rewind_options":\(options)}}
                """.utf8))
    }

    private let conversation = """
        [{"id":"u1","status":"completed","type":"user_message","text":"First","rewind":["files","conversation","undo"]},
         {"id":"a1","status":"completed","type":"assistant_message","text":"Done"},
         {"id":"c1","status":"completed","type":"command","command":"cargo test","output":""},
         {"id":"u2","status":"completed","type":"user_message","text":"Second","rewind":["conversation"]},
         {"id":"a2","status":"completed","type":"assistant_message","text":"Also done"},
         {"id":"s1","status":"completed","type":"assistant_message","text":"child","parent_item_id":"a2"},
         {"id":"u3","status":"completed","type":"user_message","text":"No rewind here"}]
        """

    func testGivenARewindableMessageShouldListOnlyItsOptionsInTheAgentsOrder() throws {
        let s = snapshot(capabilities: #"{"rewind":true}"#, items: conversation)
        let first = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "Claude"))
        XCTAssertEqual(first.options.map(\.label), ["Restore files", "Rewind conversation", "Undo to here"])
        XCTAssertEqual(first.options.map(\.description), ["Puts files back.", "Forgets this message.", "Undoes messages and files."])
        XCTAssertEqual(first.options.map(\.isDisabled), [false, false, false])
        let second = try XCTUnwrap(AgentChatRewindMenu(item: s.items[3], snapshot: s, agentName: "Claude"))
        XCTAssertEqual(second.options.map(\.id), ["conversation"])
        XCTAssertNil(AgentChatRewindMenu(item: s.items[6], snapshot: s, agentName: "Claude"), "no rewind ids")
        XCTAssertNil(AgentChatRewindMenu(item: s.items[1], snapshot: s, agentName: "Claude"), "not a user message")
        let noCapability = snapshot(capabilities: "{}", items: conversation)
        XCTAssertNil(AgentChatRewindMenu(item: noCapability.items[0], snapshot: noCapability, agentName: "Claude"))
        XCTAssertEqual(AgentChatRewindMenu.title, "Rewind to before this message")
        XCTAssertEqual(AgentChatRewindMenu.buttonLabel, "Rewind options for this message")
    }

    func testGivenARunningTurnShouldDisableRewindForEveryAgent() throws {
        for (capabilities, agent) in [(#"{"rewind":true,"redo":true}"#, "OpenCode"), (#"{"rewind":true}"#, "Claude")] {
            let running = snapshot(capabilities: capabilities, running: true, items: conversation)
            let menu = try XCTUnwrap(AgentChatRewindMenu(item: running.items[0], snapshot: running, agentName: agent))
            XCTAssertTrue(menu.options.allSatisfy(\.isDisabled), agent)
            XCTAssertEqual(menu.options[0].description, "Available when \(agent) finishes the turn.")
        }
    }

    func testRestoringFilesAndConversationPutsTheMessageBackInTheComposer() throws {
        let both = """
            [{"id":"both","label":"Restore files and conversation","description":"Both.","restores_files":true,"rewinds_conversation":true}]
            """
        let s = try JSONDecoder().decode(ConversationSnapshot.self, from: Data("""
            {"agent_id":"a1","revision":1,"thread":{"driver":"claude"},"capabilities":{"rewind":true},
             "turn":{"id":"t1","status":"completed"},"requests":[],"session":{"rewind_options":\(both)},
             "items":[{"id":"u1","status":"completed","type":"user_message","text":"First","rewind":["both"]}]}
            """.utf8))
        let option = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "Claude")).options[0]
        XCTAssertTrue(AgentChatRewindMenu.restoresDraft(option))
        XCTAssertEqual(
            AgentChatRewindMenu.announcement(option, undo: nil),
            "Restored files and rewound the conversation. Message is back in the composer")
        let canRedo = snapshot(capabilities: #"{"rewind":true,"redo":true}"#, items: conversation)
        let menu = try XCTUnwrap(AgentChatRewindMenu(item: canRedo.items[0], snapshot: canRedo, agentName: "OpenCode"))
        let undo = try XCTUnwrap(menu.options.first { $0.id == "undo" })
        XCTAssertFalse(AgentChatRewindMenu.restoresDraft(undo), "an undo is redone, not retyped")
    }

    func testRewindingTheConversationPutsTheMessageBackInTheComposer() throws {
        let s = snapshot(capabilities: #"{"rewind":true}"#, items: conversation)
        let options = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "Claude")).options
        XCTAssertEqual(options.map(AgentChatRewindMenu.restoresDraft), [false, true, true], "files alone keep the conversation")
        XCTAssertEqual(AgentChatRewindMenu.announcement(options[0], undo: nil), "Restored files to before this message")
        XCTAssertEqual(
            AgentChatRewindMenu.announcement(options[1], undo: nil), "Conversation rewound. Message is back in the composer")
    }

    /// SES-D: Codex's one rewind, in the kit's words (`codex.rs` `rewind_options`), says files are
    /// not restored, sends `rewind` with its ID and puts the message back (Codex has no redo).
    func testCodexsRewindSaysFilesAreNotRestoredAndPutsTheMessageBack() throws {
        let s = try JSONDecoder().decode(
            ConversationSnapshot.self,
            from: Data(#"""
                {"agent_id":"a1","revision":1,"thread":{"driver":"codex"},"capabilities":{"rewind":true},
                 "turn":{"id":"t1","status":"completed"},"requests":[],
                 "items":[{"id":"u1","status":"completed","type":"user_message","text":"fix the test","rewind":["conversation"]},
                          {"id":"a1","status":"completed","type":"assistant_message","text":"Done."}],
                 "session":{"rewind_options":[{"id":"conversation","label":"Rewind conversation",
                   "description":"Removes this message and everything after it from Codex's history. Files are not restored.",
                   "restores_files":false,"rewinds_conversation":true}]}}
                """#.utf8))
        let menu = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "Codex"))
        XCTAssertEqual(menu.options.map(\.label), ["Rewind conversation"], "no Restore files on Codex")
        let option = menu.options[0]
        XCTAssertTrue(option.description.hasSuffix("Files are not restored."))
        XCTAssertFalse(option.restoresFiles)
        XCTAssertFalse(option.undoes, "Codex has no redo")
        XCTAssertEqual(ConversationAction.rewind(itemId: menu.itemId, optionId: option.id), .rewind(itemId: "u1", optionId: "conversation"))
        XCTAssertTrue(AgentChatRewindMenu.restoresDraft(option))
        XCTAssertNil(AgentChatUndo.after(undoing: "u1", with: option, snapshot: s))
        XCTAssertEqual(AgentChatRewindMenu.announcement(option, undo: nil), "Conversation rewound. Message is back in the composer")
    }

    func testGivenAnUndoTheAgentCanRedoShouldCountTheTopLevelMessagesItRemoves() throws {
        let s = snapshot(capabilities: #"{"rewind":true,"redo":true}"#, items: conversation)
        let undo = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "OpenCode")).options[2]
        let undone = try XCTUnwrap(AgentChatUndo.after(undoing: "u1", with: undo, snapshot: s))
        XCTAssertEqual(undone.count, 5, "u1, a1, u2, a2, u3; the command and the nested message are not messages")
        XCTAssertEqual(undone.label, "Undid 5 messages")
        XCTAssertEqual(AgentChatUndo(count: 1, turnId: nil).label, "Undid 1 message")
        XCTAssertEqual(AgentChatRewindMenu.announcement(undo, undo: undone), "Undid 5 messages")
        XCTAssertEqual(AgentChatUndo.redoneAnnouncement, "Redone. Messages and file changes restored")

        let filesOnly = try XCTUnwrap(AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "OpenCode")).options[0]
        XCTAssertNil(AgentChatUndo.after(undoing: "u1", with: filesOnly, snapshot: s), "the conversation stays")
        let noRedo = snapshot(capabilities: #"{"rewind":true}"#, items: conversation)
        XCTAssertNil(AgentChatUndo.after(undoing: "u1", with: undo, snapshot: noRedo))
    }

    func testGivenTheAgentRemovesTheUndoneItemsShouldDropThemAndKeepRedo() throws {
        let s = snapshot(capabilities: #"{"rewind":true,"redo":true}"#, items: conversation)
        let option = try XCTUnwrap(AgentChatRewindMenu(item: s.items[3], snapshot: s, agentName: "OpenCode")).options[0]
        // Counted before the removal arrives: the menu acts on the transcript the user saw.
        let undone = try XCTUnwrap(AgentChatUndo.after(undoing: "u2", with: option, snapshot: s))
        XCTAssertEqual(undone.label, "Undid 3 messages", "u2, a2, u3")

        var after = s
        after.apply(try JSONDecoder().decode(
            ConversationEvent.self, from: Data(#"{"type":"items_removed","item_ids":["u2","a2","u3"]}"#.utf8)))
        XCTAssertEqual(after.items.map(\.id), ["u1", "a1", "c1"], "the message nested under a2 goes with it")
        XCTAssertTrue(undone.isCurrent(in: after), "Redo stays until a new turn starts")
        XCTAssertNotNil(
            AgentChatRewindMenu(item: after.items[0], snapshot: after, agentName: "OpenCode"),
            "the remaining message can still be rewound")
    }

    func testRedoLastsUntilTheNextTurnStarts() {
        let s = snapshot(capabilities: #"{"rewind":true,"redo":true}"#, items: conversation)
        let undo = AgentChatUndo(count: 2, turnId: "t1")
        XCTAssertTrue(undo.isCurrent(in: s))
        var next = s
        next.apply(.turnStarted(turnId: "t3"))
        XCTAssertFalse(undo.isCurrent(in: next))
        XCTAssertFalse(undo.isCurrent(in: snapshot(capabilities: #"{"rewind":true}"#, items: conversation)))
        XCTAssertFalse(undo.isCurrent(in: nil))
    }
}

// MARK: - CLI parity, round 2: transcript items (CP03)

final class AgentChatTranscriptItemTests: XCTestCase {
    private func decodeItem(_ json: String) -> ConversationItem {
        try! JSONDecoder().decode(ConversationItem.self, from: Data(json.utf8))
    }

    func testRoundTwoItemsGetTheirOwnLinesBetweenActivity() {
        let hook = item("h1", .hook(event: "PreToolUse", name: "PreToolUse:Bash", output: "ok", exitCode: 0, outcome: "success"))
        let denied = item("d1", .permissionDenied(tool: "Bash", reason: nil, inputSummary: "touch x"))
        let diff = item("td", .turnDiff(changes: [ConversationFileChange(path: "/repo/a.swift", kind: "modify", diff: "+a")]))
        let image = item("img", .generatedImage(path: "/tmp/i.png", prompt: "a fox", revisedPrompt: nil))
        let blocks = AgentChatTranscriptBuilder.blocks([read("r1"), hook, read("r2"), denied, diff, image])
        XCTAssertEqual(blocks.map(\.id), ["group-r1", "h1", "group-r2", "d1", "td", "img"])
        let empty = item("td2", .turnDiff(changes: []))
        XCTAssertTrue(AgentChatTranscriptBuilder.blocks([empty]).isEmpty, "a turn with no changes shows no row")
    }

    func testHookLinesFoldTheirOutputAndWarnWhenTheyBlock() throws {
        let ok = try XCTUnwrap(AgentChatHookLine(item("h", .hook(
            event: "PreToolUse", name: "PreToolUse:Bash", output: "checked", exitCode: 0, outcome: "success"))))
        XCTAssertEqual(ok.title, "Hook PreToolUse:Bash · exit 0")
        XCTAssertFalse(ok.warns)
        XCTAssertEqual(ok.output, "checked")
        let blocking = try XCTUnwrap(AgentChatHookLine(item("h", .hook(
            event: "PreToolUse", name: "guard.sh", output: "no writes to target/", exitCode: 2, outcome: "error"))))
        XCTAssertEqual(blocking.title, "Hook PreToolUse · guard.sh · exit 2")
        XCTAssertTrue(blocking.warns)
        let silentFailure = try XCTUnwrap(AgentChatHookLine(item("h", .hook(
            event: "Stop", name: "", output: "", exitCode: nil, outcome: "error"))))
        XCTAssertEqual(silentFailure.title, "Hook Stop · failed")
        XCTAssertTrue(silentFailure.warns)
        let running = try XCTUnwrap(AgentChatHookLine(item("h", .hook(
            event: "PostToolUse", name: "PostToolUse:Edit", output: "", exitCode: nil, outcome: nil), status: .running)))
        XCTAssertEqual(running.title, "Hook PostToolUse:Edit")
        XCTAssertTrue(running.running)
        XCTAssertNil(AgentChatHookLine(read("r")))
    }

    func testDenialLinesNameTheToolTargetAndRule() throws {
        let rule = try XCTUnwrap(AgentChatDenialLine(item("d", .permissionDenied(
            tool: "Bash", reason: "Denied by rule Bash(touch:*)", inputSummary: "touch target/.daemon.lock\nmore"))))
        XCTAssertEqual(rule.title, "Denied Bash · touch target/.daemon.lock")
        XCTAssertEqual(rule.reason, "Denied by rule Bash(touch:*)")
        let bare = try XCTUnwrap(AgentChatDenialLine(item("d", .permissionDenied(tool: "Write", reason: " ", inputSummary: nil))))
        XCTAssertEqual(bare.title, "Denied Write")
        XCTAssertNil(bare.reason)
    }

    func testDiagnosticsBadgeCountsErrorsOnlyAndListsEverything() {
        let change = ConversationFileChange(
            path: "/repo/Sources/a.swift", kind: "modify", diff: "+x",
            diagnostics: [
                .init(severity: "warning", message: "unused variable", line: 3, column: 9, source: "swift"),
                .init(severity: "error", message: "cannot find 'x'", line: 12, column: 4, source: "swift"),
                .init(severity: "error", message: "missing return", line: 20, column: nil, source: nil),
                .init(severity: "hint", message: "consider let", line: 1, column: 1, source: nil),
            ])
        let diagnostics = AgentChatDiagnostics(change)
        XCTAssertEqual(diagnostics.badge, "2 errors")
        XCTAssertEqual(diagnostics.badgeAccessibilityLabel, "2 errors after this edit. Show")
        XCTAssertEqual(diagnostics.listTitle, "2 errors in a.swift")
        XCTAssertEqual(diagnostics.rows.map(\.location), ["12:4", "20", "3:9"], "errors first, hints left out")
        XCTAssertEqual(diagnostics.rows.map(\.message), ["cannot find 'x'", "missing return", "unused variable"])
        XCTAssertEqual(diagnostics.rows.map(\.isError), [true, true, false])
        XCTAssertEqual(diagnostics.rows[0].source, "swift")

        let warningsOnly = AgentChatDiagnostics(ConversationFileChange(
            path: "/repo/a.swift", kind: "modify", diff: "+x",
            diagnostics: [.init(severity: "warning", message: "w", line: 1, column: 1, source: nil)]))
        XCTAssertNil(warningsOnly.badge, "decision 13: errors only")
        XCTAssertEqual(warningsOnly.rows.count, 1, "listed when the row is opened")
        XCTAssertEqual(AgentChatDiagnostics(ConversationFileChange(
            path: "/a", kind: "add", diff: "", diagnostics: [.init(severity: "error", message: "e", line: nil, column: nil, source: nil)]
        )).badge, "1 error")
    }

    func testTurnDiffLineCountsFilesAndLines() {
        let changes = [
            ConversationFileChange(path: "/repo/a.swift", kind: "modify", diff: "+a\n+b\n-c"),
            ConversationFileChange(path: "/repo/b.swift", kind: "add", diff: "+x"),
        ]
        let parts = AgentChatTurnDiff.parts(changes)
        XCTAssertEqual(parts.map(\.text).joined(), "Changes in this turn · 2 files +3 −1")
        XCTAssertEqual(parts.map(\.accessibilityText).joined(), "Changes in this turn · 2 files 3 added 1 removed")
        XCTAssertEqual(
            AgentChatTurnDiff.parts([changes[1]]).map(\.text).joined(), "Changes in this turn · 1 file +1")
    }

    /// CX-B: the row opens to one diff per file, each its own disclosure.
    func testTurnDiffOpensToOneDiffPerFile() {
        let changes = [
            ConversationFileChange(path: "/repo/a.swift", kind: "modify", diff: "+a\n-c"),
            ConversationFileChange(path: "/repo/b.swift", kind: "add", diff: "+x"),
            ConversationFileChange(path: "/repo/a.swift", kind: "modify", diff: "+b"),
        ]
        let files = AgentChatTurnDiff.files(itemId: "diff-t1", changes)
        XCTAssertEqual(files.map(\.change.path), ["/repo/a.swift", "/repo/b.swift"])
        XCTAssertEqual(files[0].change.diff, "+a\n-c\n+b", "a file named twice shows once")
        XCTAssertEqual(files[1].change.kind, "add")
        XCTAssertEqual(Set(files.map(\.id)).count, 2, "each file opens on its own")
        XCTAssertEqual(files[0].id, AgentChatDiff.disclosureID(itemID: "diff-t1", path: "/repo/a.swift"))
        XCTAssertEqual(AgentChatTurnDiff.parts(changes).map(\.text).joined(), "Changes in this turn · 2 files +3 −1")
    }

    func testSubagentProgressTicksThenFreezesAtItsOwnDuration() {
        let live = decodeItem("""
            {"id":"s","status":"running","type":"subagent","title":"Map the browser code","agent":"Explore",
             "started_at_ms":1000,"progress":{"tokens":12400,"tool_uses":8,"last_tool":"Read"}}
            """)
        XCTAssertEqual(AgentChatSubagent.progressLine(live), "12.4k tokens · 8 tool uses · Read")
        XCTAssertEqual(
            AgentChatSubagent.accessibilityLabel(live, turn: nil, nowMs: 43_000),
            "Explore agent, map the browser code, running")
        let one = decodeItem(#"{"id":"s","status":"running","type":"subagent","title":"t","progress":{"tool_uses":1}}"#)
        XCTAssertEqual(AgentChatSubagent.progressLine(one), "1 tool use")
        let done = decodeItem("""
            {"id":"s","status":"completed","type":"subagent","title":"Map the browser code","agent":"Explore",
             "started_at_ms":1000,"ended_at_ms":500000,"duration_ms":134000,"progress":{"tokens":20000}}
            """)
        XCTAssertNil(AgentChatSubagent.progressLine(done), "the sub-line is for a running subagent")
        XCTAssertEqual(AgentChatSubagent.duration(done, turn: nil, nowMs: 900_000), "2m 14s", "the agent's own duration")
        XCTAssertEqual(
            AgentChatSubagent.accessibilityLabel(done, turn: nil, nowMs: 900_000),
            "Explore agent, map the browser code finished, 2 minutes 14 seconds")
        XCTAssertEqual(AgentChatDuration.spoken(ms: 1_000), "1 second")
        XCTAssertEqual(AgentChatDuration.spoken(ms: 3_720_000), "1 hour 2 minutes")
    }

    func testReasoningSummaryOpensToItsParagraphs() {
        let summary = decodeItem("""
            {"id":"r","status":"completed","type":"reasoning","summary":true,"text":"**Plan**\\n\\nRead the file.\\n\\n\\nThen edit.",
             "started_at_ms":1000,"ended_at_ms":5000}
            """)
        XCTAssertEqual(AgentChatThought.detail(summary), .summary(["**Plan**", "Read the file.", "Then edit."]))
        XCTAssertEqual(AgentChatThought.detail(thought("t", "raw thinking")), .raw("raw thinking"))
        XCTAssertNil(AgentChatThought.detail(thought("t")))
    }

    func testWebResultsAreTitledLinksWithTheirDomain() {
        let rows = AgentChatWebResultRow.rows([
            ConversationWebResult(title: "Swift Testing", url: "https://www.swift.org/documentation/testing", snippet: nil),
            ConversationWebResult(title: "", url: "http://example.com/a", snippet: "s"),
            ConversationWebResult(title: "Local", url: "file:///etc/passwd", snippet: nil),
        ])
        XCTAssertEqual(rows.map(\.title), ["Swift Testing", "example.com"])
        XCTAssertEqual(rows.map(\.domain), ["swift.org", "example.com"])
        XCTAssertEqual(rows.map(\.url.absoluteString), ["https://www.swift.org/documentation/testing", "http://example.com/a"])
    }

    func testGeneratedImageIsNamedByItsRevisedPrompt() throws {
        let image = try XCTUnwrap(AgentChatGeneratedImage(item("i", .generatedImage(
            path: "/tmp/i.png", prompt: "a fox", revisedPrompt: "A red fox in snow, watercolor"))))
        XCTAssertEqual(image.caption, "A red fox in snow, watercolor")
        XCTAssertEqual(image.accessibilityLabel, "Generated image: A red fox in snow, watercolor. Enlarge")
        let bare = try XCTUnwrap(AgentChatGeneratedImage(item("i", .generatedImage(path: nil, prompt: nil, revisedPrompt: nil))))
        XCTAssertNil(bare.caption)
        XCTAssertEqual(bare.accessibilityLabel, "Generated image. Enlarge")
        XCTAssertEqual(AgentChatGeneratedImage.dialogTitle, "Generated image")
        XCTAssertEqual(AgentChatGeneratedImage.closeLabel, "Close image")
    }

    /// CX-H: the card reads the picture from the daemon's stored copy (attachment 0 of the item,
    /// `conversation_attachment_read` on both hosts), not from the agent's path.
    func testGeneratedImageReadsItsBytesFromTheDaemonsStoredCopy() async throws {
        let image = try XCTUnwrap(AgentChatGeneratedImage(item("img-1", .generatedImage(
            path: "/Users/someone/.codex/generated_images/a.png", prompt: "a fox", revisedPrompt: nil))))
        let png = try XCTUnwrap(Data(base64Encoded:
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="))
        var reads: [String] = []
        let picture = await image.picture { itemId, index in
            reads.append("\(itemId)#\(index)")
            return png
        }
        XCTAssertEqual(reads, ["img-1#0"])
        XCTAssertEqual(picture?.width, 1)
        let unreadable = await image.picture { _, _ in nil }
        XCTAssertNil(unreadable, "the placeholder stays")
        let notAnImage = await image.picture { _, _ in Data("not a png".utf8) }
        XCTAssertNil(notAnImage)
    }
}

// MARK: - CLI parity, round 2: the Codex plan card (CP04)

final class AgentChatPlanCardTests: XCTestCase {
    private let plan = item("p1", .planProposal(text: "1. Read the code\n2. Fix it"))

    func testThePlanIsItsOwnBlock() {
        XCTAssertEqual(AgentChatTranscriptBuilder.blocks([text("a", "Here is my plan."), plan]).map(\.id), ["a", "p1"])
        XCTAssertTrue(AgentChatTranscriptBuilder.blocks([item("p0", .planProposal(text: "  "))]).isEmpty)
    }

    func testTheNewestPlanOffersImplementUntilSomethingIsSentAfterIt() {
        XCTAssertEqual(AgentChatPlanCard.state(items: [plan], plan: plan, canImplement: true, running: false), .open)
        XCTAssertEqual(
            AgentChatPlanCard.state(items: [plan], plan: plan, canImplement: true, running: true), .plain,
            "no buttons while a turn runs")
        XCTAssertEqual(
            AgentChatPlanCard.state(items: [plan], plan: plan, canImplement: false, running: false), .plain,
            "no buttons without implement_plan or control")
        let implemented = [plan, item("u2", .userMessage(text: "Implement the plan."), turn: "t2")]
        XCTAssertEqual(
            AgentChatPlanCard.state(items: implemented, plan: plan, canImplement: true, running: false), .collapsed,
            "decision 14: a Plan line once implemented")
        let replaced = [plan, item("p2", .planProposal(text: "Better"))]
        XCTAssertEqual(AgentChatPlanCard.state(items: replaced, plan: plan, canImplement: true, running: false), .collapsed)
        XCTAssertEqual(AgentChatPlanCard.implementLabel, "Implement plan")
        XCTAssertEqual(AgentChatPlanCard.keepPlanningLabel, "Keep planning")
        XCTAssertEqual(AgentChatPlanCard.title, "Plan")
    }
}

// MARK: - Codex review (CP04)

final class AgentChatReviewTests: XCTestCase {
    /// CX-D on iPhone: Review… lists what the daemon reports (`conversation_review_sources`,
    /// the shape `pu-core` exports), each commit aged from its time.
    func testTheDaemonsReviewSourcesFillThePicker() throws {
        let reply = try JSONDecoder().decode(AgentChatReviewSourcesReply.self, from: Data(#"""
            {"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":2,"added":10,"removed":3},
             "base_branch":"main","branches":["main","origin/main"],
             "commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}
            """#.utf8))
        let source = reply.source(
            nowMs: 1_796_615_396_000 + 2 * 3_600_000, locale: Locale(identifier: "en_US"), timeZone: TimeZone(identifier: "UTC")!)
        XCTAssertEqual(source.recordedBase, "main")
        XCTAssertEqual(source.commits.map(\.shortSha), ["fb71e83"])
        XCTAssertEqual(source.commits.first?.age, "2 h ago")
        var picker = AgentChatReviewPicker(source: source)
        XCTAssertEqual(picker.kinds, [.uncommitted, .baseBranch, .commit, .custom])
        XCTAssertEqual(picker.branchOptions, ["main", "origin/main"])
        XCTAssertEqual(picker.uncommittedDetail, "2 files · +10 −3")
        picker.kind = .commit
        XCTAssertEqual(picker.target, .commit(sha: "fb71e83d218b0a365c059d9f7c0daa7dba2c685c", title: "Change add"))
        let bare = try JSONDecoder().decode(AgentChatReviewSourcesReply.self, from: Data(#"""
            {"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":0,"added":0,"removed":0},"branches":[],"commits":[]}}
            """#.utf8))
        XCTAssertEqual(AgentChatReviewPicker(source: bare.source(nowMs: 0)).kinds, [.uncommitted, .custom])
    }

    private let codexResult = """
        add() is broken.

        Review comment:

        - [P1] add() subtracts — /work/src/app.py:2-2
          `add` returns `a - b`, so every caller gets the wrong sum.
        - [P3] Name is vague — /work/src/util.py:10-14
          Call it `total`.
          It reads better.
        """

    private func source(commits: [AgentChatReviewSource.Commit] = [
        .init(sha: "fb71e83d218b", title: "Change add", age: "2 hours ago"),
        .init(sha: "0a1b2c3d4e5f", title: "Fix the parser", age: "1 day ago"),
    ]) -> AgentChatReviewSource {
        AgentChatReviewSource(
            recordedBase: "pu/driver-gaps", branches: ["main", "pu/driver-gaps"], commits: commits,
            uncommitted: .init(files: 3, added: 12, removed: 4))
    }

    func testThePickerStartsOnTheRecordedBaseBranch() {
        let picker = AgentChatReviewPicker(source: source())
        XCTAssertEqual(picker.kind, .baseBranch)
        XCTAssertEqual(picker.branchOptions, ["pu/driver-gaps", "main"])
        XCTAssertEqual(picker.branchLabel("pu/driver-gaps"), "pu/driver-gaps (recorded base)")
        XCTAssertEqual(picker.branchLabel("main"), "main")
        XCTAssertEqual(picker.target, .baseBranch("pu/driver-gaps"))
        XCTAssertEqual(picker.uncommittedDetail, "3 files · +12 −4")
        XCTAssertEqual(AgentChatReviewPicker.Kind.allCases.map(\.title), [
            "Uncommitted changes", "Against base branch", "A commit", "Custom instructions",
        ])
    }

    func testWithoutABaseOrCommitsOnlyUncommittedAndCustomAreOffered() {
        let picker = AgentChatReviewPicker(source: .empty)
        XCTAssertEqual(picker.kinds, [.uncommitted, .custom])
        XCTAssertEqual(picker.kind, .uncommitted)
        XCTAssertEqual(picker.target, .uncommitted)
        XCTAssertNil(picker.uncommittedDetail)
    }

    func testSearchingCommitsFiltersByTitleOrShaAndPicksTheFirstMatch() {
        var picker = AgentChatReviewPicker(source: source())
        picker.kind = .commit
        XCTAssertEqual(picker.target, .commit(sha: "fb71e83d218b", title: "Change add"))
        picker.commitSearch = "PARSER"
        XCTAssertEqual(picker.matchingCommits.map(\.sha), ["0a1b2c3d4e5f"])
        XCTAssertEqual(picker.target, .commit(sha: "0a1b2c3d4e5f", title: "Fix the parser"))
        picker.commitSearch = "fb71"
        XCTAssertEqual(picker.matchingCommits.map(\.title), ["Change add"])
        picker.commitSearch = "nothing"
        XCTAssertTrue(picker.matchingCommits.isEmpty)
        XCTAssertNil(picker.target)
        XCTAssertEqual(AgentChatReviewSource.Commit(sha: "fb71e83d218b", title: "x", age: nil).shortSha, "fb71e83")
    }

    func testCustomInstructionsNeedText() {
        var picker = AgentChatReviewPicker(source: source())
        picker.kind = .custom
        XCTAssertNil(picker.target)
        picker.instructions = "  Focus on error handling \n"
        XCTAssertEqual(picker.target, .custom(instructions: "Focus on error handling"))
    }

    func testStartWaitsForTheTurnToEnd() {
        let picker = AgentChatReviewPicker(source: source())
        XCTAssertTrue(picker.canStart(running: false))
        XCTAssertFalse(picker.canStart(running: true))
        XCTAssertEqual(AgentChatReviewPicker.waitReason(running: true), "After this turn")
        XCTAssertNil(AgentChatReviewPicker.waitReason(running: false))
    }

    func testCodexFindingsParseIntoRows() throws {
        let review = try XCTUnwrap(AgentChatReviewResult.parse(codexResult, projectRoot: "/work"))
        XCTAssertEqual(review.explanation, "add() is broken.")
        XCTAssertEqual(review.countLabel, "2 findings")
        XCTAssertEqual(review.announcement, "Review finished, 2 findings")
        XCTAssertEqual(review.findings.map(\.priority), [1, 3])
        XCTAssertEqual(review.findings[0].title, "add() subtracts")
        XCTAssertEqual(review.findings[0].path, "/work/src/app.py")
        XCTAssertEqual(review.findings[0].location, "src/app.py:2")
        XCTAssertEqual(review.findings[0].body, "`add` returns `a - b`, so every caller gets the wrong sum.")
        XCTAssertEqual(review.findings[0].accessibilityLabel, "P1, add() subtracts, app.py line 2")
        XCTAssertEqual(review.findings[1].location, "src/util.py:10-14")
        XCTAssertEqual(review.findings[1].body, "Call it `total`.\nIt reads better.")
        XCTAssertEqual(review.findings[1].accessibilityLabel, "P3, Name is vague, util.py lines 10 to 14")
        XCTAssertEqual(review.findings[1].startLine, 10)
        XCTAssertNil(AgentChatReviewResult.parse("Looks good to me.", projectRoot: nil))
        XCTAssertEqual(
            AgentChatReviewResult(explanation: "", findings: [review.findings[0]]).countLabel, "1 finding")
    }

    private func reviewRequest(_ id: String, _ target: ConversationReviewTarget, text: String = "Review") -> ConversationItem {
        var request = item(id, .userMessage(text: text))
        request.review = target
        return request
    }

    func testAReviewTurnShowsItsTargetLineAndOneResultCard() {
        let items = [
            reviewRequest("u", .baseBranch("main"), text: "Review the changes against main"),
            item("n1", .notice(level: "info", text: "changes against 'main'")),
            item("n2", .notice(level: "info", text: codexResult)),
            text("m", codexResult),
        ]
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(items).last else {
            return XCTFail("no agent section")
        }
        XCTAssertEqual(blocks.map(\.id), ["review-u", "m"], "Codex's own review-mode notices are not drawn")
        guard case .reviewStart(let line, let request) = blocks[0], case .reviewResult = blocks[1] else {
            return XCTFail("\(blocks)")
        }
        XCTAssertEqual(request, "u")
        XCTAssertEqual(AgentChatReviewResult.startLine(line), "Reviewing changes against 'main'")
    }

    func testAnUnparsableReviewIsOrdinaryTextAndOtherTurnsAreUntouched() {
        let review = [reviewRequest("u", .uncommitted), text("m", "Looks good to me.")]
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(review).last,
              case .text = blocks.last else { return XCTFail() }
        let plain = [
            item("u", .userMessage(text: "Please fix it")),
            item("n", .notice(level: "info", text: "changes against 'main'")),
            text("m", codexResult),
        ]
        guard case .agent(_, let other) = AgentChatTranscriptBuilder.entries(plain).last else { return XCTFail() }
        XCTAssertEqual(other.count, 2)
        guard case .notice = other[0], case .text = other[1] else { return XCTFail("\(other)") }
    }

    func testThePillSaysReviewingWhileAReviewTurnRuns() {
        let running = ConversationTurn(id: "t", status: "running", startedAtMs: 1_000_000)
        let review = [reviewRequest("u", .commit(sha: "fb71e83", title: nil))]
        XCTAssertTrue(AgentChatReviewResult.isReviewing(items: review, turn: running))
        XCTAssertFalse(AgentChatReviewResult.isReviewing(
            items: [item("u", .userMessage(text: "Review the uncommitted changes"))], turn: running),
            "only the message's review target marks a review")
        XCTAssertFalse(AgentChatReviewResult.isReviewing(
            items: review, turn: ConversationTurn(id: "t", status: "completed", startedAtMs: 1)))
        let status = AgentChatStatus.derive(
            turn: running, pendingRequests: 0, nowMs: 1_048_000, reviewing: true)
        XCTAssertEqual(status, .reviewing(seconds: 48))
        XCTAssertEqual(status.label, "Reviewing · 0:48")
        XCTAssertEqual(status.accessibilityLabel, "Status: Reviewing")
        XCTAssertEqual(
            AgentChatStatus.derive(turn: running, pendingRequests: 1, nowMs: 1_048_000, reviewing: true), .waiting)
    }

    func testTheUserMessagesReviewTargetMarksAReviewTurn() {
        var request = item("u", .userMessage(text: "Look over my branch please"))
        request.review = .baseBranch("main")
        let running = ConversationTurn(id: "t", status: "running", startedAtMs: 1)
        XCTAssertTrue(AgentChatReviewResult.isReviewing(items: [request], turn: running))
        XCTAssertEqual(AgentChatReviewResult.runningReviewId(items: [request], turn: running), "u")
        XCTAssertNil(AgentChatReviewResult.runningReviewId(
            items: [request], turn: ConversationTurn(id: "t", status: "completed", startedAtMs: 1)))
        let items = [request, item("n1", .notice(level: "info", text: "changes against 'main'")), read("r1")]
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(items).last,
              case .reviewStart(let line, let requestId) = blocks.first else { return XCTFail() }
        XCTAssertEqual(blocks.map(\.id), ["review-u", "group-r1"], "the line comes from the target, not the notice")
        XCTAssertEqual(requestId, "u")
        XCTAssertEqual(AgentChatReviewResult.startLine(line), "Reviewing changes against 'main'")
    }

    func testTheReviewMarkerDecodesFromTheUserMessage() {
        func decodeItem(_ json: String) -> ConversationItem {
            try! JSONDecoder().decode(ConversationItem.self, from: Data(json.utf8))
        }
        func target(_ json: String) -> ConversationReviewTarget? {
            decodeItem(#"{"id":"u","status":"completed","type":"user_message","text":"x","review":\#(json)}"#).review
        }
        XCTAssertEqual(target(#"{"type":"uncommitted"}"#), .uncommitted)
        XCTAssertEqual(target(#"{"type":"base_branch","branch":"main"}"#), .baseBranch("main"))
        XCTAssertEqual(target(#"{"type":"commit","sha":"fb71e83d","title":"Change add"}"#), .commit(sha: "fb71e83d", title: "Change add"))
        XCTAssertEqual(target(#"{"type":"commit","sha":"fb71e83d"}"#), .commit(sha: "fb71e83d", title: nil))
        XCTAssertEqual(target(#"{"type":"custom","instructions":"Look at errors"}"#), .custom(instructions: "Look at errors"))
        XCTAssertNil(decodeItem(#"{"id":"u","status":"completed","type":"user_message","text":"x"}"#).review)
    }

    func testTheReviewLineNamesTheTarget() {
        XCTAssertEqual(AgentChatReviewResult.startLine(.uncommitted), "Reviewing uncommitted changes")
        XCTAssertEqual(AgentChatReviewResult.startLine(.baseBranch("pu/driver-gaps")), "Reviewing changes against 'pu/driver-gaps'")
        XCTAssertEqual(
            AgentChatReviewResult.startLine(.commit(sha: "fb71e83d218b", title: "Change add")), "Reviewing commit fb71e83: Change add")
        XCTAssertEqual(AgentChatReviewResult.startLine(.commit(sha: "fb71e83d218b", title: nil)), "Reviewing commit fb71e83")
        XCTAssertEqual(AgentChatReviewResult.startLine(.custom(instructions: "Look at errors")), "Reviewing with your instructions")
    }

    func testAQuestionOutcomeStaysInTheTranscriptWhereItHappened() {
        let outcome = item("question:e1", .question(
            title: "Pick", server: "pagespace", page: false, outcome: "declined", summary: ""))
        let items = [item("u", .userMessage(text: "Go")), read("r1"), outcome, text("m", "Done.")]
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(items).last else { return XCTFail() }
        XCTAssertEqual(blocks.map(\.id), ["group-r1", "question:e1", "m"])
        guard case .questionOutcome = blocks[1] else { return XCTFail("\(blocks)") }
    }

    func testTheIPhoneBubbleSaysItHasActions() {
        XCTAssertEqual(
            AgentChatMessageActionsCopy.userBubbleLabel("Fix the parser"), "Your message: Fix the parser. Actions available")
        XCTAssertEqual(AgentChatMessageActionsCopy.title, "Message actions")
    }

    func testReviewIsADisabledItemWhileATurnRuns() {
        var caps = ConversationCapabilities()
        caps.reviewTargets = true
        XCTAssertEqual(
            AgentChatMoreItem.items(capabilities: caps, canAct: true, canOpenAgent: false, canReview: true), [.review])
        XCTAssertEqual(AgentChatMoreItem.review.disabledReason(running: true), "After this turn")
        XCTAssertNil(AgentChatMoreItem.review.disabledReason(running: false))
        XCTAssertNil(AgentChatMoreItem.sessions.disabledReason(running: true))
    }
}

/// A deterministic transcript generator: messages, tools that start running and finish,
/// subagents with children, compactions and streamed text.
private struct TranscriptScript {
    private var state: UInt64
    private var next = 0
    private(set) var items: [ConversationItem] = []

    init(seed: UInt64) { state = seed }

    private mutating func roll(_ bound: Int) -> Int {
        state = state &* 6364136223846793005 &+ 1442695040888963407
        return Int((state >> 33) % UInt64(bound))
    }

    private mutating func id() -> String {
        next += 1
        return "i\(next)"
    }

    mutating func step() {
        let turn = "t\(next / 7)"
        switch roll(9) {
        case 0: items.append(item(id(), .userMessage(text: "ask \(next)"), turn: turn))
        case 1: items.append(read(id(), status: .running))
        case 2:
            if let index = items.lastIndex(where: { $0.status == .running }) { items[index].status = .completed }
        case 3:
            if let index = items.lastIndex(where: { if case .assistantMessage = $0.body { return true }; return false }),
                case .assistantMessage(let old) = items[index].body {
                items[index].body = .assistantMessage(text: old + " more")
            } else {
                items.append(text(id(), "", turn: turn))
            }
        case 4: items.append(text(id(), "reply \(next)", turn: turn))
        case 5:
            let parent = items.last(where: { if case .subagent = $0.body { return true }; return false })
            if let parent, roll(2) == 0 {
                items.append(text(id(), "child \(next)", parent: parent.id))
            } else {
                items.append(item(id(), .subagent(title: "look", agent: "explore"), turn: turn))
            }
        case 6: items.append(thought(id(), roll(2) == 0 ? "" : "hmm"))
        case 7: if !items.isEmpty, roll(4) == 0 { items.remove(at: roll(items.count)) }
        default: items.append(item(id(), .compaction(summary: nil), turn: turn))
        }
    }
}

final class AgentChatTranscriptCacheTests: XCTestCase {
    private let items = [
        item("u1", .userMessage(text: "fix it")), read("r1"), text("a1", "Looking"),
        item("u2", .userMessage(text: "thanks")), text("a2", "Done"),
    ]

    func testGivenRepeatedEvaluationsOfTheSameItemsShouldGroupOnce() {
        let cache = AgentChatTranscriptCache()

        let first = cache.entries(for: items)
        let second = cache.entries(for: items)

        XCTAssertEqual(first, AgentChatTranscriptBuilder.entries(items))
        XCTAssertEqual(second, first)
        XCTAssertEqual(cache.builds, 1)
    }

    func testGivenAnEqualCopyOfTheItemsShouldReuseTheGrouping() {
        let cache = AgentChatTranscriptCache()
        _ = cache.entries(for: items)
        var copy = items
        copy.append(text("x", "x"))
        copy.removeLast()

        _ = cache.entries(for: copy)

        XCTAssertEqual(cache.builds, 1)
    }

    func testGivenStreamedTextShouldShowTheNewText() {
        let cache = AgentChatTranscriptCache()
        _ = cache.entries(for: items)
        var streamed = items
        streamed[4].body = .assistantMessage(text: "Done, and more")

        XCTAssertEqual(cache.entries(for: streamed), AgentChatTranscriptBuilder.entries(streamed))
    }

    func testGivenAStatusChangeWithoutAStructuralChangeShouldRegroup() {
        let cache = AgentChatTranscriptCache()
        var running = items
        running[1].status = .running
        XCTAssertEqual(cache.entries(for: running), AgentChatTranscriptBuilder.entries(running))

        XCTAssertEqual(cache.entries(for: items), AgentChatTranscriptBuilder.entries(items))
    }

    func testGivenAnInsertReplaceOrRemoveShouldRegroup() {
        let cache = AgentChatTranscriptCache()
        _ = cache.entries(for: items)
        var changed = items
        changed.insert(item("u0", .userMessage(text: "first")), at: 0)
        XCTAssertEqual(cache.entries(for: changed), AgentChatTranscriptBuilder.entries(changed))
        changed[3] = item("n", .notice(level: "info", text: "note"))
        XCTAssertEqual(cache.entries(for: changed), AgentChatTranscriptBuilder.entries(changed))
        changed.removeFirst(2)
        XCTAssertEqual(cache.entries(for: changed), AgentChatTranscriptBuilder.entries(changed))
    }

    func testGivenGeneratedTranscriptsShouldMatchTheUncachedBuilderAtEveryStep() {
        for seed in [1, 7, 42, 2026] as [UInt64] {
            let cache = AgentChatTranscriptCache()
            var script = TranscriptScript(seed: seed)
            for _ in 0..<300 {
                script.step()
                XCTAssertEqual(cache.entries(for: script.items), AgentChatTranscriptBuilder.entries(script.items))
            }
        }
    }
}

final class AgentChatDeliveryIndexTests: XCTestCase {
    private func delivery(_ request: String, message: String, state: String = "accepted") throws -> ConversationDelivery {
        try JSONDecoder().decode(ConversationDelivery.self, from: Data(
            #"{"request_id":"\#(request)","message_id":"\#(message)","state":"\#(state)"}"#.utf8))
    }

    func testGivenDeliveriesByRequestShouldIndexThemByMessage() throws {
        let first = try delivery("r1", message: "m1")
        let second = try delivery("r2", message: "m2", state: "failed")

        let index = AgentChatTranscriptBuilder.deliveriesByMessage(["r1": first, "r2": second])

        XCTAssertEqual(index, ["m1": first, "m2": second])
    }

    func testGivenTheSameDeliveriesOnEveryEvaluationShouldIndexOnce() throws {
        let deliveries = ["r1": try delivery("r1", message: "m1")]
        let memo = AgentChatMemo<[String: ConversationDelivery], [String: ConversationDelivery]>()
        var computed = 0
        let index = { (deliveries: [String: ConversationDelivery]) in
            memo.value(for: deliveries) {
                computed += 1
                return AgentChatTranscriptBuilder.deliveriesByMessage($0)
            }
        }

        _ = index(deliveries)
        let again = index(deliveries)

        XCTAssertEqual(computed, 1)
        XCTAssertEqual(again, AgentChatTranscriptBuilder.deliveriesByMessage(deliveries))
    }

    func testGivenChangedDeliveriesShouldReindex() throws {
        let memo = AgentChatMemo<[String: ConversationDelivery], [String: ConversationDelivery]>()
        _ = memo.value(for: ["r1": try delivery("r1", message: "m1")], AgentChatTranscriptBuilder.deliveriesByMessage)
        let changed = ["r1": try delivery("r1", message: "m1", state: "failed")]

        let index = memo.value(for: changed, AgentChatTranscriptBuilder.deliveriesByMessage)

        XCTAssertEqual(index["m1"]?.state, "failed")
    }
}

final class AgentChatTranscriptRowTests: XCTestCase {
    private let items = [
        item("u1", .userMessage(text: "fix it")), read("r1"), text("a1", "Looking"),
        item("u2", .userMessage(text: "thanks")), text("a2", "Done"),
    ]

    func testGivenRowsWithTheSameIdAndRevisionShouldBeEqualWithoutComparingContent() {
        let settled = AgentChatEntry.user(item("u", .userMessage(text: "a long message")))
        let edited = AgentChatEntry.user(item("u", .userMessage(text: "another long message")))

        XCTAssertEqual(AgentChatTranscriptRow(entry: settled, revision: 3), AgentChatTranscriptRow(entry: edited, revision: 3))
        XCTAssertNotEqual(AgentChatTranscriptRow(entry: settled, revision: 3), AgentChatTranscriptRow(entry: settled, revision: 4))
    }

    func testGivenStreamedTextShouldKeepSettledRevisionsAndAdvanceTheStreamingRow() {
        let cache = AgentChatTranscriptCache()
        let before = cache.rows(for: items)
        var streamed = items
        streamed[4].body = .assistantMessage(text: "Done, and more")

        let after = cache.rows(for: streamed)

        XCTAssertEqual(after.map(\.entry), AgentChatTranscriptBuilder.entries(streamed))
        XCTAssertEqual(Array(after.prefix(3)), Array(before.prefix(3)))
        XCTAssertNotEqual(after[3], before[3])
    }

    func testGivenGeneratedTranscriptsShouldChangeARowsRevisionExactlyWhenItsContentChanges() {
        for seed in [3, 11, 99] as [UInt64] {
            let cache = AgentChatTranscriptCache()
            var script = TranscriptScript(seed: seed)
            var previous: [String: AgentChatTranscriptRow] = [:]
            for _ in 0..<300 {
                script.step()
                let rows = cache.rows(for: script.items)
                XCTAssertEqual(rows.map(\.entry), AgentChatTranscriptBuilder.entries(script.items))
                for row in rows {
                    guard let old = previous[row.id] else { continue }
                    XCTAssertEqual(old.entry == row.entry, old.revision == row.revision, "row \(row.id), seed \(seed)")
                }
                previous = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })
            }
        }
    }
}

@MainActor
final class AgentChatTranscriptRowViewTests: XCTestCase {
    private let row = AgentChatTranscriptRow(entry: .user(item("u", .userMessage(text: "hi"))), revision: 1)

    private func view(
        row: AgentChatTranscriptRow? = nil, delivery: ConversationDelivery? = nil, turn: ConversationTurn? = nil,
        agentNames: [String: String] = [:], openFile: Bool = true
    ) -> AgentChatTranscriptRowView {
        AgentChatTranscriptRowView(
            row: row ?? self.row, delivery: delivery,
            context: AgentChatTranscriptContext(
                agentName: "Claude", projectRoot: "/repo", turn: turn, onOpenFile: openFile ? { _ in } : nil,
                agentNames: agentNames))
    }

    func testGivenAFreshContextWithNewClosuresShouldSkipTheSettledRow() {
        XCTAssertEqual(view(), view())
    }

    func testGivenAChangeTheRowDrawsShouldRedrawIt() throws {
        let delivery = try JSONDecoder().decode(ConversationDelivery.self, from: Data(
            #"{"request_id":"r","message_id":"u","state":"failed"}"#.utf8))
        let turn = try JSONDecoder().decode(ConversationTurn.self, from: Data(#"{"id":"t","status":"running"}"#.utf8))
        let subagentRow = AgentChatTranscriptRow(
            entry: .agent(id: "a1", blocks: [.subagent(item("s1", .subagent(title: "Explore", agent: "explore")), children: [], reply: nil, nested: [])]),
            revision: 1)
        let refRow = AgentChatTranscriptRow(
            entry: .agent(id: "a2", blocks: [.text(item("m1", .assistantMessage(text: "Check with ag-abcd1234")))]),
            revision: 1)

        XCTAssertNotEqual(view(), view(row: AgentChatTranscriptRow(entry: row.entry, revision: 2)))
        XCTAssertNotEqual(view(), view(delivery: delivery))
        XCTAssertNotEqual(view(row: subagentRow), view(row: subagentRow, turn: turn))
        XCTAssertNotEqual(view(row: refRow), view(row: refRow, agentNames: ["ag-abcd1234": "builder"]))
        XCTAssertNotEqual(view(), view(openFile: false))

        // Settled rows that do not draw turn or unrelated agent names must skip those changes.
        XCTAssertEqual(view(row: refRow), view(row: refRow, turn: turn))
        XCTAssertEqual(view(row: refRow), view(row: refRow, agentNames: ["ag-zzzz9999": "other"]))
    }

    func testGivenNewRewindOrForkMenusOrARunningReviewShouldRedrawTheRow() throws {
        let snapshot = try JSONDecoder().decode(ConversationSnapshot.self, from: Data(
            #"{"agent_id":"a","revision":1,"thread":{"driver":"claude"},"capabilities":{"fork":true},"items":[],"requests":[],"omitted_items":1}"#
                .utf8))
        let fork = try XCTUnwrap(AgentChatForkFromHere(item: item("u", .userMessage(text: "hi")), items: [], snapshot: snapshot))
        let plain = view()
        XCTAssertNotEqual(plain, AgentChatTranscriptRowView(row: row, delivery: nil, context: plain.context, menus: .init(fork: fork)))
        let reviewItem = item("rev-1", .userMessage(text: "review"))
        let reviewRow = AgentChatTranscriptRow(
            entry: .agent(id: "r1", blocks: [.reviewStart(reviewItem, request: "rev-1")]), revision: 1)
        let reviewPlain = view(row: reviewRow)
        var reviewing = reviewPlain.context
        reviewing.runningReviewId = "rev-1"
        XCTAssertNotEqual(reviewPlain, AgentChatTranscriptRowView(row: reviewRow, delivery: nil, context: reviewing))
        // Non-review rows must skip runningReviewId changes.
        XCTAssertEqual(plain, AgentChatTranscriptRowView(row: row, delivery: nil, context: reviewing))
    }
}

final class AgentChatNoticeGroupTests: XCTestCase {
    private func noticeItem(_ id: String, turn: String, level: String = "error", text: String, at ms: Int64) -> ConversationItem {
        ConversationItem(
            id: id, turnId: turn, status: .completed, startedAtMs: ms, endedAtMs: ms + 10,
            body: .notice(level: level, text: text))
    }

    func testGivenSingleNoticeShouldRemainIndividualNotice() {
        let entries = AgentChatTranscriptBuilder.entries([
            noticeItem("n1", turn: "t1", text: "Rate limit", at: 1_700_000_000_000)
        ])
        XCTAssertEqual(entries.count, 1)
        guard case .agent(_, let blocks) = entries[0], blocks.count == 1, case .notice(let only) = blocks[0] else {
            return XCTFail("Expected single .notice, got \(entries)")
        }
        XCTAssertEqual(only.id, "n1")
    }

    func testGivenConsecutiveEquivalentNoticesAcrossTurnsShouldCollapsePreservingOrderAndTimes() {
        let items = [
            noticeItem("n1", turn: "t1", text: "Weekly limit reached", at: 1_700_000_000_000),
            noticeItem("n2", turn: "t2", text: "Weekly limit reached", at: 1_700_000_720_000),
            noticeItem("n3", turn: "t3", text: "Weekly limit reached", at: 1_700_001_440_000),
        ]
        let entries = AgentChatTranscriptBuilder.entries(items)
        XCTAssertEqual(entries.count, 1)
        guard case .agent(_, let blocks) = entries[0], blocks.count == 1,
            case .noticeGroup(let id, let level, let text, let grouped) = blocks[0]
        else {
            return XCTFail("Expected single .noticeGroup, got \(entries)")
        }
        XCTAssertEqual(id, "n1")
        XCTAssertEqual(level, "error")
        XCTAssertEqual(text, "Weekly limit reached")
        XCTAssertEqual(grouped.map(\.id), ["n1", "n2", "n3"])
        let model = AgentChatNoticeGroup(id: id, level: level, text: text, items: grouped)
        XCTAssertEqual(model.count, 3)
        XCTAssertEqual(model.firstTimestampMs, 1_700_000_000_000)
        XCTAssertEqual(model.latestTimestampMs, 1_700_001_440_010)
        XCTAssertEqual(model.summaryLine, "Weekly limit reached · 3 occurrences")
    }

    func testGivenDifferentNoticesOrUserMessageBetweenShouldNotMergeAcrossThem() {
        let items = [
            noticeItem("n1", turn: "t1", text: "Limit A", at: 1_700_000_000_000),
            noticeItem("n2", turn: "t2", text: "Limit A", at: 1_700_000_100_000),
            ConversationItem(id: "u1", turnId: "t3", status: .completed, body: .userMessage(text: "retry")),
            noticeItem("n3", turn: "t3", text: "Limit A", at: 1_700_000_200_000),
            noticeItem("n4", turn: "t4", level: "info", text: "Limit A", at: 1_700_000_300_000),
        ]
        let entries = AgentChatTranscriptBuilder.entries(items)
        XCTAssertEqual(entries.count, 4)
        if case .agent(_, let b0) = entries[0], case .noticeGroup(_, _, _, let g0) = b0.first {
            XCTAssertEqual(g0.map(\.id), ["n1", "n2"])
        } else {
            XCTFail("Expected collapsed group before user message")
        }
        if case .user(let u) = entries[1] { XCTAssertEqual(u.id, "u1") } else { XCTFail("Expected user bubble") }
        if case .agent(_, let b2) = entries[2], case .notice(let n) = b2.first {
            XCTAssertEqual(n.id, "n3")
        } else {
            XCTFail("Expected standalone error notice after user message")
        }
        if case .agent(_, let b3) = entries[3], case .notice(let n) = b3.first {
            XCTAssertEqual(n.id, "n4")
        } else {
            XCTFail("Expected standalone info notice")
        }
    }

    func testGivenDiffChangeCountsWithoutAllocatingLinesShouldMatchFullLineParse() {
        let unified = ConversationFileChange(
            path: "a.swift", kind: "modify",
            diff: "--- a/a.swift\n+++ b/a.swift\n@@ -1,3 +1,4 @@\n context\n-old\n+new1\n+new2\n\\ No newline at end of file\n")
        let fastUnified = AgentChatDiff.counts(of: unified)
        let fullUnified = AgentChatDiff.counts(AgentChatDiff.lines(unified))
        XCTAssertEqual(fastUnified.added, fullUnified.added)
        XCTAssertEqual(fastUnified.removed, fullUnified.removed)
        XCTAssertEqual(fastUnified.added, 2)
        XCTAssertEqual(fastUnified.removed, 1)

        let hunked = ConversationFileChange(
            path: "b.swift", kind: "modify", diff: "",
            hunks: [ConversationHunk(oldStart: 1, oldLines: 2, newStart: 1, newLines: 3, lines: [" ctx", "-del", "+add1", "+add2", "\\ No newline"])])
        let fastHunked = AgentChatDiff.counts(of: hunked)
        let fullHunked = AgentChatDiff.counts(AgentChatDiff.lines(hunked))
        XCTAssertEqual(fastHunked.added, fullHunked.added)
        XCTAssertEqual(fastHunked.removed, fullHunked.removed)
    }
}

final class AgentChatVirtualTranscriptModelTests: XCTestCase {
    func testGivenLargeMultiBlockTurnShouldFlattenToOneDisplayItemPerBlock() {
        var items: [ConversationItem] = [
            ConversationItem(id: "u1", turnId: "t1", status: .completed, body: .userMessage(text: "run")),
        ]
        for i in 0..<20 {
            items.append(ConversationItem(
                id: "cmd-\(i)", turnId: "t1", status: .completed,
                body: .command(command: "echo \(i)", output: "ok", exitCode: 0)))
            items.append(ConversationItem(
                id: "msg-\(i)", turnId: "t1", status: .completed,
                body: .assistantMessage(text: "Step \(i) complete.")))
        }
        let cache = AgentChatTranscriptCache()
        let rows = cache.rows(for: items)
        XCTAssertEqual(rows.count, 2, "one user row and one 40-block agent turn row")

        let display = AgentChatDisplayItemBuilder.build(rows: rows)
        XCTAssertEqual(display.count, 41, "user bubble + 40 individual block display items")
        XCTAssertEqual(display.first?.topSpacing, AgentChatTheme.space32)
        XCTAssertEqual(display.last?.bottomSpacing, AgentChatTheme.space16)
    }

    func testGivenACompactionInProgressShouldEndWithTheCompactionRowInPlaceOfTheTypingDots() {
        let compacting = AgentChatCompacting(sinceMs: 1_000, contextUsed: 165_000)
        let display = AgentChatDisplayItemBuilder.build(
            rows: [], showsWorkingIndicator: true, compacting: compacting, agentName: "Claude")
        XCTAssertEqual(display.map(\.id), ["compacting"])
        guard case .compacting(let name, let shown) = display.last?.kind else {
            return XCTFail("Expected the compaction row")
        }
        XCTAssertEqual(name, "Claude")
        XCTAssertEqual(shown, compacting)

        let working = AgentChatDisplayItemBuilder.build(rows: [], showsWorkingIndicator: true, agentName: "Claude")
        XCTAssertEqual(working.map(\.id), ["working"], "without a compaction the typing dots stay")
    }

    func testGivenTheDisplayCacheShouldRebuildWhenACompactionStartsOrEnds() {
        let cache = AgentChatDisplayItemCache()
        XCTAssertEqual(cache.items(rows: [], showsWorkingIndicator: true).map(\.id), ["working"])
        XCTAssertEqual(
            cache.items(rows: [], showsWorkingIndicator: true, compacting: AgentChatCompacting(sinceMs: 1))
                .map(\.id), ["compacting"])
        XCTAssertEqual(cache.items(rows: [], showsWorkingIndicator: true).map(\.id), ["working"])
    }

    func testGivenHugeMarkdownReplyAndOversizedTableShouldSegmentIntoBoundedChunks() {
        var tableLines = ["| Col A | Col B |", "|---|---|"]
        for r in 1...65 { tableLines.append("| Row \(r) | Value \(r) |") }
        let hugeMarkdown = "# Summary\n\n"
            + String(repeating: "Detailed explanation paragraph with realistic text content.\n\n", count: 60)
            + tableLines.joined(separator: "\n")
            + "\n\nFinal conclusion paragraph."

        let row = AgentChatTranscriptRow(
            entry: .agent(id: "s1", blocks: [.text(ConversationItem(
                id: "m1", turnId: "t1", status: .completed, body: .assistantMessage(text: hugeMarkdown)))]),
            revision: 1)
        let display = AgentChatDisplayItemBuilder.build(rows: [row])

        XCTAssertGreaterThan(display.count, 4, "huge reply + 65-row table must split into multiple virtual cells")
        var copyFooters = 0
        var tableSlices = 0
        for item in display {
            guard case .markdownChunk(_, _, _, let segs, _, let showCopy) = item.kind else {
                return XCTFail("Expected markdownChunk")
            }
            if showCopy { copyFooters += 1 }
            for seg in segs {
                if case .standalone(.table(let headers, _, let rows)) = seg {
                    tableSlices += 1
                    XCTAssertEqual(headers, ["Col A", "Col B"], "each sliced table chunk keeps headers")
                    XCTAssertLessThanOrEqual(rows.count, AgentChatDisplayItemBuilder.maxTableRowsPerChunk)
                }
            }
        }
        XCTAssertEqual(copyFooters, 1, "only the final chunk shows the copy footer")
        XCTAssertEqual(tableSlices, 4, "65 rows / 20 per chunk = 4 table chunks")
    }

    func testGivenHeightCacheShouldKeyOnEveryGeometryInputAndCompensateScrollAboveViewport() {
        let cache = AgentChatTranscriptHeightCache()
        let item = AgentChatDisplayItem(
            id: "b:1", disclosureScopeId: "s1", revision: 1, topSpacing: 0, bottomSpacing: 0,
            kind: .compaction(ConversationItem(id: "c1", turnId: nil, status: .completed, body: .compaction(summary: nil))))

        let baseKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 0, columnWidth: 700, fontScale: 1.0, isDark: true, renderStage: 0)
        let widerKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 0, columnWidth: 500, fontScale: 1.0, isDark: true, renderStage: 0)
        let disclosedKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 1, columnWidth: 700, fontScale: 1.0, isDark: true, renderStage: 0)
        let scaledKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 0, columnWidth: 700, fontScale: 1.25, isDark: true, renderStage: 0)
        let lightKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 0, columnWidth: 700, fontScale: 1.0, isDark: false, renderStage: 0)
        let parsedKey = AgentChatRowGeometryKey(
            itemId: item.id, itemRevision: 1, disclosureRevision: 0, columnWidth: 700, fontScale: 1.0, isDark: true, renderStage: 1)

        XCTAssertEqual(Set([baseKey, widerKey, disclosedKey, scaledKey, lightKey, parsedKey]).count, 6)

        let delta1 = cache.record(measuredHeight: 120, for: item, key: baseKey, columnWidth: 700)
        XCTAssertNotNil(delta1)
        XCTAssertEqual(cache.exactHeight(for: baseKey), 120)
        XCTAssertNil(cache.record(measuredHeight: 120, for: item, key: baseKey, columnWidth: 700), "unchanged height produces nil delta")
        XCTAssertNil(cache.exactHeight(for: disclosedKey), "different disclosure revision misses exact cache")

        // Scroll compensation: above viewport while scrolled up shifts originY by delta; following or below viewport returns nil.
        XCTAssertEqual(
            AgentChatTranscriptHeightCache.compensatedOriginY(
                currentOriginY: 1000, resizedRowMaxY: 600, delta: 120, isFollowing: false),
            1120)
        XCTAssertNil(
            AgentChatTranscriptHeightCache.compensatedOriginY(
                currentOriginY: 1000, resizedRowMaxY: 1200, delta: 120, isFollowing: false))
        XCTAssertNil(
            AgentChatTranscriptHeightCache.compensatedOriginY(
                currentOriginY: 1000, resizedRowMaxY: 600, delta: 120, isFollowing: true))
    }

    @MainActor
    func testGivenDisclosureStoreShouldTrackPerScopeRevisionsAndNotifyOnlyToggledScope() {
        let store = AgentChatDisclosureStore()
        var notified: [String] = []
        store.onScopeChanged = { notified.append($0) }

        XCTAssertEqual(store.revision(for: "s1"), 0)
        XCTAssertEqual(store.revision(for: "s2"), 0)
        store.toggle("item:tool1", scopeId: "s1")

        XCTAssertTrue(store.snapshot.isOpen("item:tool1"))
        XCTAssertEqual(store.revision(for: "s1"), 1)
        XCTAssertEqual(store.revision(for: "s2"), 0)
        XCTAssertEqual(notified, ["s1"])
    }

    func testGivenApprovalDecisionStateChangesShouldInvalidateRequestRowWithoutChangingId() throws {
        let json = """
            {"id":"r1","kind":"tool","title":"Allow Bash","detail":"","status":"pending","reason":null,"item_id":null,
             "options":[{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"deny","label":"Deny","kind":"deny"}]}
            """
        let request = try JSONDecoder().decode(ConversationRequest.self, from: Data(json.utf8))
        let cache = AgentChatDisplayItemCache()

        let idle = cache.items(rows: [], requests: [request], answering: [], canAct: true)
        let answering = cache.items(rows: [], requests: [request], answering: ["r1"], canAct: true)
        let readOnly = cache.items(rows: [], requests: [request], answering: [], canAct: false)
        let recovered = cache.items(rows: [], requests: [request], answering: [], canAct: true)

        XCTAssertEqual(idle.map(\.id), ["req:r1"])
        XCTAssertEqual(answering.map(\.id), ["req:r1"])
        XCTAssertEqual(readOnly.map(\.id), ["req:r1"])
        XCTAssertNotEqual(idle[0].revision, answering[0].revision, "marking a request answering must refresh its mounted card")
        XCTAssertNotEqual(idle[0].revision, readOnly[0].revision, "changing canAct must refresh the mounted card")
        XCTAssertEqual(idle[0].revision, recovered[0].revision, "clearing answering restores the idle state")
    }

    func testGivenRedoableUndoShouldRenderUndoRowOnlyWhileCurrentAndReflectDisabledState() throws {
        let snapshot = try JSONDecoder().decode(
            ConversationSnapshot.self,
            from: Data(
                #"{"agent_id":"a1","revision":1,"thread":{"driver":"opencode"},"capabilities":{"rewind":true,"redo":true},"turn":{"id":"t1","status":"completed"},"items":[],"requests":[],"session":{}}"#.utf8))
        let undo = AgentChatUndo(count: 2, turnId: "t1")
        let cache = AgentChatDisplayItemCache()

        let active: [AgentChatDisplayItem] = cache.items(rows: [], undo: undo, rewindSnapshot: snapshot, redoDisabled: false)
        let redoing: [AgentChatDisplayItem] = cache.items(rows: [], undo: undo, rewindSnapshot: snapshot, redoDisabled: true)
        XCTAssertEqual(active.map(\.id), ["undo"])
        XCTAssertEqual(redoing.map(\.id), ["undo"])
        XCTAssertNotEqual(active[0].revision, redoing[0].revision, "toggling redoDisabled must refresh the undo row")

        var nextTurn = snapshot
        nextTurn.apply(.turnStarted(turnId: "t3"))
        let expired: [AgentChatDisplayItem] = cache.items(rows: [], undo: undo, rewindSnapshot: nextTurn, redoDisabled: false)
        XCTAssertTrue(expired.isEmpty, "undo row disappears once a new turn starts")
        XCTAssertTrue(cache.items(rows: [], undo: undo, rewindSnapshot: nil, redoDisabled: false).isEmpty)
    }
}
