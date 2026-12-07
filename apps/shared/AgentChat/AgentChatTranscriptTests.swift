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

        XCTAssertNotEqual(view(), view(row: AgentChatTranscriptRow(entry: row.entry, revision: 2)))
        XCTAssertNotEqual(view(), view(delivery: delivery))
        XCTAssertNotEqual(view(), view(turn: turn))
        XCTAssertNotEqual(view(), view(agentNames: ["ag-1": "builder"]))
        XCTAssertNotEqual(view(), view(openFile: false))
    }
}
