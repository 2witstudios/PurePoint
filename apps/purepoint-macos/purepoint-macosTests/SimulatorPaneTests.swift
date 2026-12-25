import Foundation
import Testing

@testable import PurePoint

/// How a simulator tab is saved, and when it may be driven.
struct SimulatorPaneTests {
    @Test func aSimulatorTabPersistsWhichOneItShows() throws {
        for content in [SurfaceContent.simulator(simId: "S1", name: "iPhone 17"), .simulator(simId: nil, name: nil)] {
            let surface = Surface(id: 4, content: content)
            let data = try JSONEncoder().encode(PersistedSurface(surface))
            #expect(try JSONDecoder().decode(PersistedSurface.self, from: data).surface == surface)
        }
        let data = try JSONEncoder().encode(PersistedSurface(Surface(id: 4, content: .simulator(simId: nil, name: nil))))
        let object = try #require(JSONSerialization.jsonObject(with: data) as? NSDictionary)
        #expect(object == ["id": 4, "kind": "simulator"])
    }

    @Test func drivingNeedsTheSimGrantHereOrOnTheWholeMachine() {
        let watching = MeshGrants.Effective(all: false, ops: [.init(op: "sim_attach")])
        #expect(!watching.allows("sim", inProject: "p-a"))
        let one = MeshGrants.Effective(all: false, ops: [.init(op: "sim", projects: ["p-a"])])
        #expect(one.allows("sim", inProject: "p-a"))
        #expect(!one.allows("sim", inProject: "p-b") && !one.allows("sim", inProject: nil))
        #expect(MeshGrants.Effective(all: false, ops: [.init(op: "sim")]).allows("sim", inProject: nil))
        #expect(MeshGrants.Effective(all: true, ops: []).allows("sim", inProject: "p-b"))
    }
}
