import Foundation
import Testing
@testable import PurePoint

/// The chat agent wire format, as the daemon emits it
/// (crates/pu-core/src/conversation). The JSON here is what a real daemon sent.
struct ConversationModelTests {

    private static let snapshot = """
        {"schema_version":1,"agent_id":"ag-1","revision":3,
         "thread":{"driver":"claude","native_session_id":"sess-1","model":"claude-x"},
         "capabilities":{"streaming":true,"interrupt":true,"approvals":true,"questions":true,"resume":true},
         "turn":{"id":"turn-1","status":"running","started_at_ms":1},
         "items":[
           {"id":"user-1","turn_id":"turn-1","status":"completed","type":"user_message","text":"list files"},
           {"id":"tool-1","turn_id":"turn-1","status":"running","type":"command","command":"ls","output":""}
         ],
         "requests":[
           {"id":"req-1","turn_id":"turn-1","item_id":"tool-1","kind":"command","title":"Run a command",
            "detail":"ls","options":[{"id":"allow","label":"Allow once","kind":"allow_once"},
                                     {"id":"deny","label":"Deny","kind":"deny"}],"status":"pending"}
         ]}
        """

    private func decodeSnapshot() throws -> ConversationSnapshot {
        try JSONDecoder().decode(ConversationSnapshot.self, from: Data(Self.snapshot.utf8))
    }

    private func event(_ json: String) throws -> ConversationEvent {
        try JSONDecoder().decode(ConversationEvent.self, from: Data(json.utf8))
    }

    @Test func givenADaemonSnapshotShouldDecodeItsItemsRequestsAndTurn() throws {
        let snapshot = try decodeSnapshot()

        #expect(snapshot.isRunning)
        #expect(snapshot.thread.nativeSessionId == "sess-1")
        #expect(snapshot.capabilities.approvals)
        #expect(snapshot.items[0].body == .userMessage(text: "list files"))
        #expect(snapshot.items[1].body == .command(command: "ls", output: "", exitCode: nil))
        #expect(snapshot.requests[0].options.map(\.id) == ["allow", "deny"])
        #expect(snapshot.requests[0].options[0].isAllow)
    }

    @Test func givenItemsRemovedShouldDropThemTheirChildrenAndTheirRequests() throws {
        var snapshot = try decodeSnapshot()
        snapshot.apply(
            try event(
                #"{"type":"item","item":{"id":"nested","parent_item_id":"tool-1","status":"completed","type":"assistant_message","text":"x"}}"#
            ))

        snapshot.apply(try event(#"{"type":"items_removed","item_ids":["tool-1","never-seen"]}"#))

        #expect(snapshot.items.map(\.id) == ["user-1"])
        #expect(snapshot.requests.isEmpty)
    }

    @Test func givenNativeSessionsShouldDecodeTheWireShape() throws {
        let session = try JSONDecoder().decode(
            ConversationNativeSession.self,
            from: Data(#"{"id":"s1","cwd":"/work","label":"Fix the parser"}"#.utf8))

        #expect(session.id == "s1")
        #expect(session.cwd == "/work")
        #expect(session.label == "Fix the parser")
        #expect(session.updatedAtMs == nil)
        #expect(session.createdAtMs == nil)
    }

    @Test func givenAReviewRequestShouldDecodeItsTarget() throws {
        let review = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(
                #"{"id":"user-1","turn_id":"turn-1","status":"completed","type":"user_message","text":"/review commit fb71e83 Change add","review":{"type":"commit","sha":"fb71e83","title":"Change add"}}"#
                    .utf8))
        let plain = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(#"{"id":"user-2","status":"completed","type":"user_message","text":"hi"}"#.utf8))

        #expect(review.review == .commit(sha: "fb71e83", title: "Change add"))
        #expect(plain.review == nil)
    }

    @Test func givenAnEndedQuestionShouldDecodeHowItEnded() throws {
        let answered = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(
                #"{"id":"question:r2","status":"completed","type":"question","title":"Which colour?","outcome":"answered","summary":"Blue, Large"}"#
                    .utf8))
        let declined = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(
                #"{"id":"question:r1","status":"completed","type":"question","title":"Sign in to Linear","server":"linear","page":true,"outcome":"declined"}"#
                    .utf8))

        #expect(
            answered.body
                == .question(title: "Which colour?", server: nil, page: false, outcome: "answered", summary: "Blue, Large"))
        #expect(
            declined.body
                == .question(title: "Sign in to Linear", server: "linear", page: true, outcome: "declined", summary: ""))
    }

    @Test func givenANativeSessionWithTimesShouldDecodeThemInMilliseconds() throws {
        let session = try JSONDecoder().decode(
            ConversationNativeSession.self,
            from: Data(
                #"{"id":"s1","cwd":"/work","label":"Fix the parser","updated_at_ms":1796618781159,"created_at_ms":1796618000000}"#
                    .utf8))

        #expect(session.updatedAtMs == 1_796_618_781_159)
        #expect(session.createdAtMs == 1_796_618_000_000)
    }

    @Test func givenAUserMessageShouldKeepItsAttachmentsAndMentions() throws {
        let item = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(
                #"{"id":"user","status":"completed","type":"user_message","text":"look","attachments":[{"path":"/uploads/shot.png","mime":"image/png"}],"mentions":[{"path":"src/main.rs"}]}"#.utf8))

        #expect(item.body == .userMessage(text: "look"))
        #expect(item.attachments == [ConversationAttachment(path: "/uploads/shot.png", mime: "image/png", name: "shot.png")])
        #expect(item.mentions == [ConversationMention(path: "src/main.rs")])
    }

    @Test func givenOutputDeltasShouldAppendToTheCommandTheyName() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(try event(#"{"type":"text_delta","item_id":"tool-1","text":"a.txt\n"}"#))
        snapshot.apply(try event(#"{"type":"text_delta","item_id":"tool-1","text":"b.txt\n"}"#))

        #expect(snapshot.items[1].body == .command(command: "ls", output: "a.txt\nb.txt\n", exitCode: nil))
    }

    @Test func givenAnItemWithAKnownIdShouldReplaceItNotAddASecond() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(
            try event(
                #"{"type":"item","item":{"id":"tool-1","turn_id":"turn-1","status":"completed","type":"command","command":"ls","output":"a.txt","exit_code":0}}"#
            ))

        #expect(snapshot.items.count == 2)
        #expect(snapshot.items[1].status == .completed)
        #expect(snapshot.items[1].body == .command(command: "ls", output: "a.txt", exitCode: 0))
    }

    @Test func givenAResolvedRequestShouldStopShowingIt() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(
            try event(
                #"{"type":"request","request":{"id":"req-1","kind":"command","title":"Run a command","status":"resolved"}}"#
            ))

        #expect(snapshot.requests.isEmpty)
    }

    @Test func givenATurnThatEndsShouldCloseRunningItemsAndClearRequests() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(try event(#"{"type":"turn_ended","turn_id":"turn-1","status":"interrupted"}"#))

        #expect(!snapshot.isRunning)
        #expect(snapshot.items[1].status == .cancelled)
        #expect(snapshot.requests.isEmpty)
    }

    @Test func givenAnItemTypeThisBuildDoesNotKnowShouldDecodeItAsUnknown() throws {
        let item = try JSONDecoder().decode(
            ConversationItem.self,
            from: Data(#"{"id":"x","status":"completed","type":"hologram","text":"?"}"#.utf8))

        #expect(item.body == .unknown)
    }

    @Test func givenAQuestionRequestShouldDecodeItsChoices() throws {
        let request = try JSONDecoder().decode(
            ConversationRequest.self,
            from: Data(
                #"{"id":"r","kind":"question","title":"Question","questions":[{"id":"q0","header":"Focus","question":"Where should focus go?","options":[{"label":"Stay","description":"Keep it"},{"label":"Move"}],"multi_select":false,"allow_custom":true}],"status":"pending"}"#
                    .utf8))

        #expect(request.questions[0].options.map(\.label) == ["Stay", "Move"])
        #expect(request.questions[0].options[1].description == "")
        #expect(request.questions[0].allowCustom)
    }

    @Test func givenASecretQuestionShouldDecodeThatItsInputIsMasked() throws {
        let request = try JSONDecoder().decode(
            ConversationRequest.self,
            from: Data(
                #"{"id":"r","kind":"question","title":"Question","questions":[{"id":"key","question":"API key?","options":[],"allow_custom":true,"secret":true},{"id":"name","question":"Name?","options":[]}],"status":"pending"}"#
                    .utf8))

        #expect(request.questions[0].secret)
        // A daemon from before the flag sends none: not secret.
        #expect(!request.questions[1].secret)
    }

    @Test func givenARequestWithAReasonShouldDecodeItApartFromThePlainTitle() throws {
        let decode = { (json: String) in
            try JSONDecoder().decode(ConversationRequest.self, from: Data(json.utf8))
        }
        let checked = try decode(
            #"{"id":"r","kind":"command","title":"Run a command","detail":"rm -rf $(cat stale.txt)","reason":"Claude's safety check asks even in Bypass Permissions: Dangerous rm operation","status":"pending"}"#
        )

        #expect(checked.title == "Run a command")
        #expect(checked.reason == "Claude's safety check asks even in Bypass Permissions: Dangerous rm operation")
        #expect(checked.detail == "rm -rf $(cat stale.txt)")
        // A request with no reason, or from a daemon before the field, has none.
        let plain = try decode(#"{"id":"r","kind":"command","title":"Run a command","status":"pending"}"#)
        #expect(plain.reason == nil)
    }

    @Test func givenADecisionShouldEncodeOnlyWhatWasChosen() throws {
        let allow = try JSONEncoder().encode(ConversationDecision(optionId: "allow"))
        let answer = try JSONEncoder().encode(ConversationDecision(answers: ["q0": ["Stay"]]))

        #expect(String(decoding: allow, as: UTF8.self) == #"{"option_id":"allow"}"#)
        #expect(String(decoding: answer, as: UTF8.self) == #"{"answers":{"q0":["Stay"]}}"#)
    }

    private func wire(_ request: DaemonRequest) throws -> NSDictionary {
        let data = try JSONEncoder().encode(request)
        return try #require(try JSONSerialization.jsonObject(with: data) as? NSDictionary)
    }

    @Test func givenATextOnlyMessageShouldSendNoAttachmentsOrMentions() throws {
        let sent = try wire(.conversationSend(agentId: "ag-1", text: "hi"))

        #expect(sent == ["type": "conversation_send", "agent_id": "ag-1", "text": "hi"] as NSDictionary)
    }

    @Test func givenAttachmentsAndMentionsShouldSendThemWithoutTheChipName() throws {
        let sent = try wire(
            .conversationSend(
                agentId: "ag-1", text: "see this",
                attachments: [ConversationAttachment(path: "/u/.pu/attachments/a/shot.png", mime: "image/png", name: "shot.png")],
                mentions: [ConversationMention(path: "src/lib.rs")]))

        let expected: NSDictionary = [
            "type": "conversation_send", "agent_id": "ag-1", "text": "see this",
            "attachments": [["path": "/u/.pu/attachments/a/shot.png", "mime": "image/png"]],
            "mentions": [["path": "src/lib.rs"]],
        ]
        #expect(sent == expected)
    }

    @Test func givenEachConversationControlShouldEncodeTheDaemonsRequest() throws {
        let cases: [(DaemonRequest, NSDictionary)] = [
            (.conversationSetModel(agentId: "ag-1", model: "opus"),
             ["type": "conversation_set_model", "agent_id": "ag-1", "model": "opus"]),
            (.conversationSetMode(agentId: "ag-1", mode: "acceptEdits"),
             ["type": "conversation_set_mode", "agent_id": "ag-1", "mode": "acceptEdits"]),
            (.conversationSetEffort(agentId: "ag-1", effort: "high"),
             ["type": "conversation_set_effort", "agent_id": "ag-1", "effort": "high"]),
            (.conversationSetSetting(agentId: "ag-1", settingId: "service_tier", value: "fast"),
             ["type": "conversation_set_setting", "agent_id": "ag-1", "setting_id": "service_tier", "value": "fast"]),
            (.conversationSteer(agentId: "ag-1", queuedId: "user-1"),
             ["type": "conversation_steer", "agent_id": "ag-1", "queued_id": "user-1"]),
            (.conversationSteerTracked(agentId: "ag-1", queuedId: "user-1", expectedTurnId: "turn-known"),
             ["type": "conversation_steer_tracked", "agent_id": "ag-1", "queued_id": "user-1",
              "expected_turn_id": "turn-known"]),
            (.conversationSubmitSteered(
                agentId: "ag-1", requestId: "req-1", text: "steer", attachments: [],
                mentions: [], expectedTurnId: "turn-known", expectedSessionId: "native-A"),
             ["type": "conversation_submit_steered", "agent_id": "ag-1", "request_id": "req-1",
              "text": "steer", "expected_turn_id": "turn-known", "expected_session_id": "native-A", "ui": true]),
            (.conversationUnqueue(agentId: "ag-1", queuedId: "user-2"),
             ["type": "conversation_unqueue", "agent_id": "ag-1", "queued_id": "user-2"]),
            (.conversationCompact(agentId: "ag-1"), ["type": "conversation_compact", "agent_id": "ag-1"]),
            (.conversationRetry(agentId: "ag-1"), ["type": "conversation_retry", "agent_id": "ag-1"]),
            (.conversationReviewSources(agentId: "ag-1"), ["type": "conversation_review_sources", "agent_id": "ag-1"]),
            (
                .conversationComputer(agentId: "ag-1", after: "7"),
                ["type": "conversation_computer", "agent_id": "ag-1", "after": "7"]
            ),
            (.conversationComputer(agentId: "ag-1", after: nil), ["type": "conversation_computer", "agent_id": "ag-1"]),
            (.conversationPlan(agentId: "ag-1", requestId: "person:plan:rq-1"),
             ["type": "conversation_plan", "agent_id": "ag-1", "request_id": "person:plan:rq-1"]),
            (.conversationSigned(agentId: "ag-1", requestId: "person:signed:rq-1"),
             ["type": "conversation_signed", "agent_id": "ag-1", "request_id": "person:signed:rq-1"]),
            (.conversationSign(agentId: "ag-1", requestId: "person:signed:rq-1", allow: "once", key: "BK_z", signature: "rnpv"),
             ["type": "conversation_sign", "agent_id": "ag-1", "request_id": "person:signed:rq-1", "allow": "once",
              "key": "BK_z", "signature": "rnpv"]),
            (.ownToolPhoneConnect(entry: "thirdhand", key: "BK_z", name: "phone"),
             ["type": "own_tool_phone_connect", "entry": "thirdhand", "key": "BK_z", "name": "phone"]),
            (.ownToolPhones(entry: "thirdhand"), ["type": "own_tool_phones", "entry": "thirdhand"]),
            // CX-H: AgentConversation.fetchAttachment reads a generated image's bytes this way.
            (.conversationAttachmentRead(agentId: "ag-1", itemId: "img-1", attachmentIndex: 0, offset: 65536),
             ["type": "conversation_attachment_read", "agent_id": "ag-1", "item_id": "img-1",
              "attachment_index": 0, "offset": 65536]),
        ]

        for (request, expected) in cases {
            #expect(try wire(request) == expected)
        }
    }

    /// Review… on the Mac and iPad lists what the daemon reports (protocol 20), as the iPhone does.
    @Test func givenTheDaemonsReviewSourcesShouldDecodeThemForThePicker() throws {
        let json = #"""
            {"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":2,"added":10,"removed":3},
             "base_branch":"main","branches":["main","origin/main"],
             "commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}
            """#
        guard case .conversationReviewSources(let reply) = try JSONDecoder().decode(DaemonResponse.self, from: Data(json.utf8))
        else { Issue.record("not decoded as review sources"); return }
        let source = reply.source(nowMs: 1_796_615_396_000)
        #expect(source.recordedBase == "main")
        #expect(source.branches == ["main", "origin/main"])
        #expect(source.commits.map(\.sha) == ["fb71e83d218b0a365c059d9f7c0daa7dba2c685c"])
        #expect(source.uncommitted == .init(files: 2, added: 10, removed: 3))
    }

    @MainActor
    @Test func givenADisconnectedSendShouldReportFailureWithoutChangingTheDraft() async {
        let conversation = AgentConversation(agentId: "ag-1")
        let original = "  Read @notes.md "
        conversation.draft = original

        let accepted = await conversation.send(
            text: original, attachments: [ConversationAttachment(path: "/u/a.png", mime: "image/png", name: "a.png")],
            mentions: [.init(path: "notes.md")])

        #expect(!accepted)
        #expect(conversation.draft == original)
        #expect(conversation.error == "Not connected to PurePoint.")
    }

    @Test func givenConversationResponsesShouldParseThroughTheDaemonClient() {
        let subscribed = DaemonClient.parse(Data(#"{"type":"conversation_subscribed","snapshot":\#(Self.snapshot)}"#.utf8))
        let update = DaemonClient.parse(
            Data(#"{"type":"conversation_update","agent_id":"ag-1","revision":4,"event":{"type":"turn_started","turn_id":"turn-2"}}"#.utf8))

        guard case .conversationSubscribed(let snapshot) = subscribed else {
            Issue.record("expected conversationSubscribed, got \(subscribed)")
            return
        }
        #expect(snapshot.agentId == "ag-1")
        guard case .conversationUpdate(let agentId, let revision, .turnStarted(let turnId, _)) = update else {
            Issue.record("expected conversationUpdate, got \(update)")
            return
        }
        #expect(agentId == "ag-1")
        #expect(revision == 4)
        #expect(turnId == "turn-2")
    }

    @Test func givenAChatAgentInAStatusReportShouldBeMarkedAsChat() {
        let json = Data(
            #"{"type":"status_report","worktrees":[],"agents":[{"id":"ag-1","name":"a","status":"running","mode":"chat"},{"id":"ag-2","name":"b","status":"running"}]}"#
                .utf8)

        guard case .statusReport(_, let agents) = DaemonClient.parse(json) else {
            Issue.record("expected statusReport")
            return
        }
        #expect(agents.map(\.mode) == ["chat", nil])
    }

    // MARK: - The shared stream

    /// The one stream every client is tested against. The daemon's tests build
    /// it from recorded agent sessions and fail when the file is out of date
    /// (crates/pu-core/src/conversation/replay.rs); the Windows app replays the
    /// same file (ui/src/model/conversation.test.ts).
    private struct SharedStream: Decodable {
        struct Update: Decodable {
            let revision: Int
            /// When the daemon applied it: the client stamps what the daemon stamps.
            let event: ConversationEvent

            private enum CodingKeys: String, CodingKey {
                case revision, event
            }
        }
        let initial: ConversationSnapshot
        let updates: [Update]
        let final: ConversationSnapshot
    }

    private func sharedStream() throws -> SharedStream {
        let repository = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent()
        let file = repository.appendingPathComponent("crates/pu-core/tests/fixtures/conversation/shared-stream.json")
        return try JSONDecoder().decode(SharedStream.self, from: Data(contentsOf: file))
    }

    @Test func givenTheSharedStreamFoldedAsOneBatchShouldArriveAtTheSnapshotTheDaemonHolds() throws {
        let stream = try sharedStream()
        var snapshot = stream.initial

        snapshot.apply(events: stream.updates.map(\.event))
        snapshot.revision = stream.updates.last?.revision ?? snapshot.revision

        #expect(snapshot == stream.final)
    }

    @Test func givenEveryUpdateOfTheSharedStreamShouldArriveAtTheSnapshotTheDaemonHolds() throws {
        let stream = try sharedStream()
        var snapshot = stream.initial

        for update in stream.updates {
            snapshot.apply(update.event)
            snapshot.revision = update.revision
        }

        #expect(snapshot == stream.final)
        #expect(snapshot.turn?.id == "turn-v17")
        #expect(snapshot.turn?.usage?.total?.outputTokens == 400)
        #expect(snapshot.turn?.endedAtMs != nil)
        #expect(!snapshot.capabilities.questions)
        #expect(snapshot.capabilities.setModel && snapshot.capabilities.steer && snapshot.capabilities.cost)
    }

    @Test func givenTheSharedStreamShouldHoldEveryProtocol17Shape() throws {
        let stream = try sharedStream()
        let final = stream.final

        #expect(final.thread.agentVersion == nil)
        #expect(final.session.title == "Parser cleanup")
        #expect(final.session.currentModel == "claude-sonnet-5-5")
        #expect(final.session.commands.map(\.kind) == ["command", "skill", "agent"])
        #expect(final.session.commands[0].argumentHint == "<branch>")
        #expect(final.session.models.map(\.id) == ["claude-opus-5-5", "claude-sonnet-5-5"])
        #expect(final.session.modes.count == 2)
        #expect(final.session.usage?.contextWindow == 200_000)
        #expect(final.session.usage?.cost == ConversationCost(amount: 0.061, currency: "USD"))
        #expect(final.session.usage?.last?.outputTokens == 225)
        #expect(final.session.rateLimit?.status == "warning")
        #expect(final.session.rateLimit?.utilization == 0.93)
        #expect(final.session.mcpServers.map(\.status) == ["connected", "failed", "needs_auth"])
        #expect(final.session.account?.plan == "Max")
        #expect(final.queued.map(\.text) == ["then run the linter"])
        #expect(final.queued.map(\.state) == ["handed_over"])
        let child = try #require(final.items.first { $0.parentItemId != nil })
        #expect(child.parentItemId == "v17:agent")
        let edit = try #require(final.items.first { $0.id == "v17:edit" })
        #expect(edit.startedAtMs == 500)
        guard case .fileChange(let changes) = edit.body else {
            Issue.record("expected a file change, got \(edit.body)")
            return
        }
        #expect(changes[0].hunks[0].oldStart == 12)
        #expect(changes[0].hunks[0].oldLines == 2 && changes[0].hunks[0].newLines == 2)
        let bodies = final.items.map(\.body)
        #expect(
            bodies.contains(
                .compaction(
                    summary: "Parser work so far",
                    stats: ConversationCompactionStats(
                        trigger: "auto", tokensBefore: 165_200, tokensAfter: 13_600, durationMs: 24_000))))
        #expect(final.session.usage?.compactAt == 167_000)
        #expect(bodies.contains(.subagent(title: "Explore the parser", agent: "Explore")))
        #expect(
            bodies.contains {
                if case .webSearch(_, let results) = $0 { results.count == 2 } else { false }
            })
        #expect(final.turn?.startedAtMs ?? 0 > 0)
    }

    // MARK: - Protocol 17

    @Test func givenAProtocol16SnapshotShouldDecodeWithNoSessionQueueOrNewerCapabilities() throws {
        let snapshot = try decodeSnapshot()

        #expect(snapshot.session == ConversationSessionInfo())
        #expect(snapshot.queued.isEmpty)
        #expect(!snapshot.capabilities.setModel && !snapshot.capabilities.attachments)
        #expect(snapshot.items[0].startedAtMs == nil)
        #expect(snapshot.turn?.startedAtMs == 1)
    }

    @Test func givenAPartialSessionUpdateShouldChangeOnlyTheFieldsItNames() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(
            try event(
                #"{"type":"session_info","session":{"title":"Fix it","current_model":"opus","models":[{"id":"opus","label":"Opus"}]}}"#
            ))
        snapshot.apply(try event(#"{"type":"session_info","session":{"current_model":"sonnet"}}"#))

        #expect(snapshot.session.title == "Fix it")
        #expect(snapshot.session.currentModel == "sonnet")
        #expect(snapshot.session.models.map(\.label) == ["Opus"])
    }

    @Test func givenQueuedSendersShouldLabelOnlyExplicitUISubmissionsAsYou() throws {
        let json = #"""
        [
          {"id":"legacy","text":"unattributed"},
          {"id":"ui","text":"from a UI","sender":{"source":"ui"}},
          {"id":"agent","text":"from an agent","sender":{"source":"managed_agent","name":"Builder"}}
        ]
        """#
        let queued = try JSONDecoder().decode([ConversationQueuedMessage].self, from: Data(json.utf8))
        #expect(queued.map(\.senderLabel) == ["Unattributed", "You", "Builder"])
    }

    @Test func givenQueuedMessagesShouldKeepOrderReplaceByIdAndDropUnqueued() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(try event(#"{"type":"queued","message":{"id":"q1","text":"one"}}"#))
        snapshot.apply(try event(#"{"type":"queued","message":{"id":"q2","text":"two"}}"#))
        snapshot.apply(
            try event(#"{"type":"queued","message":{"id":"q1","text":"one, edited","state":"handed_over"}}"#))
        snapshot.apply(try event(#"{"type":"unqueued","id":"q2"}"#))

        #expect(snapshot.queued.map(\.id) == ["q1"])
        #expect(snapshot.queued[0].text == "one, edited")
        #expect(snapshot.queued[0].state == "handed_over")
    }

    @Test func givenASparseItemUpdateShouldPreserveOnlyTheDaemonTimesItAlreadyReceived() throws {
        var snapshot = try decodeSnapshot()
        let item = { (text: String, status: String, timing: String) in
            try self.event(
                #"{"type":"item","item":{"id":"m1","status":"\#(status)","type":"assistant_message","#
                    + #""text":"\#(text)"\#(timing)}}"#)
        }

        snapshot.apply(try item("he", "running", #","started_at_ms":10"#))
        snapshot.apply(try item("hel", "running", ""))
        let running = try #require(snapshot.items.last)
        snapshot.apply(try item("hello", "completed", #","ended_at_ms":30"#))
        snapshot.apply(try item("hello!", "completed", ""))

        #expect(running.startedAtMs == 10)
        #expect(running.endedAtMs == nil)
        #expect(snapshot.items.last?.startedAtMs == 10)
        #expect(snapshot.items.last?.endedAtMs == 30)
    }

    @Test func givenATurnThatEndsShouldStampTheItemsItClosesAndKeepItsUsage() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(
            try event(
                #"{"type":"turn_ended","turn_id":"turn-1","status":"completed","ended_at_ms":9,"usage":{"total":{"output_tokens":2},"#
                    + #""context_used":3,"cost":{"amount":0.5,"currency":"USD"}}}"#
            ))

        #expect(snapshot.items[1].status == .completed)
        #expect(snapshot.items[1].endedAtMs == 9)
        #expect(snapshot.turn?.endedAtMs == 9)
        #expect(snapshot.turn?.usage?.cost?.amount == 0.5)
        #expect(snapshot.turn?.usage?.total?.outputTokens == 2)
    }

    @Test func givenTheNewerItemBodiesShouldDecodeAndIgnoreText() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(
            try event(
                #"{"type":"item","item":{"id":"w","status":"running","type":"web_search","query":"serde","results":[{"title":"Serde","url":"https://serde.rs"}]}}"#
            ))
        snapshot.apply(try event(#"{"type":"text_delta","item_id":"w","text":"x"}"#))

        #expect(
            snapshot.items.last?.body
                == .webSearch(
                    query: "serde", results: [ConversationWebResult(title: "Serde", url: "https://serde.rs")]))
    }

    @Test func givenTheSharedStreamShouldKnowEveryEventInIt() throws {
        let stream = try sharedStream()

        let unknown = stream.updates.filter {
            if case .unknown = $0.event { return true }
            return false
        }

        #expect(unknown.isEmpty)
        #expect(!stream.updates.isEmpty)
    }

    // MARK: - Starting, failures, health

    @Test func givenATurnThatStartsShouldBeStartingUntilTheAgentTakesTheMessage() throws {
        var snapshot = try decodeSnapshot()

        snapshot.apply(try event(#"{"type":"turn_started","turn_id":"turn-2"}"#))
        #expect(snapshot.isStarting)

        snapshot.apply(try event(#"{"type":"turn_acknowledged","turn_id":"turn-2"}"#))
        #expect(!snapshot.isStarting)
        #expect(snapshot.isRunning)
    }

    @Test func givenASnapshotFromADaemonThatDoesNotSayShouldTreatTheTurnAsTaken() throws {
        let snapshot = try decodeSnapshot()

        #expect(snapshot.turn?.acknowledged == true)
        #expect(snapshot.omittedItems == 0)
    }

    @Test func givenATurnRefusedForAUsageLimitShouldSayWhichAgentAndThatItResets() {
        let turn = ConversationTurn(
            id: "t", status: "failed", error: "limit reached", failure: "usage_limit", retryAtMs: 10_000)

        let text = turn.failureText(agentName: "Claude Code", now: Date(timeIntervalSince1970: 5))

        #expect(text?.hasPrefix("Claude Code has reached its usage limit. It resets ") == true)
        #expect(text?.hasSuffix("limit reached") == true)
    }

    @Test func givenAResetTimeAlreadyPastShouldNotPromiseAReset() {
        let turn = ConversationTurn(id: "t", status: "failed", failure: "usage_limit", retryAtMs: 1_000)

        let text = turn.failureText(agentName: "Codex", now: Date(timeIntervalSince1970: 5))

        #expect(text == "Codex has reached its usage limit. The turn failed.")
    }

    @Test func givenASignInFailureShouldSayToSignInAndSendAgain() {
        let turn = ConversationTurn(id: "t", status: "failed", error: "401", failure: "auth")

        #expect(
            turn.failureText(agentName: "Codex")
                == "Codex is not signed in. Sign in from a terminal, then send the message again. 401")
    }

    @Test func givenATurnThatDidNotFailShouldSayNothing() {
        #expect(ConversationTurn(id: "t", status: "interrupted").failureText(agentName: "Codex") == nil)
    }

    @Test func givenAgentHealthShouldSayWhatEachAgentCanDoHere() {
        let chat = AgentHealth(agent: "claude", installed: true, version: "2.1.333", signedIn: true, chat: "supported")
        let old = AgentHealth(agent: "claude", installed: true, version: "0.2.9", chat: "unsupported")
        let missing = AgentHealth(agent: "codex", installed: false, chat: "unknown")

        #expect(chat.summary == "Version 2.1.333 · signed in · opens as a chat")
        #expect(old.summary == "Version 0.2.9 · too old to open as a chat, so it opens in a terminal")
        #expect(missing.summary == "Not installed")
    }

    @Test func givenAnAgentHealthReportShouldParseThroughTheDaemonClient() {
        let json = Data(
            #"{"type":"agent_health_report","agents":[{"agent":"claude","installed":true,"version":"2.1.333","signed_in":true,"chat":"supported"},{"agent":"codex","installed":false,"chat":"unknown"}]}"#
                .utf8)

        guard case .agentHealthReport(let agents) = DaemonClient.parse(json) else {
            Issue.record("expected agentHealthReport")
            return
        }
        #expect(agents.map(\.agent) == ["claude", "codex"])
        #expect(agents[0].signedIn == true)
        #expect(agents[1].signedIn == nil)
    }

    // MARK: - Requests

    private func encoded(_ request: DaemonRequest) throws -> [String: Any] {
        try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: Any])
    }

    @Test func givenASpawnThatPrefersAChatShouldSayOnlyThatAndLeaveTheChoiceToTheDaemon() throws {
        let preferred = try encoded(.spawn(projectRoot: "/p", prompt: "go", preferChat: true))
        let plain = try encoded(.spawn(projectRoot: "/p", prompt: "go"))

        #expect(preferred["prefer_chat"] as? Bool == true)
        #expect(preferred["mode"] == nil)
        #expect(plain["prefer_chat"] == nil)
    }

    @Test func givenAStoredOptOutShouldEncodeAnExplicitTerminalMode() throws {
        let enabled = AgentChatPreference.spawnMode(enabled: true)
        let disabled = AgentChatPreference.spawnMode(enabled: false)
        #expect(enabled == nil)
        #expect(disabled == "terminal")
        let request = try encoded(.spawn(projectRoot: "/project", prompt: "", mode: disabled))
        #expect(request["mode"] as? String == "terminal")
    }

    @Test func givenASubscriptionWithALimitShouldAskForOnlyTheNewestItems() throws {
        let limited = try encoded(.conversationSubscribe(agentId: "ag-1", limit: 400))
        let whole = try encoded(.conversationSubscribe(agentId: "ag-1"))

        #expect(limited["limit"] as? Int == 400)
        #expect(whole["limit"] == nil)
    }
}

// MARK: - The Mac host end to end (CX-D, CX-H)

/// `AgentConversation`'s own glue against a recording daemon: Review… asks the daemon for its
/// sources and the picker opens on them; a generated image's bytes come back through
/// one `conversation_attachment_read`.
@MainActor
struct AgentConversationHostTests {
    @Test func givenADaemonShouldAskItForReviewSourcesAndReadImageBytes() async throws {
        let daemon = RoutingDaemon(replies: [
            "conversation_review_sources": [#"""
                {"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":2,"added":10,"removed":3},
                 "base_branch":"main","branches":["main","origin/main"],
                 "commits":[{"sha":"fb71e83d218b0a365c059d9f7c0daa7dba2c685c","title":"Change add","author":"Ada","at_ms":1796615396000}]}}
                """#.replacingOccurrences(of: "\n", with: "")],  // one JSON line, as the daemon frames it
            "conversation_attachment_read": [
                #"{"type":"conversation_attachment_data","data_base64":"AQID"}"#,
            ],
        ])
        let client = DaemonClient(socketPath: "/tmp/pu-host-test.sock", transport: daemon)
        let conversation = AgentConversation(agentId: "ag-1")
        // A host git can't reach: the daemon's answer is the only source.
        conversation.workspace = AgentChatWorkspace(
            root: "/work/chat", projectRoot: "/work", host: UnavailableProjectHost(), client: client, baseBranch: "main")
        conversation.start(client: client)
        defer { conversation.stop() }

        let found = await conversation.reviewSource()
        let source = try #require(found)
        #expect(source.recordedBase == "main")
        #expect(source.branches == ["main", "origin/main"])
        #expect(source.commits.map(\.shortSha) == ["fb71e83"])
        #expect(source.uncommitted == .init(files: 2, added: 10, removed: 3))
        var picker = AgentChatReviewPicker(source: source)
        #expect(picker.kind == .baseBranch)
        #expect(picker.target == .baseBranch("main"))
        picker.kind = .commit
        #expect(picker.target == .commit(sha: "fb71e83d218b0a365c059d9f7c0daa7dba2c685c", title: "Change add"))

        let bytes = await conversation.fetchAttachment(itemId: "img-1", index: 0)
        #expect(bytes == Data([1, 2, 3]))

        let sent = daemon.requests.filter { $0["type"] as? String != "conversation_subscribe" }
        #expect(sent.map { $0["type"] as? String } == [
            "conversation_review_sources", "conversation_attachment_read",
        ])
        #expect(sent.allSatisfy { $0["agent_id"] as? String == "ag-1" })
        #expect(sent.dropFirst().map { $0["item_id"] as? String } == ["img-1"])
        #expect(sent.dropFirst().map { $0["attachment_index"] as? Int } == [0])
        #expect(sent.dropFirst().map { $0["offset"] as? Int } == [0])
    }
}

/// A chat whose opening is ended (the device's memory went to another it opened) opens again by
/// itself, after a pause.
struct ConversationSubscriptionTests {
    @Test(.timeLimit(.minutes(1))) func givenAnEndedOpeningShouldOpenAgainByItselfAfterAPause() async throws {
        let snapshot = #"{"schema_version":1,"agent_id":"ag-1","revision":3,"thread":{"driver":"claude"},"#
            + #""capabilities":{"streaming":true,"interrupt":true,"approvals":true,"questions":true,"resume":true},"#
            + #""items":[],"requests":[]}"#
        let daemon = RoutingDaemon(replies: ["conversation_subscribe": [
            #"{"type":"error","code":"OPENING_ENDED","message":"open it again"}"#,
            #"{"type":"conversation_subscribed","snapshot":\#(snapshot)}"#,
        ]])
        let client = DaemonClient(socketPath: "/tmp/pu-host-test.sock", transport: daemon)
        let subscription = DaemonConversationSubscription(agentId: "ag-1", client: client)
        let (shown, continuation) = AsyncStream.makeStream(of: Result<Int, ConversationSubscriptionError>.self)
        let began = ContinuousClock.now
        let following = Task {
            await subscription.start(
                onSnapshot: { continuation.yield(.success($0.revision)) },
                onEvents: { _, _ in },
                onUnavailable: { continuation.yield(.failure(.refused($0))) })
        }

        var results = shown.makeAsyncIterator()
        let first = await results.next()
        #expect(try first?.get() == 3)
        #expect(ContinuousClock.now - began >= .milliseconds(500))
        #expect(daemon.requests.count == 2)

        await subscription.stop()
        following.cancel()
    }
}

/// A daemon that answers each request by its type, in order, and records every request. The
/// conversation's live subscription stream is held open, as the daemon does, once what is scripted
/// for it was said.
private final class RoutingDaemon: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var replies: [String: [String]]
    private var recorded: [[String: Any]] = []
    var requests: [[String: Any]] { lock.withLock { recorded } }

    init(replies: [String: [String]]) { self.replies = replies }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        RoutingStream(daemon: self)
    }

    /// The reply line, or nil to hold the stream open (a subscription).
    fileprivate func answer(_ request: Data) -> Data? {
        lock.withLock {
            let object = (try? JSONSerialization.jsonObject(with: request) as? [String: Any]) ?? [:]
            recorded.append(object)
            let type = object["type"] as? String ?? ""
            if type == "conversation_subscribe", replies[type]?.isEmpty ?? true { return nil }
            guard var queue = replies[type], !queue.isEmpty else {
                return Data(#"{"type":"error","code":"NOT_FOUND","message":"unscripted"}"#.utf8) + [0x0A]
            }
            let line = queue.removeFirst()
            replies[type] = queue
            return Data(line.utf8) + [0x0A]
        }
    }
}

private final class RoutingStream: DaemonByteStream, @unchecked Sendable {
    private let daemon: RoutingDaemon
    private let lock = NSLock()
    private var pending: [Data] = []
    private var buffer = Data()
    private var closed = false

    init(daemon: RoutingDaemon) { self.daemon = daemon }

    func send(_ data: Data) async throws {
        lock.withLock {
            buffer.append(data)
            while let newline = buffer.firstIndex(of: 0x0A) {
                if let reply = daemon.answer(buffer[..<newline]) { pending.append(reply) }
                buffer = Data(buffer[buffer.index(after: newline)...])
            }
        }
    }

    func receive() async throws -> Data {
        while true {
            let next: Data? = try lock.withLock {
                if closed { throw DaemonClientError.eof }
                return pending.isEmpty ? nil : pending.removeFirst()
            }
            if let next { return next }
            try await Task.sleep(nanoseconds: 20_000_000)
        }
    }

    func close() { lock.withLock { closed = true } }
}

/// The shared sender-label table (docs/reference/fixtures/sender-labels), which the Windows vitest
/// (senderLabelFixture.test.ts) loads too.
struct SenderLabelFixtureTests {
    static let url = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/sender-labels/sender-labels.json")

    @Test func givenTheSharedSenderCasesShouldLabelThemLikeWindows() throws {
        let fixture = try #require(
            JSONSerialization.jsonObject(with: Data(contentsOf: Self.url)) as? [String: Any])
        let roster = try #require(fixture["roster"] as? [String: String])
        let cases = try #require(fixture["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for senderCase in cases {
            let name = senderCase["name"] as? String ?? "?"
            var message: [String: Any] = ["id": "q", "text": "hi", "state": "held"]
            if let sender = senderCase["sender"] as? [String: Any] { message["sender"] = sender }
            let queued = try JSONDecoder().decode(
                ConversationQueuedMessage.self, from: JSONSerialization.data(withJSONObject: message))
            #expect(queued.sender?.label(meshMemberNames: roster) == senderCase["label"] as? String, "\(name)")
            #expect(queued.senderLabel(meshMemberNames: roster) == senderCase["queuedLabel"] as? String, "\(name)")
        }
    }

    @Test func givenNoRosterAMeshPeerShouldNotShowItsMemberID() {
        let sender = ConversationSender(source: "mesh_peer", machine: "m-studio")
        #expect(sender.label == "from another machine")
    }
}
