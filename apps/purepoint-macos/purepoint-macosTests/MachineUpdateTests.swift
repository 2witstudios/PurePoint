import Foundation
import Testing

@testable import PurePoint

// Updating another machine (C8): what its page says, against the tables Windows reads too
// (docs/reference/fixtures/machine-update), and how an update asked here is followed.

private func fixtureFile(_ name: String) throws -> Data {
    try Data(contentsOf: URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("docs/reference/fixtures/machine-update/\(name)"))
}

struct MachineUpdatePageFixtureTests {
    private struct Page: Decodable {
        struct Runs: Decodable { let agents: Int; let terminals: Int }
        struct Confirm: Decodable { let running: Runs?; let text: String }
        struct Unsaved: Decodable { let files: Int; let key: Bool; let text: String? }
        struct Shows: Decodable {
            struct Expect: Decodable { let text: String; let running: Bool; let again: Bool }
            let name: String
            let phase: UpdateState.Phase
            let from: String
            let to: String?
            let message: String?
            let updated_at: Int64
            let expect: Expect?
        }
        let now: Int64
        let words: [String: String]
        let confirm: [Confirm]
        let unsaved: [Unsaved]
        let shows: [Shows]
    }

    private func page() throws -> Page { try JSONDecoder().decode(Page.self, from: fixtureFile("page.json")) }

    @Test func givenItsWordsShouldBeTheOnesWindowsUses() throws {
        typealias Words = MachineUpdatePage.Words
        #expect(try page().words == [
            "downloading": Words.downloading, "installing": Words.installing, "restarting": Words.restarting,
            "done": Words.done, "current": Words.current, "failed": Words.failed, "again": Words.again,
            "starting": Words.starting, "started": Words.started, "silent": Words.silent, "installs": Words.installs,
            "agentOne": Words.agentOne, "agentMany": Words.agentMany, "terminalOne": Words.terminalOne,
            "terminalMany": Words.terminalMany, "unknownRuns": Words.unknownRuns,
            "unsavedFileOne": Words.unsavedFileOne, "unsavedFileMany": Words.unsavedFileMany,
            "unsavedKey": Words.unsavedKey,
        ])
    }

    @Test func givenWhatRunsThereShouldSayWhatHappensToIt() throws {
        for item in try page().confirm {
            let running = item.running.map { MachineUpdatePage.Running(agents: $0.agents, terminals: $0.terminals) }
            #expect(MachineUpdatePage.question(running, name: "studio") == item.text)
        }
    }

    @Test func givenUnsavedWorkShouldSayHowMuchAndWhere() throws {
        for item in try page().unsaved {
            #expect(MachineUpdatePage.unsaved(files: item.files, recoveryKey: item.key, name: "studio") == item.text)
        }
    }

    @Test func givenAnUpdateShouldSayHowItGoes() throws {
        let page = try page()
        for item in page.shows {
            let shown = MachineUpdatePage.shown(
                UpdateState(
                    id: "up-1", phase: item.phase, fromVersion: item.from, toVersion: item.to, message: item.message,
                    startedAt: item.updated_at, updatedAt: item.updated_at), now: page.now)
            #expect(shown?.text == item.expect?.text, "\(item.name)")
            #expect(shown?.running == item.expect?.running, "\(item.name)")
            #expect(shown?.again == item.expect?.again, "\(item.name)")
        }
    }

    @Test func givenTheRequestsShouldWriteWhatTheDaemonReads() throws {
        let file = try #require(JSONSerialization.jsonObject(with: fixtureFile("updates.json")) as? [String: Any])
        let expected = try #require(file["requests"] as? [[String: Any]]).map { item in
            // Leaving a field out says the same as null.
            ((item["message"] as? [String: Any]) ?? [:]).filter { !($0.value is NSNull) } as NSDictionary
        }
        let windows = "C:\\Program Files\\PurePoint\\purepoint-windows.exe", id = "up-1a2b3c4d"
        let requests: [DaemonRequest] = [
            .meshUpdate(member: "m-desk"), .meshUpdateStatus(member: "m-desk"),
            .registerApp(path: "/Applications/PurePoint.app", version: "0.20.0", canUpdate: true),
            .registerApp(path: windows, version: "0.20.0", canUpdate: false),
            .reportAppUpdate(id: id, phase: .downloading),
            .reportAppUpdate(id: id, phase: .installing, toVersion: "0.20.0"),
            .reportAppUpdate(id: id, phase: .restarting, toVersion: "0.20.0"),
            .reportAppUpdate(id: id, phase: .done, toVersion: "0.19.0"),
            .reportAppUpdate(id: id, phase: .failed, message: "The update could not be downloaded."),
        ]
        let written = try requests.map {
            try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode($0)) as? NSDictionary)
        }
        #expect(written == expected)
    }

    @Test func givenTheDaemonsAnswersShouldReadEachOne() throws {
        let file = try #require(JSONSerialization.jsonObject(with: fixtureFile("updates.json")) as? [String: Any])
        for item in try #require(file["responses"] as? [[String: Any]]) {
            let message = try #require(item["message"] as? [String: Any])
            let reply = DaemonClient.parse(try JSONSerialization.data(withJSONObject: message))
            switch message["type"] as? String {
            case "update_status":
                guard case .updateStatus(let member, let update) = reply else { Issue.record("\(reply)"); continue }
                let expected = message["update"] as? [String: Any]
                #expect(member == message["member"] as? String)
                #expect(update?.phase.rawValue == expected?["phase"] as? String)
                #expect(update?.toVersion == expected?["to_version"] as? String)
                #expect(update?.message == expected?["message"] as? String)
            case "app_update_requested":
                guard case .appUpdateRequested(let id) = reply else { Issue.record("\(reply)"); continue }
                #expect(id == message["id"] as? String)
            case "device_grants":
                guard case .deviceGrants(let grants) = reply else { Issue.record("\(reply)"); continue }
                #expect(grants.update == message["update"] as? Bool)
            case "machine_stats":
                guard case .machineStats(let stats) = reply else { Issue.record("\(reply)"); continue }
                #expect(stats.agentsResumable == message["agents_resumable"] as? Int)
                #expect(stats.agentsEnding == message["agents_ending"] as? Int)
            default:
                guard case .ok = reply else { Issue.record("\(reply)"); continue }
            }
        }
    }
}

@MainActor
struct MachineUpdatesTests {
    private struct Lost: LocalizedError { var errorDescription: String? { "The machine didn't answer in time." } }

    /// A machine that answers each ask with the next of `replies`, then with the last one; nil is no
    /// answer. Its clock moves only while the update is followed.
    @MainActor private final class Machine {
        var replies: [DaemonResponse?]
        var asks: [MachineUpdates.Ask] = []
        var slept: Duration = .zero
        private let start = ContinuousClock.now

        init(_ replies: [DaemonResponse?]) { self.replies = replies }

        func updates() -> MachineUpdates {
            MachineUpdates(
                send: { ask, _ in
                    self.asks.append(ask)
                    guard let reply = self.replies.count > 1 ? self.replies.removeFirst() : self.replies[0]
                    else { throw Lost() }
                    return reply
                },
                now: { self.start + self.slept },
                sleep: { duration in
                    self.slept += duration
                    // Followed to the end within a test, which then cancels nothing.
                    guard self.slept < .seconds(400) else { throw CancellationError() }
                    await Task.yield()
                })
        }
    }

    private func status(
        _ phase: UpdateState.Phase, to: String? = "0.21.0", message: String? = nil, id: String = "up-1", ago: Int64 = 0
    ) -> DaemonResponse {
        let now = Int64(Date().timeIntervalSince1970) - ago
        return .updateStatus(
            member: "m-studio",
            update: UpdateState(
                id: id, phase: phase, fromVersion: "0.20.0", toVersion: to, message: message, startedAt: now,
                updatedAt: now))
    }

    private func until(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<5_000 where !condition() { await Task.yield() }
        #expect(condition(), "\(what)")
    }

    @Test func givenAnUpdateShouldFollowItThroughTheRestart() async {
        let machine = Machine([status(.downloading), status(.restarting), nil, nil, status(.done)])
        let updates = machine.updates()
        await updates.start("m-studio")
        #expect(updates.shown("m-studio", name: "studio")?.running == true)
        await until("done") { updates.shown("m-studio", name: "studio")?.text == "Updated to 0.21.0" }
        #expect(machine.asks == [.update, .status, .status, .status, .status])
    }

    @Test func givenAMachineThatNeverComesBackShouldSaySoAndOfferAnotherTry() async {
        let machine = Machine([status(.restarting), nil])
        let updates = machine.updates()
        await updates.start("m-studio")
        await until("silent") { updates.shown("m-studio", name: "studio")?.again == true }
        #expect(updates.shown("m-studio", name: "studio")?.text
            == "studio hasn't answered for 3 minutes, so whether it updated isn't known.")
        #expect(machine.slept > MachineUpdates.silentAfter)
    }

    @Test func givenARefusalShouldSayWhyAndOfferAnotherTry() async {
        let updates = Machine([.error(code: "X", message: "The app there can't update itself.")]).updates()
        await updates.start("m-studio")
        let shown = updates.shown("m-studio", name: "studio")
        #expect(shown?.text == "Couldn't update. The app there can't update itself.")
        #expect(shown?.again == true)
        #expect(updates.shown("m-attic", name: "attic") == nil)
    }

    @Test func givenALostAnswerShouldAskWhetherItStarted() async {
        let started = Machine([nil, status(.downloading), status(.done)]), updates = started.updates()
        await updates.start("m-studio")
        #expect(started.asks == [.update, .status])
        #expect(updates.shown("m-studio", name: "studio")?.text == "Downloading…")
        let never = Machine([nil]).updates()
        await never.start("m-studio")
        #expect(never.shown("m-studio", name: "studio")?.text == "Couldn't update. The machine didn't answer in time.")
    }

    @Test(arguments: ["ANSWER_LOST", "TIMEOUT"])
    func givenTheDaemonLostTheAnswerShouldAskWhetherItStarted(code: String) async {
        let machine = Machine([.error(code: code, message: "Lost."), status(.downloading), status(.done)])
        let updates = machine.updates()
        await updates.start("m-studio")
        #expect(machine.asks == [.update, .status])
        #expect(updates.shown("m-studio", name: "studio")?.text == "Downloading…")
        // A clear no needs no second question.
        let refusing = Machine([.error(code: "not_granted", message: "No."), status(.downloading)])
        let refused = refusing.updates()
        await refused.start("m-studio")
        #expect(refusing.asks == [.update])
        #expect(refused.shown("m-studio", name: "studio")?.text == "Couldn't update. No.")
    }

    @Test func givenItFailedBeforeItsAnswerWasMissedShouldSayWhyItFailed() async {
        let unsaved = "A file open in PurePoint on studio has unsaved changes."
        let failed = status(.failed, to: nil, message: unsaved, id: "up-2")
        let updates = Machine([.error(code: "ANSWER_LOST", message: "Lost."), failed]).updates()
        await updates.start("m-studio")
        #expect(updates.shown("m-studio", name: "studio")?.text == "Couldn't update. \(unsaved)")

        // It couldn't be asked at first: opening the page says it.
        let later = Machine([nil, nil, failed]).updates()
        await later.start("m-studio")
        #expect(later.shown("m-studio", name: "studio")?.text == "Couldn't update. The machine didn't answer in time.")
        await later.check("m-studio")
        #expect(later.shown("m-studio", name: "studio")?.text == "Couldn't update. \(unsaved)")
    }

    @Test func givenAnEarlierUpdatesResultShouldNotPassForThisOnes() async {
        let lost = "Couldn't update. The machine didn't answer in time."
        // Known from the page before; and one nobody here has seen.
        let known = status(.failed, to: nil, message: "The disk is full."), seen = Machine([known, nil, known]).updates()
        await seen.check("m-studio")
        await seen.start("m-studio")
        #expect(seen.shown("m-studio", name: "studio")?.text == lost)
        let old = status(.failed, to: nil, message: "The disk is full.", ago: 3_600), unseen = Machine([nil, old]).updates()
        await unseen.start("m-studio")
        await unseen.check("m-studio")
        #expect(unseen.shown("m-studio", name: "studio")?.text == lost)
        // Nor for the reason of a clear refusal.
        let refused = Machine([.error(code: "X", message: "No."), known]).updates()
        await refused.start("m-studio")
        await refused.check("m-studio")
        #expect(refused.shown("m-studio", name: "studio")?.text == "Couldn't update. No.")
    }

    @Test func givenALateAnswerFromBeforeShouldKeepTheNewerResult() async {
        var late: CheckedContinuation<DaemonResponse, Never>?
        var isFirst = true
        let done = status(.done, id: "up-2")
        let updates = MachineUpdates { ask, _ in
            guard ask == .status, isFirst else { return done }
            isFirst = false
            return await withCheckedContinuation { late = $0 }
        }
        let opening = Task { await updates.check("m-studio") }
        await until("the page asked") { late != nil }
        await updates.start("m-studio")
        #expect(updates.shown("m-studio", name: "studio")?.text == "Updated to 0.21.0")
        late?.resume(returning: status(.failed, to: nil, message: "The disk is full."))
        await opening.value
        #expect(updates.shown("m-studio", name: "studio")?.text == "Updated to 0.21.0")
    }

    @Test func givenAVersionTooOldToReportShouldSayItStartedThenWhatItRuns() async {
        let updates = Machine([.updateStatus(member: "m-studio", update: nil)]).updates()
        await updates.start("m-studio", version: "0.19.0")
        #expect(updates.shown("m-studio", name: "studio", version: "0.19.0")?.text
            == "Update started. The version on studio can't report progress.")
        #expect(updates.shown("m-studio", name: "studio", version: "0.20.0")?.text == "Updated to 0.20.0")
    }

    @Test func givenAnUpdateAskedElsewhereOpeningThePageShouldFollowIt() async {
        let updates = Machine([status(.installing), status(.failed, to: nil, message: "The disk is full.")]).updates()
        await updates.check("m-studio")
        #expect(updates.shown("m-studio", name: "studio")?.text == "Installing…")
        await until("failed") {
            updates.shown("m-studio", name: "studio")?.text == "Couldn't update. The disk is full."
        }
    }

    @Test func givenTheMachinesStatsShouldReadWhatStopsUnlessItsTooOldToSay() throws {
        func running(_ counts: String) throws -> MachineUpdatePage.Running? {
            let reply = DaemonClient.parse(Data(#"{"type":"machine_stats","agents_running":3\#(counts)}"#.utf8))
            guard case .machineStats(let stats) = reply else { throw Lost() }
            return .init(stats)
        }
        #expect(try running(#","agents_resumable":2,"agents_ending":1"#) == .init(agents: 2, terminals: 1))
        #expect(try running("") == nil)
    }

    @Test func givenItUpdatedAfterAFailureShouldForgetTheFailure() async {
        let updates = Machine([.error(code: "X", message: "No.")]).updates()
        await updates.start("m-studio", version: "0.20.0")
        #expect(updates.shown("m-studio", name: "studio", version: "0.20.0")?.again == true)
        #expect(updates.shown("m-studio", name: "studio", version: "0.21.0") == nil)
    }

    @Test func givenAnIPadShouldUpdateOnlyWithTheGrantByName() throws {
        func grants(_ update: String) throws -> MeshGrants.Effective {
            MeshGrants.effective(try JSONDecoder().decode(
                DeviceGrants.self,
                from: Data(
                    #"{"terminals":"control","machine_terminals":"control","workspace_management":true,"machine_home":true,"push":true\#(update)}"#
                        .utf8)))
        }
        #expect(try grants(#","update":true"#).allowsOnComputer("daemon_update"))
        #expect(try !grants(#","update":false"#).allowsOnComputer("daemon_update"))
        // One too old to say.
        #expect(try !grants("").allowsOnComputer("daemon_update"))
    }
}
