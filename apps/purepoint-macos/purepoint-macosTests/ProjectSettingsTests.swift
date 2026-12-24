import Foundation
import Testing

@testable import PurePoint

// The hub-side project settings (MESH-PROJ.6): the SubscribeMesh snapshot and frame carry the
// whole document, a change goes to the local daemon as `project_settings_update`, and a last
// location is stored so every client of the mesh reads it the same way. The same cases run on
// Windows (`projectSettings.test.ts`).

@MainActor
struct ProjectSettingsTests {
    private static let document = #"""
        {"version":3,"source":"m-hub","order":["p-b","p-a"],
         "projects":{"p-a":{"last_location":"m-desk"},"p-c":{}}}
        """#

    private func frame(_ json: String) throws -> MeshDeviceCatalog.StreamMessage {
        try JSONDecoder().decode(MeshDeviceCatalog.StreamMessage.self, from: Data(json.utf8))
    }

    @Test func givenTheSnapshotAndAFrameShouldReplaceTheWholeDocument() throws {
        let snapshot = try frame(
            #"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":\#(Self.document)}"#)
        let settings = ProjectSettings.carried(by: snapshot)
        #expect(settings == ProjectSettings(version: 3, order: ["p-b", "p-a"], lastLocations: ["p-a": "m-desk"]))

        let next = try frame(#"{"type":"project_settings","settings":{"version":4,"order":[],"projects":{}}}"#)
        #expect(ProjectSettings.carried(by: next) == ProjectSettings(version: 4))
        // Any other frame carries none.
        let pending = try frame(#"{"type":"pending","pending":[]}"#)
        #expect(ProjectSettings.carried(by: pending) == nil)
    }

    @Test func givenAnUnrelatedFrameShouldKeepAChangeWaitingForTheDaemon() throws {
        let app = AppState(service: DaemonWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        app.applyMeshFrame(try frame(
            #"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":\#(Self.document)}"#))
        app.meshAdminSendForTesting = { _ in try? await Task.sleep(for: .seconds(60)); return nil }
        app.updateProjectSettings(.order(["p-a"]))
        for unrelated in [#"{"type":"pending","pending":[]}"#, #"{"type":"device_sessions","sessions":[]}"#] {
            app.applyMeshFrame(try frame(unrelated))
            #expect(app.projectSettings.order == ["p-a"])
        }
        app.applyMeshFrame(try frame(#"{"type":"project_settings","settings":{"version":4,"order":["p-c"],"projects":{}}}"#))
        #expect(app.projectSettings.order == ["p-c"])
    }

    @Test func givenASnapshotWithoutTheSettingsShouldRefuseIt() throws {
        #expect(throws: DecodingError.self) {
            try frame(#"{"type":"snapshot","members":[],"pending":[],"device_sessions":[]}"#)
        }
    }

    @Test func givenAChangeShouldEncodeTheRequest() throws {
        let encode = { (change: ProjectSettings.Change) throws -> [String: Any] in
            let data = try JSONEncoder().encode(DaemonRequest.projectSettingsUpdate(change))
            return try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        }
        let order = try encode(.order(["p-b", "p-a"]))
        #expect(order["type"] as? String == "project_settings_update")
        let orderChange = try #require(order["change"] as? [String: Any])
        #expect(orderChange["kind"] as? String == "order")
        #expect(orderChange["order"] as? [String] == ["p-b", "p-a"])

        let location = try #require(
            try encode(.lastLocation(projectId: "p-a", location: "m-desk"))["change"] as? [String: Any])
        #expect(location["kind"] as? String == "last_location")
        #expect(location["project_id"] as? String == "p-a")
        #expect(location["location"] as? String == "m-desk")
        let forget = try #require(try encode(.lastLocation(projectId: "p-a", location: nil))["change"] as? [String: Any])
        #expect(forget["location"] == nil)
    }

    @Test func givenALocationShouldStoreWhatEveryClientOfTheMeshReads() {
        let desk = MeshMachines.uuid(memberId: "m-desk")
        let machines = [(id: desk, memberId: "m-desk")]

        // In a mesh, this machine is its member ID, and another client reads that as its desk.
        let here = ProjectSettings.storedLocation(memberId: nil, thisMember: "m-laptop")
        #expect(here == "m-laptop")
        #expect(ProjectSettings.pickerLocation(here, thisMember: "m-laptop", machines: machines) == "local")
        #expect(ProjectSettings.storedLocation(memberId: "m-desk", thisMember: "m-laptop") == "m-desk")
        #expect(ProjectSettings.pickerLocation("m-desk", thisMember: "m-laptop", machines: machines) == desk.uuidString)

        // Outside a mesh, `local`.
        #expect(ProjectSettings.storedLocation(memberId: nil, thisMember: nil) == "local")
        #expect(ProjectSettings.pickerLocation("local", thisMember: nil, machines: machines) == "local")
        #expect(ProjectSettings.pickerLocation("m-gone", thisMember: nil, machines: machines) == nil)
        #expect(ProjectSettings.pickerLocation(nil, thisMember: nil, machines: machines) == nil)
    }

    @Test func givenAMoveShouldShowItAtOnceAndSendTheWholeOrder() async throws {
        let app = AppState(service: DaemonWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        var sent: [DaemonRequest] = []
        app.meshAdminSendForTesting = { request in
            sent.append(request)
            return Data(#"{"type":"ok"}"#.utf8)
        }
        app.updateProjectSettings(.order(["p-b", "p-a"]))
        #expect(app.projectSettings.order == ["p-b", "p-a"])
        try await until { !sent.isEmpty }
        guard case .projectSettingsUpdate(.order(let order)) = sent.first else {
            Issue.record("sent \(sent)")
            return
        }
        #expect(order == ["p-b", "p-a"])
    }

    @Test func givenARefusedChangeShouldPutBackTheDaemonsDocumentAndSayWhy() async throws {
        let app = AppState(service: DaemonWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        app.applyMeshFrame(try frame(
            #"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":\#(Self.document)}"#))
        app.meshAdminSendForTesting = { _ in
            Data(#"{"type":"error","code":"INVALID_ARGUMENT","message":"an order lists at most 4096 projects"}"#.utf8)
        }
        app.updateProjectSettings(.order(["p-a"]))
        #expect(app.projectSettings.order == ["p-a"])
        try await until { app.projectSettings.order == ["p-b", "p-a"] }
        #expect(app.toast != nil)
    }

    @Test func givenTheHubsRefusalShouldPutTheOrderBackAndNameTheHubAndWhatIsMissing() async throws {
        MeshNames.register("studio", memberId: "m-reorder-hub")
        for (code, op, said) in [
            ("not_granted", "projects", "Not allowed on studio. projects needs a grant from an admin. Ask an admin."),
            ("PEER_VERSION", "mesh_project_settings_update",
             "studio runs an older PurePoint. studio needs a newer PurePoint to work with this machine."),
        ] {
            let app = AppState(service: DaemonWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
            app.applyMeshFrame(try frame(
                #"{"type":"snapshot","members":[],"pending":[],"device_sessions":[],"project_settings":\#(Self.document)}"#))
            app.meshAdminSendForTesting = { _ in
                Data(#"{"type":"error","code":"\#(code)","message":"internal words","detail":{"op":"\#(op)","member_id":"m-reorder-hub"}}"#.utf8)
            }
            app.updateProjectSettings(.order(["p-a"]))
            try await until { app.projectSettings.order == ["p-b", "p-a"] }
            #expect(app.toast?.text == said)
        }
    }

    private func until(_ done: () -> Bool) async throws {
        for _ in 0..<200 where !done() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }
}
