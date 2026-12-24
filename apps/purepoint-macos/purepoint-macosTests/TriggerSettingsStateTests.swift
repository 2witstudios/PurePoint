import Foundation
import Testing
@testable import PurePoint

/// The trigger presets of the open projects, against a daemon answering from a script.
@MainActor
struct TriggerSettingsStateTests {
    private nonisolated static func presets(_ entries: String...) -> String {
        #"{"type":"trigger_presets","presets":["# + entries.joined(separator: ",") + "]}"
    }

    private nonisolated static func preset(_ name: String, _ scope: String) -> String {
        #"{"name":"\#(name)","description":"","scope":"\#(scope)","triggers":[]}"#
    }

    @Test func givenTwoProjectsShouldListEachOnesPresetsAndThoseOfEveryProjectOnce() async {
        let daemon = PresetDaemon { request in
            Self.presets(
                Self.preset(request["project_root"] as? String == "/a" ? "tidy" : "Audit", "local"),
                Self.preset("ship-it", "global"))
        }
        let state = TriggerSettingsState(client: daemon.client)
        await state.load(projectRoots: ["/a", "/b"])
        #expect(state.presets.map(\.preset.name) == ["Audit", "ship-it", "tidy"])
        #expect(state.presets.map(\.projectName) == ["b", nil, "a"])
        #expect(state.projects.map(\.name) == ["a", "b"])
        #expect(state.error == nil)
    }

    @Test func givenAProjectThatCannotBeReadShouldStillListTheOthers() async {
        let daemon = PresetDaemon { request in
            request["project_root"] as? String == "/a"
                ? #"{"type":"error","code":"IO_ERROR","message":"No such project"}"#
                : Self.presets(Self.preset("tidy", "local"))
        }
        let state = TriggerSettingsState(client: daemon.client)
        await state.load(projectRoots: ["/a", "/b"])
        #expect(state.presets.map(\.preset.name) == ["tidy"])
        #expect(state.error == "No such project")
    }

    @Test func givenASavedPresetShouldSendItWhole() async throws {
        let daemon = PresetDaemon { request in
            request["type"] as? String == "list_trigger_presets" ? Self.presets() : #"{"type":"ok"}"#
        }
        let state = TriggerSettingsState(client: daemon.client)
        await state.load(projectRoots: ["/a"])
        let preset = TriggerPreset(
            name: "tidy", description: "Clean up", scope: .global,
            triggers: [.init(event: .turnFinished, action: .send(.text("/simplify")), repeat: .once, limit: nil)])
        try await state.save(preset, root: "/a")
        await state.load(projectRoots: ["/a"])
        let requests = daemon.requests
        #expect(
            requests.map { $0["type"] as? String } == [
                "list_trigger_presets", "save_trigger_preset", "list_trigger_presets",
            ])
        let expected: NSDictionary = [
            "type": "save_trigger_preset", "project_root": "/a", "name": "tidy", "description": "Clean up",
            "scope": "global",
            "triggers": [
                [
                    "event": "turn_finished", "repeat": "once",
                    "action": ["kind": "send", "message": ["text": "/simplify"]],
                ]
            ],
        ]
        #expect(requests[1] as NSDictionary == expected)
    }

    @Test func givenARefusalShouldGiveTheDaemonsReasonAndKeepTheList() async {
        let daemon = PresetDaemon { request in
            request["type"] as? String == "list_trigger_presets"
                ? Self.presets(Self.preset("tidy", "local"))
                : #"{"type":"error","code":"INVALID","message":"the name is not allowed"}"#
        }
        let state = TriggerSettingsState(client: daemon.client)
        await state.load(projectRoots: ["/a"])
        let saved = state.presets[0]
        for change in [{ try await state.save(saved.preset, root: "/a") }, { try await state.delete(saved) }] {
            do {
                try await change()
                Issue.record("expected a refusal")
            } catch {
                #expect(error.localizedDescription == "the name is not allowed")
            }
        }
        #expect(state.error == nil, "the page shows it beside the preset")
        #expect(state.presets.count == 1)
        #expect(
            daemon.requests.last as NSDictionary? == [
                "type": "delete_trigger_preset", "project_root": "/a", "name": "tidy", "scope": "local",
            ])
    }

    @Test func givenACommitCheckSwitchedShouldNameItByPhaseAndCommand() async throws {
        let answer =
            #"{"type":"commit_checks","hooks":"installed","checks":[{"phase":"before_push","command":"make","timeout_secs":300,"enabled":false}]}"#
        let daemon = PresetDaemon { $0["type"] as? String == "list_trigger_presets" ? Self.presets() : answer }
        let state = TriggerSettingsState(client: daemon.client)
        await state.load(projectRoots: ["/a"])
        let checks = try #require(state.projects.first?.checks)
        await checks.load()
        let check = try #require(checks.checks?.checks.first)
        await checks.set(check, enabled: true)
        #expect(
            daemon.requests.last as NSDictionary? == [
                "type": "commit_check_set", "project_root": "/a", "phase": "before_push", "command": "make",
                "enabled": true,
            ])
    }

    /// The header reads these counts, for a chat in the project's folder and one in a worktree.
    @Test func givenStatusShouldCountEachChatsTriggersAndNoneForATerminal() throws {
        let json = """
            {"type":"status_report","agents":[
              {"id":"ag-1","name":"a","status":"running","mode":"chat","triggers":{"on":2,"paused":1,"revision":7,"offer_pr_events":false}},
              {"id":"ag-2","name":"b","status":"running"}],
             "worktrees":[{"id":"wt-1","name":"w","path":"/w","branch":"b","status":"active","createdAt":"2026-01-01T00:00:00Z","agents":{
              "ag-3":{"id":"ag-3","name":"c","agentType":"claude","status":"running","startedAt":"2026-01-01T00:00:00Z","mode":"chat",
                "triggerSummary":{"on":0,"paused":0,"revision":0,"offer_pr_events":false}}}}]}
            """
        guard case .statusReport(let worktrees, let agents) = DaemonClient.parse(Data(json.utf8)) else {
            Issue.record("expected a status report")
            return
        }
        #expect(agents.map { AgentModel(from: $0).triggers } == [TriggerSummary(on: 2, paused: 1, revision: 7), nil])
        #expect(
            DaemonWorkspaceService.parseWorktrees(worktrees)[0].agents.map(\.triggers)
                == [TriggerSummary(on: 0, paused: 0, revision: 0)])
    }
}

/// Answers each request with `answer` and records it.
nonisolated final class PresetDaemon: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private let answer: @Sendable ([String: Any]) -> String
    private var recorded: [[String: Any]] = []

    init(answer: @escaping @Sendable ([String: Any]) -> String) { self.answer = answer }

    var requests: [[String: Any]] { lock.withLock { recorded } }
    var client: DaemonClient { DaemonClient(socketPath: "/tmp/pu-triggers-test.sock", over: self) }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream { Stream(daemon: self) }

    private func reply(to data: Data) -> Data {
        let line = data.split(separator: 0x0A).first.map { Data($0) } ?? data
        let request = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] ?? [:]
        lock.withLock { recorded.append(request) }
        return Data(answer(request).utf8) + [0x0A]
    }

    private final class Stream: DaemonByteStream, @unchecked Sendable {
        private let daemon: PresetDaemon
        private let lock = NSLock()
        private var pending = Data()

        init(daemon: PresetDaemon) { self.daemon = daemon }

        func send(_ data: Data) async throws {
            let answer = daemon.reply(to: data)
            lock.withLock { pending.append(answer) }
        }

        func receive() async throws -> Data {
            let chunk = lock.withLock {
                defer { pending = Data() }
                return pending
            }
            if chunk.isEmpty { throw DaemonClientError.eof }
            return chunk
        }

        func close() {}
    }
}
