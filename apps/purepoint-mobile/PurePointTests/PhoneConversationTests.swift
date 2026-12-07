import XCTest
#if os(iOS)
import SwiftUI
#endif
@testable import PurePoint

/// The iPhone's chat agent client (CHAT-5.2) against fixture bridge replies.
@MainActor
final class PhoneConversationTests: XCTestCase {
    /// Replies the bridge relays, in the daemon's own shape (README, Chat agents).
    static let snapshotFixture = #"""
    {"type":"conversation","snapshot":{
      "agent_id":"ag-chat","revision":3,
      "thread":{"driver":"claude","model":"opus"},
      "capabilities":{"streaming":true,"interrupt":true,"approvals":true,"set_model":true,"attachments":true,"steer":true,"compact":true},
      "turn":{"id":"t1","status":"completed","started_at_ms":1000,"ended_at_ms":2000},
      "items":[
        {"id":"i1","turn_id":"t1","status":"completed","type":"user_message","text":"Fix the build"},
        {"id":"i2","turn_id":"t1","status":"completed","type":"assistant_message","text":"Done."}
      ],
      "requests":[],
      "queued":[],
      "omitted_items":4
    }}
    """#
    static let updatesFixture = #"""
    {"type":"conversation_updates","agent_id":"ag-chat","revision":7,"events":[
      {"type":"turn_started","turn_id":"t2"},
      {"type":"item","item":{"id":"i3","turn_id":"t2","status":"running","type":"assistant_message","text":"Look"}},
      {"type":"text_delta","item_id":"i3","text":"ing now"},
      {"type":"request","request":{"id":"r1","turn_id":"t2","kind":"command","title":"Run cargo test?","options":[{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"deny","label":"Deny","kind":"reject_once"}],"status":"pending"}}
    ]}
    """#

    static func json(_ text: String) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }

    /// A bridge that records each request and answers from a queue of replies or errors.
    @MainActor
    final class Bridge {
        private let lock = NSLock()
        private var recordedCalls: [(op: String, fields: [String: Any])] = []
        private var replies: [String: [Result<JSONValue, Error>]] = [:]
        var calls: [(op: String, fields: [String: Any])] { lock.withLock { recordedCalls } }

        func resetCalls() { lock.withLock { recordedCalls.removeAll() } }
        func answer(_ op: String, _ reply: JSONValue) {
            lock.withLock { replies[op, default: []].append(.success(reply)) }
        }
        func fail(_ op: String, _ message: String) {
            lock.withLock { replies[op, default: []].append(.failure(AgentControlFailure(message: message))) }
        }
        func request(_ op: String, _ fields: [String: Any]) async throws -> JSONValue {
            let next: Result<JSONValue, Error>? = lock.withLock {
                recordedCalls.append((op, fields))
                guard var queue = replies[op], !queue.isEmpty else { return nil }
                let next = queue.removeFirst()
                replies[op] = queue
                return next
            }
            guard let next else {
                // Nothing changed: an empty poll at the revision asked about.
                if op == "conversation_poll" {
                    return .object([
                        "type": .string("conversation_updates"), "agent_id": .string(fields["agent_id"] as? String ?? ""),
                        "revision": .number(Double(fields["after_revision"] as? Int ?? 0)), "events": .array([]),
                    ])
                }
                if op == "conversation_send" {
                    return .object(["type": .string("conversation_sent"),
                                    "agent_id": .string(fields["agent_id"] as? String ?? "")])
                }
                if op == "conversation_steer_tracked" || op == "conversation_submit_steered" {
                    return .object([
                        "type": .string("conversation_receipt"), "agent_id": .string(fields["agent_id"] as? String ?? ""),
                        "delivery": .object([
                            "request_id": .string(fields["request_id"] as? String ?? "req"),
                            "message_id": .string(fields["queued_id"] as? String ?? "message"),
                            "turn_id": .string("reserved"), "state": .string("queued"),
                            "steer_outcome": .string("queued_for_next_turn"),
                        ]),
                    ])
                }
                return .object(["type": .string("ok")])
            }
            return try next.get()
        }
        func ops() -> [String] { calls.map(\.op) }
    }

    let scope = AgentScope(host: "host", machine: "studio", agent: "ag-chat")

    func conversation(_ bridge: Bridge, access: PhoneConversationAccess = .act, draft: String = "") -> PhoneConversation {
        PhoneConversation(
            scope: scope, access: access, draft: draft, request: { try await bridge.request($0, $1) },
            sleep: { _ in try await Task.sleep(nanoseconds: 60_000_000_000) })
    }

    /// Lets the tasks the client started run to their next suspension.
    func settle() async {
        for _ in 0..<20 { await Task.yield() }
    }

    #if os(iOS)
    func testGivenASwiftFenceShouldHighlightTheWholeNestedCommentWithTreeSitter() throws {
        let comment = "/* outer /* inner */ outer */"
        let code = comment + "\nlet answer = 42"
        let highlighted = try XCTUnwrap(ChatCodeHighlighter.treeSitter.highlight(code, "swift"))
        XCTAssertTrue(highlighted.runs.contains { run in
            run.foregroundColor != nil && String(highlighted[run.range].characters) == comment
        })
    }
    #endif

    // MARK: - Rules

    func testGivenTheGrantShouldMapViewToReadAndControlToActAndOffToNothing() {
        XCTAssertEqual(PhoneConversationAccess(.control), .act)
        XCTAssertEqual(PhoneConversationAccess(.view), .read)
        XCTAssertEqual(PhoneConversationAccess(.off), .off)
    }

    func testGivenAWorkingOrWaitingAgentShouldPollEverySecondAndOtherwiseEveryThreeSeconds() throws {
        guard case .snapshot(var snapshot) = try PhoneConversationRules.reply(Self.json(Self.snapshotFixture)) else {
            return XCTFail("expected a snapshot")
        }
        XCTAssertEqual(PhoneConversationRules.pollNanoseconds(snapshot), 3_000_000_000)
        XCTAssertEqual(PhoneConversationRules.pollNanoseconds(nil), 1_000_000_000)
        snapshot.apply(.turnStarted(turnId: "t2"))
        XCTAssertEqual(PhoneConversationRules.pollNanoseconds(snapshot), 1_000_000_000)
        guard case .updates(_, _, let events) = try PhoneConversationRules.reply(Self.json(Self.updatesFixture)),
            case .request(let request)? = events.last
        else { return XCTFail("expected a request event") }
        snapshot.apply(.turnEnded(turnId: "t2", status: "completed", error: nil, failure: nil, retryAtMs: nil))
        snapshot.requests = [request]
        XCTAssertEqual(PhoneConversationRules.pollNanoseconds(snapshot), 1_000_000_000)
    }

    func testGivenUpdatesShouldFoldThemWithTheSharedReducerAndTakeTheReplyRevision() throws {
        let held = PhoneConversationRules.fold(nil, try PhoneConversationRules.reply(Self.json(Self.snapshotFixture)), agentId: "ag-chat")
        let next = PhoneConversationRules.fold(
            held, try PhoneConversationRules.reply(Self.json(Self.updatesFixture)), agentId: "ag-chat")
        XCTAssertEqual(next?.revision, 7)
        XCTAssertEqual(next?.items.map(\.id), ["i1", "i2", "i3"])
        XCTAssertEqual(next?.items.last?.body, .assistantMessage(text: "Looking now"))
        XCTAssertEqual(next?.requests.map(\.id), ["r1"])
        XCTAssertEqual(next?.isRunning, true)
        XCTAssertEqual(next?.omittedItems, 4)
    }

    func testGivenChangesForAnotherAgentOrWithoutAHeldSnapshotShouldNotInventState() throws {
        let updates = try PhoneConversationRules.reply(Self.json(Self.updatesFixture))
        XCTAssertNil(PhoneConversationRules.fold(nil, updates, agentId: "ag-chat"))
        let held = PhoneConversationRules.fold(nil, try PhoneConversationRules.reply(Self.json(Self.snapshotFixture)), agentId: "ag-chat")
        XCTAssertEqual(PhoneConversationRules.fold(held, updates, agentId: "ag-other"), held)
        XCTAssertThrowsError(try PhoneConversationRules.reply(Self.json(#"{"type":"ok"}"#)))
    }

    func testGivenASendShouldCarryAttachmentsAsPathAndMimeAndMentionsOnlyWhenPresent() throws {
        let plain = try PhoneConversationRules.sendFields(text: "hi", attachments: [], mentions: [])
        XCTAssertEqual(plain.keys.sorted(), ["text"])
        let full = try PhoneConversationRules.sendFields(
            text: "Look at @src/main.rs",
            attachments: [ConversationAttachment(path: "/u/.pu/attachments/a/shot.png", mime: "image/png", name: "shot.png")],
            mentions: [ConversationMention(path: "src/main.rs")])
        let attachments = try XCTUnwrap(full["attachments"] as? [[String: String]])
        XCTAssertEqual(attachments, [["path": "/u/.pu/attachments/a/shot.png", "mime": "image/png"]])
        XCTAssertEqual(full["mentions"] as? [[String: String]], [["path": "src/main.rs"]])
        XCTAssertEqual(PhoneConversationRules.mime(forName: "Shot.PNG"), "image/png")
        XCTAssertEqual(PhoneConversationRules.mime(forName: "photo.jpeg"), "image/jpeg")
        XCTAssertEqual(PhoneConversationRules.mime(forName: "notes"), "application/octet-stream")
    }

    // MARK: - Client

    func testGivenTheScreenOpensShouldGetThenPollWithTheHeldRevisionOnTheAgentsMachine() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        bridge.answer("conversation_poll", try Self.json(Self.updatesFixture))
        let conversation = conversation(bridge)
        await conversation.pollOnce()
        XCTAssertEqual(conversation.snapshot?.revision, 3)
        await conversation.pollOnce()
        XCTAssertEqual(bridge.ops(), ["conversation_get", "conversation_poll"])
        XCTAssertEqual(bridge.calls[0].fields["machine"] as? String, "studio")
        XCTAssertEqual(bridge.calls[0].fields["agent_id"] as? String, "ag-chat")
        XCTAssertNil(bridge.calls[0].fields["after_revision"])
        XCTAssertEqual(bridge.calls[1].fields["after_revision"] as? Int, 3)
        XCTAssertEqual(conversation.snapshot?.revision, 7)
        XCTAssertEqual(conversation.requests.map(\.id), ["r1"])
    }

    func testGivenStartShouldPollOnceAndStopInTheBackgroundAndResumeInTheForeground() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let conversation = conversation(bridge)
        conversation.start()
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get"])
        conversation.setForeground(false)
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get"])
        conversation.setForeground(true)
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get", "conversation_poll"])
        conversation.stop()
        conversation.refresh()
        await settle()
        XCTAssertEqual(bridge.ops().count, 2)
    }

    func testGivenAProjectedQueueShouldKeepTheCountAndUseItsOriginalActionIDs() async throws {
        let bridge = Bridge()
        let projected = Self.snapshotFixture.replacingOccurrences(
            of: #""queued":[]"#,
            with: #""queued_total":64,"queued":[{"id":"original-id","text":"preview…","state":"held"}]"#)
        let reply = try Self.json(projected)
        let conversation = conversation(bridge, access: .read)
        bridge.answer("conversation_get", reply)
        await conversation.pollOnce()
        XCTAssertEqual(conversation.snapshot?.queueCount, 64)
        XCTAssertEqual(conversation.snapshot?.queued.map(\.id), ["original-id"])
        conversation.sendNow(queuedId: "original-id")
        conversation.unqueue(queuedId: "original-id")
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get"])

        conversation.setAccess(.act)
        let queuedId = try XCTUnwrap(conversation.snapshot?.queued.first?.id)
        bridge.answer("conversation_unqueue", try Self.json(#"{"type":"ok"}"#))
        conversation.sendNow(queuedId: queuedId)
        conversation.unqueue(queuedId: queuedId)
        let expectedActions = ["conversation_steer_tracked", "conversation_unqueue"]
        let deadline = ContinuousClock.now + .seconds(5)
        while !Set(expectedActions).isSubset(of: bridge.ops()), ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        let calls = bridge.calls
        for op in expectedActions {
            XCTAssertEqual(calls.first { $0.op == op }?.fields["queued_id"] as? String, "original-id")
        }
    }

    func testSteeringRespectsTheGrantAndReconcilesTheOriginalDraftAfterBootstrap() async throws {
        let bridge = Bridge()
        let chat = conversation(bridge, access: .read)
        let readOnly = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "active")
        XCTAssertFalse(readOnly)
        XCTAssertTrue(bridge.calls.isEmpty)

        chat.setAccess(.act)
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        await chat.pollOnce()
        XCTAssertNil(chat.snapshot?.thread.nativeSessionId)
        bridge.fail("conversation_submit_steered", "Connection lost")
        let lost = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "active")
        XCTAssertFalse(lost)
        let bootstrapped = Self.snapshotFixture
            .replacingOccurrences(of: #""driver":"claude""#, with: #""driver":"claude","native_session_id":"native-A""#)
            .replacingOccurrences(of: #""revision":3"#, with: #""revision":4"#)
        bridge.answer("conversation_poll", try Self.json(bootstrapped))
        await chat.pollOnce()
        XCTAssertEqual(chat.snapshot?.thread.nativeSessionId, "native-A")
        let retried = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "newer")
        XCTAssertTrue(retried)
        let attempts = bridge.calls.filter { $0.op == "conversation_submit_steered" }
        XCTAssertEqual(attempts.count, 2)
        XCTAssertNotNil(attempts.first?.fields["request_id"] as? String)
        XCTAssertEqual(attempts.first?.fields["request_id"] as? String, attempts.last?.fields["request_id"] as? String)
        XCTAssertEqual(attempts.map { $0.fields["expected_session_id"] as? String }, ["", ""])
        XCTAssertEqual(attempts.last?.fields["expected_turn_id"] as? String, "active")
        XCTAssertEqual(chat.steeringFeedback, "Queued for next turn")
    }

    func testGivenPendingSteeringShouldClearComposerFeedbackOnJoinedDelivery() async throws {
        let bridge = Bridge()
        let chat = conversation(bridge)
        let pending = #"{"request_id":"req","message_id":"q1","turn_id":"reserved","state":"starting","steer_outcome":"pending"}"#
        let joined = #"{"request_id":"req","message_id":"q1","turn_id":"reserved","accepted_turn_id":"t1","state":"accepted","steer_outcome":"joined_running_turn"}"#
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        await chat.pollOnce()
        bridge.answer("conversation_steer_tracked", try Self.json(
            #"{"type":"conversation_receipt","agent_id":"ag-chat","delivery":\#(pending)}"#))
        chat.sendNow(queuedId: "q1")
        await settle()
        XCTAssertEqual(chat.steeringFeedback, "Awaiting steering acknowledgement")

        bridge.answer("conversation_poll", try Self.json(#"""
        {"type":"conversation_updates","agent_id":"ag-chat","revision":4,"events":[
          {"type":"item","item":{"id":"q1","turn_id":"t1","status":"completed","type":"user_message","text":"Follow up"}},
          {"type":"delivery","delivery":\#(joined)}
        ]}
        """#))
        await chat.pollOnce()
        XCTAssertNil(chat.steeringFeedback)
        XCTAssertEqual(chat.snapshot?.items.last?.id, "q1")
        let delivery = try XCTUnwrap(chat.snapshot?.deliveries["req"])
        XCTAssertNil(delivery.label)
        XCTAssertEqual(delivery.effectiveTurnId, "t1")
    }

    func testGivenEachControlShouldSendTheRelayOpByNameAndPollAtOnceAfterIt() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        bridge.answer("conversation_send", try Self.json(#"{"type":"conversation_sent","agent_id":"ag-chat","turn_id":"t1"}"#))
        let conversation = conversation(bridge)
        await conversation.pollOnce()
        conversation.start()
        await settle()
        let request = try XCTUnwrap(
            try PhoneConversationRules.reply(Self.json(Self.updatesFixture)).requestForTest)
        let actions: [(String, () async -> Void)] = [
            ("conversation_interrupt", { conversation.interrupt() }),
            ("conversation_respond", { conversation.respond(to: request, decision: ConversationDecision(optionId: "allow")) }),
            ("conversation_set_model", { conversation.setModel("sonnet") }),
            ("conversation_set_mode", { _ = await conversation.setMode("plan") }),
            ("conversation_steer_tracked", { conversation.sendNow(queuedId: "q1") }),
            ("conversation_unqueue", { conversation.unqueue(queuedId: "q1") }),
            ("conversation_compact", { conversation.compact() }),
            ("conversation_retry", { conversation.retry() }),
            ("conversation_send", {
                let accepted = await conversation.send(text: " Ship it ", attachments: [], mentions: [])
                XCTAssertTrue(accepted)
            }),
        ]
        for (op, act) in actions {
            bridge.resetCalls()
            await act()
            await settle()
            XCTAssertEqual(bridge.ops().first, op)
            XCTAssertEqual(bridge.ops().dropFirst().first, "conversation_poll", "\(op) polls at once")
            XCTAssertEqual(bridge.calls[0].fields["machine"] as? String, "studio")
            XCTAssertEqual(bridge.calls[0].fields["agent_id"] as? String, "ag-chat")
        }
        bridge.resetCalls()
        conversation.setModel("opus")
        await settle()
        XCTAssertEqual(bridge.calls[0].fields["model"] as? String, "opus")
        conversation.sendNow(queuedId: "q9")
        await settle()
        XCTAssertEqual(bridge.calls.first { $0.op == "conversation_steer_tracked" }?.fields["queued_id"] as? String, "q9")
        conversation.respond(to: request, decision: ConversationDecision(optionId: "deny"))
        await settle()
        let decision = bridge.calls.first { $0.op == "conversation_respond" }?.fields["decision"] as? [String: Any]
        XCTAssertEqual(decision?["option_id"] as? String, "deny")
        XCTAssertEqual(bridge.calls.first { $0.op == "conversation_respond" }?.fields["request_id"] as? String, "r1")
        conversation.stop()
    }

    func testGivenAFailedSendShouldKeepTheTextAndErrorAcrossPolls() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let conversation = conversation(bridge, draft: "Ship it")
        await conversation.pollOnce()
        bridge.fail("conversation_send", "Agent is not running")
        let accepted = await conversation.send(text: conversation.draft, attachments: [], mentions: [])
        XCTAssertFalse(accepted)
        XCTAssertEqual(conversation.draft, "Ship it")
        XCTAssertEqual(conversation.error, "Agent is not running")
        await conversation.pollOnce()
        XCTAssertEqual(conversation.error, "Agent is not running")
        conversation.compact()
        await settle()
        XCTAssertNil(conversation.error)
    }

    func testGivenTurnEventsInOnePollShouldKeepTheirDistinctDaemonTimes() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        bridge.answer("conversation_poll", try Self.json(#"""
        {"type":"conversation_updates","agent_id":"ag-chat","revision":6,"events":[
          {"type":"turn_started","turn_id":"t2","started_at_ms":3000},
          {"type":"item","item":{"id":"i3","turn_id":"t2","status":"running","type":"reasoning","text":"Think","started_at_ms":3100}},
          {"type":"turn_ended","turn_id":"t2","status":"completed","ended_at_ms":5500}
        ]}
        """#))
        let conversation = conversation(bridge)
        await conversation.pollOnce()
        await conversation.pollOnce()
        XCTAssertEqual(conversation.snapshot?.turn?.startedAtMs, 3000)
        XCTAssertEqual(conversation.snapshot?.turn?.endedAtMs, 5500)
        XCTAssertEqual(conversation.items.last?.endedAtMs, 5500)
    }

    func testGivenFailedSendShouldReportFailureSoTheDraftKeepsImagesAndMentions() async throws {
        let bridge = Bridge()
        bridge.fail("conversation_send", "Disconnected")
        let phone = conversation(bridge, draft: "Look at @README.md")
        let attachment = ConversationAttachment(path: "/uploads/shot.png", mime: "image/png", name: "shot.png")
        let mention = ConversationMention(path: "README.md")
        let sent = await phone.send(text: phone.draft, attachments: [attachment], mentions: [mention])
        XCTAssertFalse(sent)
        XCTAssertEqual(phone.draft, "Look at @README.md")
        let retried = await phone.send(text: phone.draft, attachments: [attachment], mentions: [mention])
        XCTAssertTrue(retried)
        let payloads = bridge.calls.filter { $0.op == "conversation_send" }.map(\.fields)
        XCTAssertEqual(payloads.map { $0["expected_session_id"] as? String }, ["", ""])
        XCTAssertEqual(payloads.map { $0["attachments"] as? [[String: String]] }, [
            [["path": attachment.path, "mime": attachment.mime]], [["path": attachment.path, "mime": attachment.mime]],
        ])
        XCTAssertEqual(payloads.map { $0["mentions"] as? [[String: String]] }, [
            [["path": mention.path]], [["path": mention.path]],
        ])
    }

    func testGivenOlderHistoryShouldPrependItAndKeepTheLiveRevisionAndTurn() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let phone = conversation(bridge, access: .read)
        await phone.pollOnce()
        bridge.answer("conversation_get", try Self.json(#"""
        {"type":"conversation","snapshot":{"agent_id":"ag-chat","revision":2,"thread":{"driver":"claude"},"capabilities":{},"items":[
          {"id":"older","status":"completed","type":"user_message","text":"Earlier"}],"requests":[],"omitted_items":0}}
        """#))
        await phone.loadOlder(before: "i1")
        XCTAssertEqual(bridge.calls.last?.fields["before_item_id"] as? String, "i1")
        XCTAssertEqual(phone.items.map(\.id), ["older", "i1", "i2"])
        XCTAssertEqual(phone.snapshot?.revision, 3)
        XCTAssertEqual(phone.snapshot?.turn?.id, "t1")
        await phone.loadOlder(before: "i1")
        XCTAssertEqual(bridge.ops().count, 2)
    }

    func testGivenAnImageInTheTranscriptShouldReadItsBytesInOrder() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_attachment_read", try Self.json(#"{"type":"conversation_attachment_data","data_base64":"AQI=","done":false}"#))
        bridge.answer("conversation_attachment_read", try Self.json(#"{"type":"conversation_attachment_data","data_base64":"Aw==","done":true}"#))
        let phone = conversation(bridge, access: .read)
        let data = await phone.fetchAttachment(itemId: "image", index: 0)
        XCTAssertEqual(data, Data([1, 2, 3]))
        XCTAssertEqual(bridge.calls.map { $0.fields["offset"] as? Int }, [0, 2])
    }

    /// CX-D: Review… on iPhone asks the daemon through the bridge (`conversation_review_sources`
    /// with machine and agent, Control only) and offers what it lists.
    func testGivenReviewShouldAskTheDaemonForItsSourcesOnlyWithControl() async throws {
        let bridge = Bridge()
        let phone = conversation(bridge, access: .read)
        let blocked = await phone.reviewSource()
        XCTAssertNil(blocked)
        XCTAssertEqual(bridge.ops(), [], "View only asks nothing")
        phone.setAccess(.act)
        bridge.answer("conversation_review_sources", try Self.json(#"""
        {"type":"conversation_review_sources","agent_id":"ag-chat","sources":{"uncommitted":{"files":2,"added":10,"removed":3},
         "base_branch":"main","branches":["main","origin/main"],
         "commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}
        """#))
        let found = await phone.reviewSource()
        let source = try XCTUnwrap(found)
        XCTAssertEqual(bridge.ops(), ["conversation_review_sources"])
        XCTAssertEqual(bridge.calls.last?.fields["machine"] as? String, "studio")
        XCTAssertEqual(bridge.calls.last?.fields["agent_id"] as? String, "ag-chat")
        XCTAssertEqual(source.recordedBase, "main")
        XCTAssertEqual(source.branches, ["main", "origin/main"])
        XCTAssertEqual(source.commits.map(\.shortSha), ["fb71e83"])
        XCTAssertEqual(source.uncommitted, .init(files: 2, added: 10, removed: 3))
        // A daemon before protocol 20: the bridge refuses, and Review… offers Uncommitted and Custom.
        bridge.fail("conversation_review_sources", "This machine's daemon is too old for review sources.")
        let refused = await phone.reviewSource()
        XCTAssertNil(refused)
    }

    func testGivenHealthOnOpenShouldOfferSignInOnlyWithControl() async throws {
        let bridge = Bridge()
        let frame = Self.snapshotFixture.replacingOccurrences(of: #"{"type":"conversation","#,
            with: #"{"type":"conversation","signed_in":false,"can_sign_in":true,"#)
        bridge.answer("conversation_get", try Self.json(frame))
        let phone = conversation(bridge, access: .read)
        await phone.pollOnce()
        XCTAssertEqual(phone.signedIn, false)
        XCTAssertFalse(phone.canSignIn)
        let blocked = await phone.signIn()
        XCTAssertNil(blocked)
        phone.setAccess(.act)
        XCTAssertTrue(phone.canSignIn)
        bridge.answer("conversation_sign_in", try Self.json(#"{"agent_id":"ag-login"}"#))
        let launched = await phone.signIn()
        XCTAssertEqual(launched, "ag-login")
    }

    func testGivenSavedPromptsShouldLoadThemOnlyWithControl() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_templates", try Self.json(#"""
        {"type":"conversation_templates","prompts":[{"name":"review","description":"Review changes","body":"Review this diff","file":"review.md"}]}
        """#))
        let phone = conversation(bridge, access: .read)
        let blocked = await phone.listSavedPrompts()
        XCTAssertTrue(blocked.isEmpty)
        phone.setAccess(.act)
        let prompts = await phone.listSavedPrompts()
        XCTAssertEqual(prompts.map(\.body), ["Review this diff"])
        XCTAssertEqual(bridge.ops(), ["conversation_templates"])
    }

    func testGivenViewOnlyShouldReadButSendNoActionAndRefuseUploads() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let conversation = conversation(bridge, access: .read, draft: "Hello")
        XCTAssertFalse(conversation.canAct)
        await conversation.pollOnce()
        XCTAssertEqual(conversation.snapshot?.revision, 3)
        let accepted = await conversation.send(text: "Hello", attachments: [], mentions: [])
        XCTAssertFalse(accepted)
        conversation.interrupt()
        conversation.setModel("x")
        conversation.compact()
        conversation.retry()
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get"])
        XCTAssertEqual(conversation.draft, "Hello")
        do {
            _ = try await conversation.upload(name: "a.png", mime: "image/png", data: Data([1]))
            XCTFail("a View only phone must not upload")
        } catch {}
        XCTAssertEqual(bridge.ops(), ["conversation_get"])
    }

    func testGivenRevokedAccessShouldStopPollingAndDropTheTranscript() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let conversation = conversation(bridge)
        conversation.start()
        await settle()
        XCTAssertNotNil(conversation.snapshot)
        conversation.setAccess(.off)
        XCTAssertNil(conversation.snapshot)
        conversation.refresh()
        await settle()
        XCTAssertEqual(bridge.ops(), ["conversation_get"])
        let files = await conversation.listFiles()
        XCTAssertTrue(files.isEmpty)
    }

    func testGivenADowngradeBeforeDispatchShouldKeepTheDraftAndSkipTheAction() async {
        let bridge = Bridge()
        let conversation = conversation(bridge, draft: "Ship it")
        let submission = Task { await conversation.send(text: "Ship it", attachments: [], mentions: []) }
        conversation.setAccess(.read)

        let accepted = await submission.value

        XCTAssertFalse(accepted)
        XCTAssertTrue(bridge.ops().isEmpty)
        XCTAssertEqual(conversation.draft, "Ship it")
    }

    func testGivenAPollThatOutlivesARestartShouldNotOverwriteNewerState() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        let conversation = conversation(bridge)
        conversation.setAccess(.off)
        await conversation.pollOnce(token: -1)
        XCTAssertNil(conversation.snapshot)
    }

    func testGivenAnUploadShouldSendChunksToTheAgentsMachineAndReturnThePathToSend() async throws {
        let bridge = Bridge()
        let data = Data(repeating: 7, count: AgentAttachment.chunkBytes + 10)
        bridge.answer("conversation_attach", try Self.json(#"{"received":131072}"#))
        bridge.answer("conversation_attach", try Self.json(#"{"received":131082,"path":"/u/.pu/attachments/x/shot.png"}"#))
        let conversation = conversation(bridge)
        let attachment = try await conversation.upload(name: "shot.png", mime: "image/png", data: data)
        XCTAssertEqual(attachment, ConversationAttachment(path: "/u/.pu/attachments/x/shot.png", mime: "image/png", name: "shot.png"))
        XCTAssertEqual(bridge.ops(), ["conversation_attach", "conversation_attach"])
        XCTAssertEqual(bridge.calls.map { $0.fields["offset"] as? Int }, [0, AgentAttachment.chunkBytes])
        XCTAssertEqual(bridge.calls.map { $0.fields["done"] as? Bool }, [false, true])
        XCTAssertEqual(bridge.calls[0].fields["agentId"] as? String, "ag-chat")
        XCTAssertEqual(bridge.calls[0].fields["machine"] as? String, "studio")
        XCTAssertEqual(Set(bridge.calls.map { $0.fields["uploadId"] as? String }).count, 1)
        do {
            _ = try await conversation.upload(name: "big.mov", mime: "video/quicktime", data: Data(count: AgentAttachment.maxBytes + 1))
            XCTFail("oversized uploads are refused before sending")
        } catch {}
        XCTAssertEqual(bridge.ops().count, 2)
    }

    func testGivenTheBridgeFileIndexShouldListFilesOnceAndHideTheMenuWhenTheBridgeHasNone() async throws {
        let bridge = Bridge()
        bridge.answer(
            "conversation_files",
            try Self.json(#"{"type":"conversation_files","root":"/w","files":["src/main.rs","README.md"],"truncated":false}"#))
        let conversation = conversation(bridge)
        let files = await conversation.listFiles()
        XCTAssertEqual(files.map(\.relativePath), ["src/main.rs", "README.md"])
        XCTAssertEqual(files.first?.name, "main.rs")
        XCTAssertEqual(files.first?.directory, "src")
        XCTAssertEqual(files.last?.directory, "")
        _ = await conversation.listFiles()
        XCTAssertEqual(bridge.ops(), ["conversation_files"])
        XCTAssertEqual(bridge.calls[0].fields["agent_id"] as? String, "ag-chat")

        let older = Bridge()
        older.fail("conversation_files", "Unsupported terminal operation")
        let legacy = self.conversation(older)
        let none = await legacy.listFiles()
        XCTAssertTrue(none.isEmpty)
        let prompts = await legacy.listSavedPrompts()
        XCTAssertTrue(prompts.isEmpty)
    }

    func testGivenAnAnsweredRequestShouldStopShowingItAsBeingAnswered() async throws {
        let bridge = Bridge()
        bridge.answer("conversation_get", try Self.json(Self.snapshotFixture))
        bridge.answer("conversation_poll", try Self.json(Self.updatesFixture))
        let conversation = conversation(bridge)
        await conversation.pollOnce()
        await conversation.pollOnce()
        let request = try XCTUnwrap(conversation.requests.first)
        conversation.respond(to: request, decision: ConversationDecision(optionId: "allow"))
        XCTAssertEqual(conversation.answering, ["r1"])
        await settle()
        XCTAssertEqual(conversation.answering, ["r1"], "still pending on the agent")
        bridge.answer("conversation_poll", try Self.json(#"""
        {"type":"conversation_updates","agent_id":"ag-chat","revision":9,"events":[
          {"type":"request","request":{"id":"r1","kind":"command","title":"Run cargo test?","options":[],"status":"resolved"}}
        ]}
        """#))
        await conversation.pollOnce()
        XCTAssertEqual(conversation.answering, [])
        XCTAssertTrue(conversation.requests.isEmpty)
    }

    func testGivenTheAgentListShouldOpenChatAgentsAsConversationsAndOthersAsTerminals() throws {
        let decode = { (json: String) in try JSONDecoder().decode(ControlledAgent.self, from: Data(json.utf8)) }
        let base = #""id":"a","name":"A","agentType":"claude","state":"running","screenAware":false"#
        XCTAssertTrue(try decode("{\(base),\"mode\":\"chat\"}").isChat)
        XCTAssertFalse(try decode("{\(base),\"mode\":\"terminal\"}").isChat)
        XCTAssertFalse(try decode("{\(base)}").isChat, "an older bridge lists terminals only")
    }
}

extension PhoneConversationRules.Reply {
    /// The first pending request an updates fixture carries.
    var requestForTest: ConversationRequest? {
        guard case .updates(_, _, let events) = self else { return nil }
        for case .request(let request) in events { return request }
        return nil
    }
}
