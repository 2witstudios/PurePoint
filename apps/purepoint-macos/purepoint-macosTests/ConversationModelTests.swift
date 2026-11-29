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

    @Test func givenADecisionShouldEncodeOnlyWhatWasChosen() throws {
        let allow = try JSONEncoder().encode(ConversationDecision(optionId: "allow"))
        let answer = try JSONEncoder().encode(ConversationDecision(answers: ["q0": ["Stay"]]))

        #expect(String(decoding: allow, as: UTF8.self) == #"{"option_id":"allow"}"#)
        #expect(String(decoding: answer, as: UTF8.self) == #"{"answers":{"q0":["Stay"]}}"#)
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
        guard case .conversationUpdate(let agentId, let revision, .turnStarted(let turnId)) = update else {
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
}
