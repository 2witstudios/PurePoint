import XCTest
#if os(iOS)
import SwiftUI
#endif
@testable import PurePoint

/// The iPhone's chat agent client (CHAT-5.2) against a machine's daemon answering from a script.
@MainActor
final class PhoneConversationTests: XCTestCase {
    static let snapshot = #"""
    {"agent_id":"ag-chat","revision":3,
      "thread":{"driver":"claude","model":"opus"},
      "capabilities":{"streaming":true,"interrupt":true,"approvals":true,"set_model":true,"attachments":true,"steer":true,"compact":true},
      "turn":{"id":"t1","status":"completed","started_at_ms":1000,"ended_at_ms":2000},
      "items":[
        {"id":"i1","turn_id":"t1","status":"completed","type":"user_message","text":"Fix the build"},
        {"id":"i2","turn_id":"t1","status":"completed","type":"assistant_message","text":"Done."}
      ],
      "requests":[],
      "queued":[],
      "omitted_items":4}
    """#
    static let events = [
        #"{"type":"turn_started","turn_id":"t2"}"#,
        #"{"type":"item","item":{"id":"i3","turn_id":"t2","status":"running","type":"assistant_message","text":"Look"}}"#,
        #"{"type":"text_delta","item_id":"i3","text":"ing now"}"#,
        #"{"type":"request","request":{"id":"r1","turn_id":"t2","kind":"command","title":"Run cargo test?","options":[{"id":"allow","label":"Allow","kind":"allow_once"},{"id":"deny","label":"Deny","kind":"reject_once"}],"status":"pending"}}"#,
    ]
    static let subscribe = "conversation_subscribe"

    static func subscribed(_ snapshot: String = snapshot) -> String { #"{"type":"conversation_subscribed","snapshot":\#(snapshot)}"# }
    static func health(signedIn: Bool) -> String {
        #"{"type":"agent_health_report","agents":[{"agent":"claude","installed":true,"signed_in":\#(signedIn),"chat":"supported"}]}"#
    }

    /// A machine whose chat answers with `snapshot` and takes whatever it is sent.
    func machine(_ snapshot: String = snapshot) -> ScriptedMachine {
        let machine = ScriptedMachine()
        machine.always(Self.subscribe, Self.subscribed(snapshot))
        machine.always("agent_health", Self.health(signedIn: true))
        for kind in ["conversation_submit", "conversation_submit_steered", "conversation_steer_tracked"] {
            machine.always(kind) { request in
                [["type": "conversation_receipt", "agent_id": "ag-chat", "delivery": [
                    "request_id": request["request_id"] ?? "req", "message_id": request["queued_id"] ?? "message",
                    "turn_id": "reserved", "state": "queued", "steer_outcome": "queued_for_next_turn",
                ]]]
            }
        }
        for kind in ["interrupt", "respond", "set_model", "set_mode", "unqueue", "compact", "retry"] {
            machine.always("conversation_" + kind, #"{"type":"ok"}"#)
        }
        return machine
    }

    let scope = AgentScope(host: "host", machine: "studio", agent: "ag-chat")

    func conversation(_ machine: ScriptedMachine, access: PhoneConversationAccess = .act, draft: String = "", replyLimit: Double = 35) -> PhoneConversation {
        let agent = ControlledAgent(
            id: "ag-chat", name: "Chat", agentType: "claude", state: "running", projectRoot: "/w", worktreeId: nil, screenAware: false,
            phase: nil, idleSeconds: nil, startedAt: nil, mode: "chat", cwd: "/w/src")
        return PhoneConversation(
            scope: scope, agent: agent, access: access, draft: draft, client: machine.daemon.client("studio"), replyLimit: replyLimit)
    }

    /// A conversation on screen with its first snapshot, and nothing asked since.
    func open(_ machine: ScriptedMachine, access: PhoneConversationAccess = .act, draft: String = "") async throws -> PhoneConversation {
        let conversation = conversation(machine, access: access, draft: draft)
        conversation.start()
        addTeardownBlock { @MainActor in conversation.stop() }
        try await until("the first snapshot") { conversation.snapshot != nil && conversation.signedIn != nil }
        machine.forget()
        return conversation
    }

    func push(_ machine: ScriptedMachine, _ events: [String], revision: Int) {
        for (index, event) in events.enumerated() {
            machine.push(Self.subscribe, #"""
                {"type":"conversation_update","agent_id":"ag-chat","revision":\#(revision - events.count + index + 1),"event":\#(event)}
                """#)
        }
    }

    func until(_ what: String, _ condition: @escaping () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Waited for \(what)") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    /// Long enough for anything already under way to have been sent.
    func settle() async throws { try await Task.sleep(for: .milliseconds(80)) }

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

    func testGivenAFileNameShouldTellTheDaemonItsMediaType() {
        XCTAssertEqual(PhoneConversationRules.mime(forName: "Shot.PNG"), "image/png")
        XCTAssertEqual(PhoneConversationRules.mime(forName: "photo.jpeg"), "image/jpeg")
        XCTAssertEqual(PhoneConversationRules.mime(forName: "notes"), "application/octet-stream")
    }

    func testGivenAFolderListingShouldIndexItsFilesByPathAndSkipNoise() {
        func entry(_ path: String, folder: Bool = false) -> FsEntryPayload {
            FsEntryPayload(
                name: String(path.split(whereSeparator: { "/\\".contains($0) }).last ?? ""), path: path, isDir: folder, isSymlink: false,
                size: 1, modifiedMs: 0, ignored: false)
        }
        let unix = [entry("/w/src", folder: true), entry("/w/src/main.rs"), entry("/w/node_modules/x.js"), entry("/w/.git/HEAD"), entry("/other/a")]
        XCTAssertEqual(PhoneConversationRules.files(unix, under: "/w").map(\.relativePath), ["src/main.rs"])
        XCTAssertEqual(PhoneConversationRules.files([entry("C:\\w\\src\\main.rs")], under: "C:\\w").map(\.relativePath), ["src/main.rs"])
        XCTAssertEqual(PhoneConversationRules.files([entry("/w/a\\b")], under: "/w").map(\.relativePath), ["a\\b"], "a POSIX name may hold a backslash")
    }

    // MARK: - Following

    func testGivenTheScreenOpensShouldFollowTheNewestItemsAndFoldEachChange() async throws {
        let machine = machine()
        let conversation = conversation(machine)
        conversation.start()
        defer { conversation.stop() }
        try await until("the snapshot") { conversation.snapshot?.revision == 3 }
        let subscribe = try XCTUnwrap(machine.requests(Self.subscribe).first)
        XCTAssertEqual(subscribe["agent_id"] as? String, "ag-chat")
        XCTAssertEqual(subscribe["limit"] as? Int, 200)
        push(machine, Self.events, revision: 7)
        try await until("the changes") { conversation.snapshot?.revision == 7 }
        XCTAssertEqual(conversation.items.map(\.id), ["i1", "i2", "i3"])
        XCTAssertEqual(conversation.items.last?.body, .assistantMessage(text: "Looking now"))
        XCTAssertEqual(conversation.requests.map(\.id), ["r1"])
        XCTAssertTrue(conversation.isRunning)
        XCTAssertEqual(conversation.snapshot?.omittedItems, 4)
        XCTAssertEqual(machine.requests(Self.subscribe).count, 1)
    }

    func testGivenTheBackgroundShouldStopFollowingAndTheForegroundShouldReadAfresh() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        XCTAssertEqual(machine.streams(Self.subscribe).count, 1)
        conversation.setForeground(false)
        try await until("the stream to close") { machine.streams(Self.subscribe).isEmpty }
        XCTAssertNotNil(conversation.snapshot, "what was read stays on screen")
        conversation.setForeground(true)
        try await until("a fresh stream") { machine.streams(Self.subscribe).count == 1 }
        conversation.stop()
        try await until("the stream to close") { machine.streams(Self.subscribe).isEmpty }
        conversation.refresh()
        try await settle()
        XCTAssertEqual(machine.requests(Self.subscribe).count, 1, "a closed conversation reads nothing")
    }

    func testGivenADroppedStreamShouldFollowAgainFromAFreshSnapshot() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        machine.always(Self.subscribe, Self.subscribed(Self.snapshot.replacingOccurrences(of: #""revision":3"#, with: #""revision":9"#)))
        machine.streams(Self.subscribe).forEach { $0.close() }
        try await until("the next snapshot") { conversation.snapshot?.revision == 9 }
        XCTAssertNil(conversation.error)
    }

    /// A chat on another machine ends with the code of the session between the two machines.
    func testGivenTheSessionToTheChatsMachineEndsItShouldFollowAgain() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        for (index, code) in ["SHUTDOWN", "CERT_EXPIRED"].enumerated() {
            let revision = 9 + index
            machine.always(Self.subscribe, Self.subscribed(Self.snapshot.replacingOccurrences(of: #""revision":3"#, with: #""revision":\#(revision)"#)))
            machine.push(Self.subscribe, #"{"type":"error","code":"\#(code)","message":"the session to laptop closed: \#(code)"}"#)
            try await until("the next snapshot after \(code)") { conversation.snapshot?.revision == revision }
            XCTAssertNil(conversation.error, code)
        }
    }

    func testGivenATabThatCouldNotOpenOnlyWhatPassesShouldBeTriedAgain() {
        func passes(_ code: String?) -> Bool { PhoneBrowserSession.passes(AgentControlFailure(message: "", code: code)) }
        for code in ["SHUTDOWN", "CERT_EXPIRED", "PEER_BUSY", "PEER_UNREACHABLE"] { XCTAssertTrue(passes(code), code) }
        for code in ["REVOKED", "NOT_IN_MESH", "not_granted", nil] { XCTAssertFalse(passes(code), code ?? "none") }
        XCTAssertTrue(PhoneBrowserSession.passes(DaemonClientError.eof))
    }

    // MARK: Triggers

    static func triggers(_ revision: Int, _ rows: String = "") -> String {
        #"{"type":"agent_triggers","agent_id":"ag-chat","revision":\#(revision),"pull_request":null,"offer_pr_events":false,"triggers":[\#(rows)]}"#
    }

    func testGivenTheChatsTriggersShouldAskItsMachineAndShowWhatItAnswers() async throws {
        let machine = machine()
        let row = #"{"id":"tr-1","spec":{"event":"turn_finished","action":{"kind":"send","message":{"text":"Go"}},"repeat":"every"},"enabled":true,"round":0}"#
        machine.always("agent_triggers_get", Self.triggers(1, row))
        for kind in ["add", "add_preset", "update", "set", "remove"] { machine.always("agent_trigger_" + kind, Self.triggers(2)) }
        for kind in ["subscribe", "offer_dismiss"] { machine.always("agent_pr_" + kind, Self.triggers(2)) }
        let triggers = try XCTUnwrap(conversation(machine).triggers)
        XCTAssertNil(triggers.summary, "a machine that counts none has no triggers")
        await triggers.load()
        XCTAssertEqual(triggers.summary, TriggerSummary(on: 1, paused: 0, revision: 1))
        let draft = TriggerDraft(
            event: .turnFinished, action: .send(.prompt("fix", variables: ["BUG": "it"])), repeat: .untilDone, limit: 5)
        for request: AgentTriggersRequest in [
            .add([draft]), .addPreset(name: "ship-it"), .update(id: "tr-1", draft), .set(id: "tr-1", .resume), .remove(id: "tr-1"),
            .subscribe, .dismissOffer,
        ] {
            let changed = await triggers.change(request)
            XCTAssertTrue(changed)
        }
        let common = ["project_root": "/w", "agent_id": "ag-chat"]
        let sent: [String: Any] = [
            "event": "turn_finished", "repeat": "until_done", "limit": 5,
            "action": ["kind": "send", "message": ["prompt": "fix", "variables": ["BUG": "it"]]],
        ]
        let expected: [[String: Any]] = [
            ["type": "agent_triggers_get"], ["type": "agent_trigger_add", "triggers": [sent]],
            ["type": "agent_trigger_add_preset", "name": "ship-it"],
            ["type": "agent_trigger_update", "trigger_id": "tr-1", "trigger": sent],
            ["type": "agent_trigger_set", "trigger_id": "tr-1", "state": "resume"],
            ["type": "agent_trigger_remove", "trigger_id": "tr-1"], ["type": "agent_pr_subscribe"],
            ["type": "agent_pr_offer_dismiss"],
        ]
        XCTAssertEqual(
            machine.requests.map { $0 as NSDictionary }, expected.map { $0.merging(common) { own, _ in own } as NSDictionary })
    }

    func testGivenTheMachineRefusesATriggerShouldSayWhyInItsWords() async throws {
        let machine = machine()
        machine.fail("agent_trigger_add", "No saved prompt named fix")
        let triggers = try XCTUnwrap(conversation(machine).triggers)
        let changed = await triggers.change(.add([]))
        XCTAssertFalse(changed)
        XCTAssertEqual(triggers.error, "No saved prompt named fix")
    }

    func testGivenPresetsAndCommitChecksShouldReadThemFromTheChatsProject() async throws {
        let machine = machine()
        machine.always("list_trigger_presets", #"{"type":"trigger_presets","presets":[{"name":"x","description":"","scope":"local","triggers":[],"error":"unknown field"}]}"#)
        machine.always("commit_checks_get", #"{"type":"commit_checks","hooks":"installed","checks":[{"phase":"before_push","command":"make","timeout_secs":300,"enabled":true}]}"#)
        let triggers = try XCTUnwrap(conversation(machine).triggers)
        await triggers.loadPresets()
        XCTAssertEqual(triggers.presets.map(\.error), ["unknown field"])
        await triggers.checks.load()
        XCTAssertEqual(triggers.checks.checks?.checks.map(\.command), ["make"])
        XCTAssertEqual(machine.requests.map { $0["project_root"] as? String }, ["/w", "/w"])
    }

    func testGivenTheGrantIsTurnedOffShouldHideTheTriggers() throws {
        let conversation = conversation(machine())
        conversation.triggers?.show(TriggerSummary(on: 1, paused: 0, revision: 3))
        conversation.setAccess(.off)
        XCTAssertNil(conversation.triggers?.summary)
    }

    // MARK: Browser sign-in (BSI-8)

    /// The window opens on the machine's own screen, so the phone says where to go and offers no
    /// button, even for the project that started the sign-in.
    func testGivenABrowserPageThatNeedsAWindowThePhoneShouldNameTheMachineToSignInOn() throws {
        func tab(_ extra: String) throws -> BrowserTabInfo {
            let fields = #""tab_id":"T","url":"https://a.example/","title":"","loading":false,"driver":"agent","#
                + #""can_go_back":false,"can_go_forward":false,"width":1280,"height":800"#
            return try JSONDecoder().decode(BrowserTabInfo.self, from: Data("{\(fields),\(extra)}".utf8))
        }
        let needed = try tab(#""sign_in_needed":{"site":"example.com","reason":"passkey","url":"https://example.com/"}"#)
        XCTAssertEqual(
            needed.signInNotice(on: .machine("studio"), dismissed: nil),
            "example.com needs a browser window to sign in. Sign in on studio, from this page in PurePoint.")
        XCTAssertNil(needed.signInNotice(on: .machine("studio"), dismissed: needed.signInNeeded?.dismissalKey))

        let open = try XCTUnwrap(tab(#""sign_in":true,"sign_in_owner":true"#).signingIn(on: .machine("studio")))
        XCTAssertEqual(open.text, "Someone is signing in on studio. This page comes back when they finish.")
        XCTAssertFalse(open.canFinish)
    }

    func testGivenNoAnswerASendShouldGiveUpAndTheNextShouldAskAfterTheSameRequest() async throws {
        let machine = machine()
        let phone = conversation(machine, replyLimit: 0.3)
        phone.start()
        defer { phone.stop() }
        try await until("the first snapshot") { phone.snapshot != nil }
        machine.silence("conversation_submit")
        let sent = await phone.send(text: "Hello", attachments: [], mentions: [])
        XCTAssertFalse(sent)
        XCTAssertEqual(phone.error, "The machine didn't answer in time.")
        let again = await phone.send(text: "Hello", attachments: [], mentions: [])
        XCTAssertTrue(again)
        let ids = machine.requests("conversation_submit").map { $0["request_id"] as? String }
        XCTAssertEqual(ids.count, 2)
        XCTAssertEqual(ids[0], ids[1])
    }

    func testGivenARefusalShouldSayWhyAndNotAskAgain() async throws {
        let machine = machine()
        machine.fail(Self.subscribe, "That agent is not a chat agent")
        let conversation = conversation(machine)
        conversation.start()
        defer { conversation.stop() }
        try await until("the reason") { conversation.error != nil }
        XCTAssertEqual(conversation.error, "That agent is not a chat agent")
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(machine.requests(Self.subscribe).count, 1)
    }

    func testGivenChangesInOneBatchShouldKeepTheirDistinctDaemonTimes() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        push(machine, [
            #"{"type":"turn_started","turn_id":"t2","started_at_ms":3000}"#,
            #"{"type":"item","item":{"id":"i3","turn_id":"t2","status":"running","type":"reasoning","text":"Think","started_at_ms":3100}}"#,
            #"{"type":"turn_ended","turn_id":"t2","status":"completed","ended_at_ms":5500}"#,
        ], revision: 6)
        try await until("the turn") { conversation.snapshot?.revision == 6 }
        XCTAssertEqual(conversation.snapshot?.turn?.startedAtMs, 3000)
        XCTAssertEqual(conversation.snapshot?.turn?.endedAtMs, 5500)
        XCTAssertEqual(conversation.items.last?.endedAtMs, 5500)
    }

    func testGivenAnotherAgentsSnapshotOrChangesBeforeOneShouldNotInventState() throws {
        let conversation = conversation(machine())
        let event = try JSONDecoder().decode(ConversationEvent.self, from: Data(Self.events[0].utf8))
        conversation.receive([event], revision: 7)
        XCTAssertNil(conversation.snapshot)
        let other = Self.snapshot.replacingOccurrences(of: "ag-chat", with: "ag-other")
        conversation.receive(try JSONDecoder().decode(ConversationSnapshot.self, from: Data(other.utf8)))
        XCTAssertNil(conversation.snapshot)
    }

    func testGivenRevokedAccessShouldStopFollowingAndDropTheTranscript() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        conversation.setAccess(.off)
        XCTAssertNil(conversation.snapshot)
        try await until("the stream to close") { machine.streams(Self.subscribe).isEmpty }
        conversation.refresh()
        try await settle()
        XCTAssertEqual(machine.kinds, [])
        let files = await conversation.listFiles()
        XCTAssertTrue(files.isEmpty)
    }

    func testGivenOlderHistoryShouldPrependItAndKeepTheLiveRevisionAndTurn() async throws {
        let machine = machine()
        let phone = try await open(machine, access: .read)
        machine.next("conversation_get", #"""
            {"type":"conversation","snapshot":{"agent_id":"ag-chat","revision":2,"thread":{"driver":"claude"},"capabilities":{},"items":[
              {"id":"older","status":"completed","type":"user_message","text":"Earlier"}],"requests":[],"omitted_items":0}}
            """#)
        let grew = await phone.loadOlder(before: "i1")
        XCTAssertTrue(grew)
        XCTAssertEqual(machine.requests.last?["before_item_id"] as? String, "i1")
        XCTAssertEqual(phone.items.map(\.id), ["older", "i1", "i2"])
        XCTAssertEqual(phone.snapshot?.revision, 3)
        XCTAssertEqual(phone.snapshot?.turn?.id, "t1")
        let again = await phone.loadOlder(before: "i1")
        XCTAssertFalse(again)
        XCTAssertEqual(machine.kinds, ["conversation_get"])
    }

    // MARK: - Sending

    func testGivenASendShouldCarryAttachmentsAndMentionsAndOneRequestIdUntilItIsReceived() async throws {
        let machine = machine()
        let phone = try await open(machine, draft: "Look at @README.md")
        let attachment = ConversationAttachment(path: "/uploads/shot.png", mime: "image/png", name: "shot.png")
        let mention = ConversationMention(path: "README.md")
        machine.fail("conversation_submit", "Agent is not running")
        let sent = await phone.send(text: phone.draft, attachments: [attachment], mentions: [mention])
        XCTAssertFalse(sent)
        XCTAssertEqual(phone.draft, "Look at @README.md")
        XCTAssertEqual(phone.error, "Agent is not running")
        push(machine, [Self.events[0]], revision: 4)
        try await until("the change") { phone.snapshot?.revision == 4 }
        XCTAssertEqual(phone.error, "Agent is not running", "a change on the agent does not hide the failure")

        let retried = await phone.send(text: phone.draft, attachments: [attachment], mentions: [mention])
        XCTAssertTrue(retried)
        XCTAssertNil(phone.error)
        let sends = machine.requests("conversation_submit")
        XCTAssertEqual(sends.count, 2)
        XCTAssertNotNil(sends[0]["request_id"])
        XCTAssertEqual(sends[0]["request_id"] as? String, sends[1]["request_id"] as? String, "asked after, never sent twice")
        for send in sends {
            XCTAssertEqual(send["expected_session_id"] as? String, "")
            XCTAssertEqual((send["attachments"] as? [[String: String]])?.first?["path"], attachment.path)
            XCTAssertEqual((send["attachments"] as? [[String: String]])?.first?["mime"], attachment.mime)
            XCTAssertEqual(send["mentions"] as? [[String: String]], [["path": mention.path]])
        }
        _ = await phone.send(text: "Next", attachments: [], mentions: [])
        XCTAssertNotEqual(machine.requests("conversation_submit").last?["request_id"] as? String, sends[0]["request_id"] as? String)
    }

    func testSteeringRespectsTheGrantAndReconcilesTheOriginalDraftAfterBootstrap() async throws {
        let machine = machine()
        let chat = try await open(machine, access: .read)
        let readOnly = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "active")
        XCTAssertFalse(readOnly)
        XCTAssertEqual(machine.kinds, [])

        chat.setAccess(.act)
        XCTAssertNil(chat.snapshot?.thread.nativeSessionId)
        machine.fail("conversation_submit_steered", "Connection lost")
        let lost = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "active")
        XCTAssertFalse(lost)
        machine.push(Self.subscribe, Self.subscribed(Self.snapshot
            .replacingOccurrences(of: #""driver":"claude""#, with: #""driver":"claude","native_session_id":"native-A""#)
            .replacingOccurrences(of: #""revision":3"#, with: #""revision":4"#)))
        try await until("the session") { chat.snapshot?.thread.nativeSessionId == "native-A" }
        let retried = await chat.steer(text: "change direction", attachments: [], mentions: [], expectedTurnId: "newer")
        XCTAssertTrue(retried)
        let attempts = machine.requests("conversation_submit_steered")
        XCTAssertEqual(attempts.count, 2)
        XCTAssertNotNil(attempts.first?["request_id"])
        XCTAssertEqual(attempts.first?["request_id"] as? String, attempts.last?["request_id"] as? String)
        XCTAssertEqual(attempts.map { $0["expected_session_id"] as? String }, ["", ""])
        XCTAssertEqual(attempts.last?["expected_turn_id"] as? String, "active")
        XCTAssertEqual(chat.steeringFeedback, "Queued for next turn")
    }

    func testGivenPendingSteeringShouldClearComposerFeedbackOnJoinedDelivery() async throws {
        let machine = machine()
        let chat = try await open(machine)
        machine.next("conversation_steer_tracked", #"""
            {"type":"conversation_receipt","agent_id":"ag-chat","delivery":
              {"request_id":"req","message_id":"q1","turn_id":"reserved","state":"starting","steer_outcome":"pending"}}
            """#)
        chat.sendNow(queuedId: "q1")
        try await until("the receipt") { chat.steeringFeedback != nil }
        XCTAssertEqual(chat.steeringFeedback, "Awaiting steering acknowledgement")
        XCTAssertEqual(machine.requests.last?["queued_id"] as? String, "q1")
        XCTAssertEqual(machine.requests.last?["expected_turn_id"] as? String, "t1")

        push(machine, [
            #"{"type":"item","item":{"id":"q1","turn_id":"t1","status":"completed","type":"user_message","text":"Follow up"}}"#,
            #"{"type":"delivery","delivery":{"request_id":"req","message_id":"q1","turn_id":"reserved","accepted_turn_id":"t1","state":"accepted","steer_outcome":"joined_running_turn"}}"#,
        ], revision: 5)
        try await until("the delivery") { chat.snapshot?.revision == 5 }
        XCTAssertNil(chat.steeringFeedback)
        XCTAssertEqual(chat.snapshot?.items.last?.id, "q1")
        let delivery = try XCTUnwrap(chat.snapshot?.deliveries["req"])
        XCTAssertNil(delivery.label)
        XCTAssertEqual(delivery.effectiveTurnId, "t1")
    }

    func testGivenAProjectedQueueShouldKeepTheCountAndUseItsOriginalActionIDs() async throws {
        let machine = machine(Self.snapshot.replacingOccurrences(
            of: #""queued":[]"#, with: #""queued_total":64,"queued":[{"id":"original-id","text":"preview…","state":"held"}]"#))
        let conversation = try await open(machine, access: .read)
        XCTAssertEqual(conversation.snapshot?.queueCount, 64)
        XCTAssertEqual(conversation.snapshot?.queued.map(\.id), ["original-id"])
        conversation.sendNow(queuedId: "original-id")
        conversation.unqueue(queuedId: "original-id")
        try await settle()
        XCTAssertEqual(machine.kinds, [], "View only changes nothing")

        conversation.setAccess(.act)
        conversation.sendNow(queuedId: "original-id")
        conversation.unqueue(queuedId: "original-id")
        try await until("both actions") { machine.requests.count == 2 }
        XCTAssertEqual(Set(machine.kinds), ["conversation_steer_tracked", "conversation_unqueue"])
        XCTAssertEqual(machine.requests.map { $0["queued_id"] as? String }, ["original-id", "original-id"])
    }

    func testGivenEachControlShouldAskTheDaemonForItByName() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        push(machine, Self.events, revision: 7)
        try await until("the request") { !conversation.requests.isEmpty }
        let request = try XCTUnwrap(conversation.requests.first)
        let actions: [(String, [String: String], () async -> Void)] = [
            ("conversation_interrupt", [:], { conversation.interrupt() }),
            ("conversation_respond", ["request_id": "r1"], { conversation.respond(to: request, decision: ConversationDecision(optionId: "deny")) }),
            ("conversation_set_model", ["model": "sonnet"], { conversation.setModel("sonnet") }),
            ("conversation_set_mode", ["mode": "plan"], { _ = await conversation.setMode("plan") }),
            ("conversation_steer_tracked", ["queued_id": "q1"], { conversation.sendNow(queuedId: "q1") }),
            ("conversation_unqueue", ["queued_id": "q1"], { conversation.unqueue(queuedId: "q1") }),
            ("conversation_compact", [:], { conversation.compact() }),
            ("conversation_retry", [:], { conversation.retry() }),
            ("conversation_submit", ["text": "Ship it"], {
                let accepted = await conversation.send(text: " Ship it ", attachments: [], mentions: [])
                XCTAssertTrue(accepted)
            }),
        ]
        for (kind, fields, act) in actions {
            machine.forget()
            await act()
            try await until(kind) { !machine.requests.isEmpty }
            XCTAssertEqual(machine.kinds, [kind])
            XCTAssertEqual(machine.requests[0]["agent_id"] as? String, "ag-chat")
            for (name, value) in fields { XCTAssertEqual(machine.requests[0][name] as? String, value, "\(kind) \(name)") }
            if kind == "conversation_respond" {
                XCTAssertEqual((machine.requests[0]["decision"] as? [String: Any])?["option_id"] as? String, "deny")
            }
        }
    }

    func testGivenAnAnsweredRequestShouldStopShowingItAsBeingAnsweredOnceItIsResolved() async throws {
        let machine = machine()
        let conversation = try await open(machine)
        push(machine, Self.events, revision: 7)
        try await until("the request") { !conversation.requests.isEmpty }
        let request = try XCTUnwrap(conversation.requests.first)
        machine.fail("conversation_respond", "Agent is not running")
        conversation.respond(to: request, decision: ConversationDecision(optionId: "allow"))
        XCTAssertEqual(conversation.answering, ["r1"])
        try await until("the refusal") { conversation.answering.isEmpty }
        conversation.respond(to: request, decision: ConversationDecision(optionId: "allow"))
        try await until("the answer to arrive") { machine.requests("conversation_respond").count == 2 }
        try await settle()
        XCTAssertEqual(conversation.answering, ["r1"], "still pending on the agent")
        push(machine, [
            #"{"type":"request","request":{"id":"r1","kind":"command","title":"Run cargo test?","options":[],"status":"resolved"}}"#,
        ], revision: 9)
        try await until("the resolution") { conversation.snapshot?.revision == 9 }
        XCTAssertEqual(conversation.answering, [])
        XCTAssertTrue(conversation.requests.isEmpty)
    }

    func testGivenViewOnlyShouldReadButSendNoActionAndRefuseUploads() async throws {
        let machine = machine()
        let conversation = try await open(machine, access: .read, draft: "Hello")
        XCTAssertFalse(conversation.canAct)
        XCTAssertEqual(conversation.snapshot?.revision, 3)
        let accepted = await conversation.send(text: "Hello", attachments: [], mentions: [])
        XCTAssertFalse(accepted)
        conversation.interrupt()
        conversation.setModel("x")
        conversation.compact()
        conversation.retry()
        do {
            _ = try await conversation.upload(name: "a.png", mime: "image/png", data: Data([1]))
            XCTFail("a View only phone must not upload")
        } catch {}
        try await settle()
        XCTAssertEqual(machine.kinds, [])
        XCTAssertEqual(conversation.draft, "Hello")
    }

    func testGivenADowngradeBeforeDispatchShouldKeepTheDraftAndSkipTheAction() async {
        let machine = machine()
        let conversation = conversation(machine, draft: "Ship it")
        let submission = Task { await conversation.send(text: "Ship it", attachments: [], mentions: []) }
        conversation.setAccess(.read)
        let accepted = await submission.value
        XCTAssertFalse(accepted)
        XCTAssertEqual(machine.kinds, [])
        XCTAssertEqual(conversation.draft, "Ship it")
    }

    // MARK: - The composer's files, prompts, review and sign-in

    func testGivenAnUploadShouldSendChunksAndReturnThePathToSend() async throws {
        let machine = machine()
        let data = Data(repeating: 7, count: DaemonUpload.chunkBytes + 10)
        machine.next("attach_file", #"{"type":"attach_file_result","received":49152}"#)
        machine.next("attach_file", #"{"type":"attach_file_result","received":49162,"path":"/u/.pu/attachments/x/shot.png"}"#)
        let conversation = conversation(machine)
        let attachment = try await conversation.upload(name: "shot.png", mime: "image/png", data: data)
        XCTAssertEqual(attachment, ConversationAttachment(path: "/u/.pu/attachments/x/shot.png", mime: "image/png", name: "shot.png"))
        let chunks = machine.requests("attach_file")
        XCTAssertEqual(chunks.map { $0["offset"] as? Int }, [0, DaemonUpload.chunkBytes])
        XCTAssertEqual(chunks.map { $0["done"] as? Bool }, [false, true])
        XCTAssertEqual(Set(chunks.map { $0["upload_id"] as? String }).count, 1)
        XCTAssertEqual(chunks.compactMap { Data(base64Encoded: $0["data_base64"] as? String ?? "") }.reduce(Data(), +), data)
        do {
            _ = try await conversation.upload(name: "big.mov", mime: "video/quicktime", data: Data(count: AgentAttachment.maxBytes + 1))
            XCTFail("oversized uploads are refused before sending")
        } catch {}
        XCTAssertEqual(machine.requests.count, 2)
    }

    func testGivenAnImageInTheTranscriptShouldReadItsBytes() async throws {
        let machine = machine()
        machine.next("conversation_attachment_read", #"{"type":"conversation_attachment_data","data_base64":"AQID"}"#)
        let data = await conversation(machine, access: .read).fetchAttachment(itemId: "image", index: 0)
        XCTAssertEqual(data, Data([1, 2, 3]))
        XCTAssertEqual(machine.requests.map { $0["offset"] as? Int }, [0])
    }

    func testGivenAQuestionWithAPlanShouldAskForAllOfIt() async throws {
        let machine = machine()
        machine.next(
            "conversation_plan",
            #"{"type":"conversation_plan","plan":["One","Two"],"request":{"id":"person:plan:rq-1","kind":"tool","title":"Go?","status":"pending"}}"#)
        let asked = await conversation(machine, access: .read).fetchPlan(requestId: "person:plan:rq-1")
        XCTAssertEqual(asked?.plan, ["One", "Two"])
        XCTAssertEqual(asked?.request.title, "Go?")
        XCTAssertEqual(machine.requests.map { $0["request_id"] as? String }, ["person:plan:rq-1"])
    }

    /// The signature decides, not what this iPhone may do in the chat.
    func testGivenViewOnlyAQuestionFromAPCShouldStillBeReadAndSigned() async throws {
        let machine = machine()
        let conversation = conversation(machine, access: .read)
        let channel = conversation.channel(for: "person:signed:rq-1")
        machine.next(
            "conversation_signed",
            #"{"type":"conversation_signed","question":"eyJ2","keys":["k"],"entry":"thirdhand","machine":"Office PC"}"#)
        let asked = try await channel.fetch()
        XCTAssertEqual(asked, SignedQuestionPayload(question: "eyJ2", keys: ["k"], entry: "thirdhand", machine: "Office PC"))
        machine.next("conversation_sign", #"{"type":"ok"}"#)
        try await channel.send("once", "BK_z", "rnpv")
        XCTAssertEqual(machine.requests("conversation_sign").first?["signature"] as? String, "rnpv")
        machine.fail("conversation_sign", "It is over.", code: "NOT_FOUND")
        do {
            try await channel.send("once", "BK_z", "rnpv")
            XCTFail("the daemon refused it")
        } catch let failure as AgentControlFailure { XCTAssertEqual(failure.code, "NOT_FOUND") }
        XCTAssertEqual(Set(machine.requests.compactMap { $0["request_id"] as? String }), ["person:signed:rq-1"])
    }

    func testGivenTheAgentsFolderShouldListItsFilesOnceAndHideTheMenuWhenItCannot() async throws {
        let machine = machine()
        func entry(_ path: String) -> String {
            #"{"name":"x","path":"\#(path)","is_dir":false,"is_symlink":false,"size":1,"modified_ms":0,"ignored":false}"#
        }
        machine.next("fs_list", #"{"type":"fs_list_result","path":"/w/src","entries":[\#(entry("/w/src/bin/main.rs")),\#(entry("/w/src/README.md"))],"truncated":false}"#)
        let conversation = conversation(machine)
        let files = await conversation.listFiles()
        XCTAssertEqual(files.map(\.relativePath), ["bin/main.rs", "README.md"])
        XCTAssertEqual(files.first?.name, "main.rs")
        XCTAssertEqual(files.first?.directory, "bin")
        XCTAssertEqual(files.last?.directory, "")
        _ = await conversation.listFiles()
        XCTAssertEqual(machine.kinds, ["fs_list"])
        XCTAssertEqual(machine.requests[0]["path"] as? String, "/w/src")

        machine.fail("fs_list", "No such folder", code: "not_found")
        let none = await self.conversation(machine).listFiles()
        XCTAssertTrue(none.isEmpty)
    }

    func testGivenSavedPromptsShouldLoadThemWithTheirTextOnlyWithControl() async throws {
        let machine = machine()
        machine.always("list_templates", #"""
            {"type":"template_list","templates":[{"name":"review","description":"Review changes","agent":"claude","source":"local","variables":[]}]}
            """#)
        machine.always("get_template", #"""
            {"type":"template_detail","name":"review","description":"Review changes","agent":"claude","body":"Review this diff","source":"local","variables":[]}
            """#)
        let phone = conversation(machine, access: .read)
        let blocked = await phone.listSavedPrompts()
        XCTAssertTrue(blocked.isEmpty)
        XCTAssertEqual(machine.kinds, [])
        phone.setAccess(.act)
        let prompts = await phone.listSavedPrompts()
        XCTAssertEqual(prompts.map(\.body), ["Review this diff"])
        XCTAssertEqual(prompts.map(\.file), ["review.md"])
        XCTAssertEqual(machine.requests.map { $0["project_root"] as? String }, ["/w", "/w"])
    }

    /// CX-D: Review… on iPhone asks the daemon (`conversation_review_sources`, Control only) and
    /// offers what it lists.
    func testGivenReviewShouldAskTheDaemonForItsSourcesOnlyWithControl() async throws {
        let machine = machine()
        let phone = conversation(machine, access: .read)
        let blocked = await phone.reviewSource()
        XCTAssertNil(blocked)
        XCTAssertEqual(machine.kinds, [], "View only asks nothing")
        phone.setAccess(.act)
        machine.next("conversation_review_sources", #"""
            {"type":"conversation_review_sources","agent_id":"ag-chat","sources":{"uncommitted":{"files":2,"added":10,"removed":3},
             "base_branch":"main","branches":["main","origin/main"],
             "commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}
            """#)
        let found = await phone.reviewSource()
        let source = try XCTUnwrap(found)
        XCTAssertEqual(machine.requests.last?["agent_id"] as? String, "ag-chat")
        XCTAssertEqual(source.recordedBase, "main")
        XCTAssertEqual(source.branches, ["main", "origin/main"])
        XCTAssertEqual(source.commits.map(\.shortSha), ["fb71e83"])
        XCTAssertEqual(source.uncommitted, .init(files: 2, added: 10, removed: 3))
        // Refused, Review… offers Uncommitted and Custom.
        machine.fail("conversation_review_sources", "Not a repository")
        let refused = await phone.reviewSource()
        XCTAssertNil(refused)
    }

    func testGivenASignedOutAgentShouldOfferItsOwnSignInOnlyWithControl() async throws {
        let machine = machine()
        machine.always("agent_health", Self.health(signedIn: false))
        let phone = try await open(machine, access: .read)
        XCTAssertEqual(phone.signedIn, false)
        XCTAssertFalse(phone.canSignIn)
        let blocked = await phone.signIn()
        XCTAssertNil(blocked)
        XCTAssertEqual(machine.kinds, [])
        phone.setAccess(.act)
        XCTAssertTrue(phone.canSignIn)
        machine.next("spawn", #"{"type":"spawn_result","agent_id":"ag-login","status":"running"}"#)
        let launched = await phone.signIn()
        XCTAssertEqual(launched, "ag-login")
        XCTAssertEqual(machine.requests.last?["command"] as? String, "claude auth login")
        XCTAssertEqual(machine.requests.last?["no_auto"] as? Bool, true)
        XCTAssertEqual(machine.requests.last?["project_root"] as? String, "/w")
    }

    func testGivenATurnThatFailedToSignInShouldLookAtTheSignInAgain() async throws {
        let machine = machine()
        let phone = try await open(machine)
        XCTAssertEqual(phone.signedIn, true)
        machine.always("agent_health", Self.health(signedIn: false))
        push(machine, [
            #"{"type":"turn_started","turn_id":"t2"}"#,
            #"{"type":"turn_ended","turn_id":"t2","status":"failed","failure":"auth"}"#,
        ], revision: 5)
        try await until("the sign-in to be read again") { phone.signedIn == false }
        XCTAssertEqual(machine.kinds, ["agent_health"])
    }

    func testGivenTheAgentListShouldOpenChatAgentsAsConversationsAndOthersAsTerminals() throws {
        let decode = { (json: String) in try JSONDecoder().decode(ControlledAgent.self, from: Data(json.utf8)) }
        let base = #""id":"a","name":"A","agentType":"claude","state":"running","screenAware":false"#
        XCTAssertTrue(try decode("{\(base),\"mode\":\"chat\"}").isChat)
        XCTAssertFalse(try decode("{\(base),\"mode\":\"terminal\"}").isChat)
        XCTAssertFalse(try decode("{\(base)}").isChat)
    }
}
