import SwiftUI
import XCTest

@testable import PurePoint

private func answer(_ json: String) throws -> ChatComputerAnswer {
    try JSONDecoder().decode(ChatComputerAnswer.self, from: Data(json.utf8))
}

private let ask = #""level":{"trust":"ask","computer":"full","role":"app-release"}"#

/// What a chat's header says of the apps on the computer (HAND-5.7).
@MainActor
final class AgentChatComputerTests: XCTestCase {
    private struct Lost: Error {}

    /// The daemon's answers in order; the last question stays open.
    private final class Daemon {
        var answers: [Result<ChatComputerAnswer?, any Error>]
        private(set) var asked: [String?] = []
        init(_ answers: [Result<ChatComputerAnswer?, any Error>]) { self.answers = answers }

        func ask(_ after: String?) async throws -> ChatComputerAnswer? {
            asked.append(after)
            if answers.isEmpty { try await Task.sleep(for: .seconds(60)) }
            return try answers.removeFirst().get()
        }
    }

    private func until(_ what: String, _ holds: () -> Bool) async {
        for _ in 0..<500 where !holds() { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(holds(), what)
    }

    func testTheLevelSaysWhy() throws {
        let level = try XCTUnwrap(answer(#"{"revision":"1",\#(ask),"using":[]}"#).level)
        XCTAssertEqual(
            level.why(on: "this Mac"),
            "This Mac allows Full, and the role app-release Ask me first. The stricter one counts.")
        XCTAssertEqual(
            level.why(on: "studio"),
            "studio allows Full, and the role app-release Ask me first. The stricter one counts.")
        XCTAssertEqual(ComputerLevel(trust: .full, computer: .full).why(on: "studio"), "That is the level of studio.")
    }

    func testItAsksAgainWithWhatItWasTold() async throws {
        let daemon = Daemon([
            .success(try answer(#"{"revision":"1",\#(ask),"using":[]}"#)),
            .success(try answer(#"{"revision":"2",\#(ask),"using":[{"app":"Safari"},{"app":"Notes","machine":"studio"}]}"#)),
        ])
        let computer = AgentChatComputer()
        let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
        await until("asks a third time") { daemon.asked.count == 3 }
        task.cancel()
        XCTAssertEqual(daemon.asked, [nil, "1", "2"])
        XCTAssertEqual(computer.shownLevel?.trust, .ask)
        XCTAssertEqual(computer.appsInUse, "Safari on this Mac and Notes on studio")
    }

    /// Between two steps the line stays; after the last it goes.
    func testTheLineStaysAMoment() async throws {
        let used = try answer(#"{"revision":"1",\#(ask),"using":[{"app":"Safari"}]}"#)
        let idle = try answer(#"{"revision":"2",\#(ask),"using":[]}"#)
        let daemon = Daemon([.success(used), .success(idle)])
        let computer = AgentChatComputer(stays: .milliseconds(300))
        let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
        await until("both are told") { daemon.asked.count == 3 }
        XCTAssertEqual(computer.appsInUse, "Safari on this Mac")
        await until("it goes") { computer.appsInUse == nil }
        XCTAssertEqual(computer.shownLevel?.trust, .ask)
        task.cancel()
    }

    func testAnAppThatIsNotToldStopsAsking() async throws {
        let daemon = Daemon([.success(nil)])
        let computer = AgentChatComputer()
        await computer.follow("ag-1", on: "studio", ask: daemon.ask)
        XCTAssertEqual(daemon.asked, [nil])
        XCTAssertNil(computer.shownLevel)
    }

    func testALostConnectionIsAskedAnewFromTheStart() async throws {
        let first = try answer(#"{"revision":"1",\#(ask),"using":[{"app":"Safari"}]}"#)
        let daemon = Daemon([.success(first), .failure(Lost()), .success(first)])
        let computer = AgentChatComputer(again: .milliseconds(100))
        let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
        await until("the connection is lost") { daemon.asked.count == 2 && computer.level == nil }
        XCTAssertNil(computer.appsInUse, "it doesn't say what it can't know")
        await until("it is back") { computer.shownLevel != nil }
        XCTAssertEqual(daemon.asked.prefix(3), [nil, "1", nil])
        task.cancel()
    }

    func testAnotherAgentStartsWithNothingShown() async throws {
        let first = try answer(#"{"revision":"1",\#(ask),"using":[{"app":"Safari"}]}"#)
        let daemon = Daemon([.success(first)])
        let computer = AgentChatComputer()
        let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
        await until("the first is told") { computer.appsInUse != nil }
        task.cancel()
        await computer.follow("ag-2", on: "this Mac", ask: nil)
        XCTAssertNil(computer.level)
        XCTAssertNil(computer.appsInUse)
    }

    func testAtOffThereIsNothingToSay() async throws {
        let off = try answer(#"{"revision":"1","level":{"trust":"off","computer":"off"},"using":[]}"#)
        let daemon = Daemon([.success(off), .success(nil)])
        let computer = AgentChatComputer()
        let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
        await until("told") { daemon.asked.count == 2 }
        XCTAssertNil(computer.shownLevel)
        task.cancel()
    }

    /// It goes on when the level is Off or can't be promised: other tools ask too.
    func testNeverAsksIsSaidWhereTheLevelIs() async throws {
        let off = #""level":{"trust":"off","computer":"off"}"#
        for (level, never, headline) in [
            ("\(ask),", true, "Ask me first · Never asks"), ("\(ask),", false, "Ask me first"), ("\(off),", true, "Never asks"),
            ("", true, "Never asks"), ("", false, nil),
        ] {
            let daemon = Daemon([.success(try answer(#"{"revision":"1",\#(level)"using":[],"never_ask":\#(never)}"#))])
            let computer = AgentChatComputer()
            let task = Task { await computer.follow("ag-1", on: "this Mac", ask: daemon.ask) }
            await until("told") { daemon.asked.count == 2 }
            XCTAssertEqual(computer.headline, headline)
            task.cancel()
        }
    }

    /// A phone that isn't confirmed there shows it before it is asked, and no more once it is.
    func testItSaysWhatToConfirmFirstUntilItIsDone() async throws {
        let first = #""confirm_first":"Confirm Pocket on Desk first""#
        let daemon = Daemon([.success(try answer(#"{"revision":"1","using":[],\#(first)}"#))])
        let computer = AgentChatComputer()
        let task = Task { await computer.follow("ag-1", on: "Desk", ask: daemon.ask) }
        await until("told") { daemon.asked.count == 2 }
        XCTAssertEqual(computer.confirmFirst, "Confirm Pocket on Desk first")
        task.cancel()
        let after = Daemon([.success(try answer(#"{"revision":"2","using":[]}"#))])
        let next = Task { await computer.follow("ag-1", on: "Desk", ask: after.ask) }
        await until("told again") { after.asked.count == 2 }
        XCTAssertNil(computer.confirmFirst)
        next.cancel()
    }

    /// Beside a question at the computer itself, the person confirms the phone they tried from.
    func testWhoCouldNotAnswerIsConfirmedByItsID() async {
        let confirming = AgentChatConfirming()
        let phone = AgentChatConfirming.Offer(id: "d-1", name: "Pocket", kind: "Phone or tablet", notes: [], means: "It can answer.")
        var asked: [String] = []
        var answers: [String?] = ["The disk is full.", nil]
        confirming.confirm = {
            asked.append($0)
            return answers.removeFirst()
        }
        XCTAssertEqual(AgentChatConfirming.says(phone), "“Pocket” can’t answer this for you until you confirm it here.")
        await confirming.confirm(phone)
        XCTAssertEqual(confirming.failure, "The disk is full.")
        await confirming.confirm(phone)
        XCTAssertNil(confirming.failure)
        XCTAssertEqual(asked, ["d-1", "d-1"])
        var refused: [String] = []
        confirming.notMine = {
            refused.append($0)
            return nil
        }
        await confirming.notMine(phone)
        XCTAssertEqual(refused, ["d-1"])
        XCTAssertEqual(asked.count, 2)
    }

    func testANarrowHeaderMovesTheLevelIntoMore() {
        func items(_ tier: AgentChatHeaderTier) -> [AgentChatHeaderOverflow.Item] {
            AgentChatHeaderOverflow(
                tier: tier, context: nil, cost: nil, plan: nil, shells: nil, computer: ("this Mac", "Ask me first")).items
        }
        XCTAssertEqual(items(.compact), [])
        XCTAssertEqual(items(.tight).first?.accessibilityLabel, "Apps on this Mac, Ask me first")
    }
}
