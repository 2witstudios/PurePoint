import Foundation
import Testing

@testable import PurePoint

/// "Which of these are yours?" (HAND-5.15), for agents of which nobody knows who is behind them.
@MainActor
struct WhoseAgentsTests {
    private static let cart = #"{"id":"ag-1","name":"Fix the cart","project":"shop"}"#
    private static let shell = #"{"id":"ag-2","name":"zsh","terminal":true,"from":"laptop"}"#

    private static func reply(_ agents: [String], lost: Bool = false) throws -> DaemonResponse {
        let line = #"{"type":"agents_whose","agents":[\#(agents.joined(separator: ","))],"lost":\#(lost)}"#
        return try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
    }

    /// Reads once what is there.
    private func read(_ state: WhoseAgentsState) async {
        let reading = Task { await state.follow(every: .seconds(60)) }
        while state.current == nil { await Task.yield() }
        reading.cancel()
        await reading.value
    }

    @Test func oneAgentNobodyKnowsIsAskedAboutUntilThePersonAnswers() async throws {
        var sent: [String] = []
        let state = WhoseAgentsState { request in
            sent.append(String(decoding: try JSONEncoder().encode(request), as: UTF8.self))
            if case .agentsSayWhose(let mine, let notMine) = request {
                #expect(mine == ["ag-1"] && notMine == ["ag-2"])
                return try Self.reply([])
            }
            return try Self.reply([Self.cart, Self.shell])
        }
        await read(state)
        let open = try #require(state.open)
        #expect(open.why == WhoseWords.unknown)
        #expect(open.agents.map(\.about) == ["Agent · shop · ag-1", "Terminal · Home · started from laptop · ag-2"])
        // Nothing is chosen for them.
        #expect(state.chosen.isEmpty && open.answer(0) == "None of These Are Mine")
        #expect(open.answer(1) == "The Chosen Ones Are Mine" && open.answer(2) == "These Are All Mine")
        state.chosen = ["ag-1"]
        await state.answer()
        #expect(state.open == nil && state.failure == nil)
        #expect(sent.count == 2 && sent[1].contains("agents_say_whose") && sent[1].contains("not_mine"))
    }

    @Test func aDeviceThatIsNotConfirmedSaysWhatToDoFirst() async throws {
        let says = "Confirm iPad on studio first"
        let line = #"{"type":"agents_whose","agents":[\#(Self.cart)],"lost":false,"confirm_first":"\#(says)"}"#
        let reply = try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
        let state = WhoseAgentsState { _ in reply }
        await read(state)
        #expect(state.open?.confirmFirst == says)
    }

    @Test func oneThatTheySaidIsNotTheirsTheyCanTakeBack() async throws {
        var sent: [DaemonRequest] = []
        let line = #"{"type":"agents_whose","agents":[],"not_mine":[\#(Self.cart)],"lost":false}"#
        let reply = try JSONDecoder().decode(DaemonResponse.self, from: Data(line.utf8))
        let state = WhoseAgentsState { request in
            sent.append(request)
            if case .agentsSayWhose = request { return try Self.reply([]) }
            return reply
        }
        await read(state)
        let said = try #require(state.open?.notMine?.first)
        // Nothing is asked, so there is nothing to answer.
        await state.answer()
        #expect(sent.count == 1)
        await state.takeBack(said)
        guard case .agentsSayWhose(let mine, let notMine) = try #require(sent.last) else {
            Issue.record("it said nothing")
            return
        }
        #expect(mine == ["ag-1"] && notMine.isEmpty && state.open == nil)
    }

    @Test func oneSaidOnAPhoneThatCountsNoMoreSaysSo() throws {
        let line = #"{"id":"ag-1","name":"cart","said_on":"old iPhone"}"#
        let agent = try JSONDecoder().decode(WhoseAgent.self, from: Data(line.utf8))
        #expect(agent.about.contains("yours on old iPhone, which can’t answer for you now"))
    }

    @Test func oneThatIsAskedAboutAgainIsNotChosenAlready() async throws {
        let state = WhoseAgentsState { _ in try Self.reply([Self.cart]) }
        await read(state)
        state.chosen = ["ag-1"]
        await state.answer()
        #expect(state.open != nil && state.chosen.isEmpty)
    }

    @Test func nothingIsAskedWhileEveryAgentIsKnown() async throws {
        let state = WhoseAgentsState { _ in try Self.reply([]) }
        await read(state)
        #expect(state.open == nil)
    }

    @Test func aLostNoteIsSaid() async throws {
        let state = WhoseAgentsState { _ in try Self.reply([Self.cart], lost: true) }
        await read(state)
        #expect(state.open?.why == WhoseWords.lost)
    }

    @Test func anAnswerThatIsNotTakenLeavesTheQuestionAndSaysWhy() async throws {
        let state = WhoseAgentsState { request in
            guard case .agentsSayWhose = request else { return try Self.reply([Self.cart]) }
            return .error(code: "IO_ERROR", message: "The disk is full.", detail: nil)
        }
        await read(state)
        await state.answer()
        #expect(state.open != nil && state.failure?.contains("The disk is full.") == true)
        #expect(!state.isSaving)
    }
}
