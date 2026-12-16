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
        let desk = UUID()
        let ssh = UUID()
        let member = { (id: UUID) in id == desk ? "m-desk" : nil }
        let machines: [(id: UUID, memberId: String?)] = [(desk, "m-desk"), (ssh, nil)]

        // In a mesh, this computer is its member ID, and another client reads that as its desk.
        let here = ProjectSettings.storedLocation(.local(name: "laptop"), thisMember: "m-laptop", memberId: member)
        #expect(here == "m-laptop")
        #expect(ProjectSettings.pickerLocation(here, thisMember: "m-laptop", machines: machines) == "local")
        #expect(ProjectSettings.pickerLocation("m-desk", thisMember: "m-laptop", machines: machines) == desk.uuidString)
        let onDesk = ProjectSettings.storedLocation(
            CheckoutLocation(machineId: desk, name: "desk"), thisMember: "m-laptop", memberId: member)
        #expect(onDesk == "m-desk")

        // Outside a mesh, `local`; an SSH computer is its machine ID, known only to this client.
        #expect(ProjectSettings.storedLocation(.local(name: "laptop"), thisMember: nil, memberId: member) == "local")
        let onSSH = ProjectSettings.storedLocation(
            CheckoutLocation(machineId: ssh, name: "box"), thisMember: nil, memberId: member)
        #expect(onSSH == ssh.uuidString)
        #expect(ProjectSettings.pickerLocation(onSSH, thisMember: nil, machines: machines) == ssh.uuidString)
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

    @Test func givenComputersTheIPadShouldSendAndFollowThroughTheFirstRunningMeshMember() {
        let ssh = UUID()
        let stopped = UUID()
        let desk = UUID()
        let laptop = UUID()
        // An SSH computer that is no mesh member does not reach the hub; a stopped daemon answers nothing.
        let machines: [(id: UUID, running: Bool, memberId: String?)] = [
            (ssh, true, nil), (stopped, false, "m-stopped"), (desk, true, "m-desk"), (laptop, true, "m-laptop"),
        ]
        #expect(AppState.meshDaemonMachine(machines) == desk)
        #expect(AppState.meshDaemonMachine([(ssh, true, nil), (stopped, false, "m-stopped")]) == nil)
    }

    private func until(_ done: () -> Bool) async throws {
        for _ in 0..<200 where !done() { try await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }
}
