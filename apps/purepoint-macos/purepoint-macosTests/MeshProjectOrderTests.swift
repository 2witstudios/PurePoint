import Foundation
import Testing

@testable import PurePoint

// The iPad's side of the mesh's project order (MESH-PROJ.6): it reads the hub's and moves projects
// there. The Mac asks its daemon instead (`ProjectSettingsTests`).

@MainActor
struct MeshProjectOrderTests {
    /// The hub, and the app's sidebar, each with its order.
    @MainActor private final class Mesh {
        var saved: [String]
        var shown: [String] = []
        var refusals: [String] = []
        var asked: [String] = []
        /// The hub's answer to a request of this type, instead of taking it; nil answers nothing.
        var answers: [String: DaemonResponse?] = [:]
        /// Holds every answer back while set.
        var waits = false
        let order: MeshProjectOrder

        init(_ saved: [String]) {
            self.saved = saved
            order = MeshProjectOrder { _, _ in throw DaemonClientError.notRunning }
            order.send = { [unowned self] request, hub in
                while waits { try await Task.sleep(for: .milliseconds(5)) }
                let sent = try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: Any]
                let type = sent?["type"] as? String ?? ""
                asked.append("\(type) \(hub)")
                if let answer = answers[type] {
                    guard let answer else { throw DaemonClientError.notRunning }
                    return answer
                }
                if let change = sent?["change"] as? [String: Any] { self.saved = change["order"] as? [String] ?? [] }
                return .projectSettings(ProjectSettings(order: self.saved, lastLocations: ["p-a": "m-desk"]))
            }
            order.groups = { Self.groups($0) }
            order.show = { [unowned self] in shown = $0 }
            order.refuse = { [unowned self] in refusals.append($0) }
        }

        static func groups(_ order: [String]) -> [ProjectGroup] {
            let all = ["p-a", "p-b", "p-c"].map { ProjectGroup(id: $0, name: $0, remoteKey: nil, checkouts: []) }
            return ProjectGrouping.sorted(all, by: order)
        }

        /// A move as the sidebar makes it: shown first.
        func move(_ id: String, before target: String?) {
            let before = shown
            var next = Self.groups(shown).map(\.id).filter { $0 != id }
            next.insert(id, at: target.flatMap { next.firstIndex(of: $0) } ?? next.count)
            shown = next
            order.move(id, before: target, from: before)
        }
    }

    private func until(_ done: () -> Bool) async throws {
        for _ in 0..<200 where !done() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }

    private func mesh(_ saved: [String]) async throws -> Mesh {
        let mesh = Mesh(saved)
        mesh.order.follow("m-order-hub")
        try await until { mesh.shown == saved }
        return mesh
    }

    @Test func givenAHubShouldShowItsOrder() async throws {
        let mesh = try await mesh(["p-c", "p-a", "p-b"])
        #expect(mesh.asked == ["mesh_project_settings_get m-order-hub"])
        mesh.order.follow("m-order-hub")
        mesh.saved = ["p-b", "p-a", "p-c"]
        mesh.order.read()
        try await until { mesh.shown == mesh.saved }
        #expect(mesh.asked.count == 2)
    }

    @Test func givenAMoveShouldChangeTheHubsOrder() async throws {
        let mesh = try await mesh(["p-a", "p-b", "p-c"])
        mesh.move("p-c", before: "p-a")
        #expect(mesh.shown == ["p-c", "p-a", "p-b"], "at once")
        try await until { mesh.saved == ["p-c", "p-a", "p-b"] }
        #expect(mesh.refusals.isEmpty)
    }

    /// An order replaces the whole one, so what another machine moved since must be in it, and so
    /// must a project this iPad can't see now.
    @Test func givenAnotherMachineMovedOneSinceShouldKeepThatToo() async throws {
        let mesh = try await mesh(["p-a", "p-b", "p-c"])
        mesh.saved = ["p-b", "p-gone", "p-a", "p-c"]
        mesh.move("p-c", before: "p-a")
        try await until { mesh.shown == mesh.saved && mesh.saved.count == 4 && mesh.saved.last == "p-a" }
        #expect(mesh.saved == ["p-b", "p-gone", "p-c", "p-a"])
    }

    @Test func givenTwoQuickMovesShouldMakeBothInTurn() async throws {
        let mesh = try await mesh(["p-a", "p-b", "p-c"])
        mesh.waits = true
        mesh.move("p-c", before: "p-a")
        mesh.move("p-a", before: nil)
        // A read answered between them shows nothing older.
        mesh.order.read()
        #expect(mesh.shown == ["p-c", "p-b", "p-a"])
        mesh.waits = false
        try await until { mesh.saved == ["p-c", "p-b", "p-a"] }
        try await until { mesh.asked.count == 6 }
        #expect(mesh.shown == ["p-c", "p-b", "p-a"])
    }

    @Test func givenARefusalShouldPutTheOrderBackAndSayWhy() async throws {
        MeshNames.register("studio", memberId: "m-order-hub")
        let notGranted = { (op: String, message: String) in
            DaemonResponse.error(code: "not_granted", message: message, detail: .init(op: op, memberId: "m-order-hub"))
        }
        let update = "mesh_project_settings_update", get = "mesh_project_settings_get"
        let old = "studio runs an older PurePoint. studio needs a newer PurePoint to work with this machine."
        let cases: [(request: String, answer: DaemonResponse?, said: String)] = [
            (get, notGranted("projects", "projects needs a grant"), "projects needs a grant"),
            // A hub from before devices could ask names the request: no grant helps there.
            (get, notGranted(get, "get needs a grant"), old),
            (update, .error(code: "INVALID_ARGUMENT", message: "no"), "no"),
            (update, .error(code: "ANSWER_LOST", message: "lost"), "lost"),
            (update, nil, "Can't reach studio. No route to studio answered. Retry."),
        ]
        for (request, answer, said) in cases {
            let mesh = try await mesh(["p-b", "p-a", "p-c"])
            mesh.answers[request] = .some(answer)
            mesh.move("p-c", before: "p-b")
            try await until { !mesh.refusals.isEmpty }
            #expect(mesh.refusals == [said])
            #expect(mesh.asked.filter { $0.hasPrefix(update) }.count == (request == update ? 1 : 0), "never sent again")
            #expect(mesh.shown == ["p-b", "p-a", "p-c"])
        }
    }

    @Test func givenAHubNeverReadARefusedMoveShouldGoBackToWhatShowed() async throws {
        let mesh = Mesh(["p-b"])
        mesh.shown = ["p-c", "p-b", "p-a"]
        mesh.answers["mesh_project_settings_get"] = .some(nil)
        mesh.order.follow("m-order-hub")
        mesh.move("p-a", before: "p-c")
        try await until { !mesh.refusals.isEmpty }
        #expect(mesh.shown == ["p-c", "p-b", "p-a"])
        #expect(mesh.refusals.count == 1, "the read by itself says nothing")
    }

    @Test func givenNoHubAMoveShouldStayHere() async throws {
        let mesh = Mesh(["p-b"])
        mesh.order.follow(nil)
        mesh.order.read()
        mesh.move("p-c", before: "p-a")
        try await Task.sleep(for: .milliseconds(50))
        #expect(mesh.shown == ["p-c", "p-a", "p-b"])
        #expect(mesh.asked.isEmpty && mesh.refusals.isEmpty)
    }

    @Test func givenTheRequestsShouldBeTheHubs() throws {
        let object = { (request: DaemonRequest) in
            try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary
        }
        #expect(try object(.meshProjectSettingsGet) == ["type": "mesh_project_settings_get"])
        let change: NSDictionary = ["kind": "order", "order": ["p-b"]]
        #expect(
            try object(.meshProjectSettingsUpdate(.order(["p-b"])))
                == ["type": "mesh_project_settings_update", "change": change])
        let line = #"{"type":"project_settings_result","settings":{"version":2,"order":["p-b"],"projects":{}}}"#
        guard case .projectSettings(let settings) = DaemonClient.parse(Data(line.utf8)) else {
            Issue.record("not read")
            return
        }
        #expect(settings.order == ["p-b"])
    }
}
