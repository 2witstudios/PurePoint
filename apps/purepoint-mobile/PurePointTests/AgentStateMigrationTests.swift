import XCTest
@testable import PurePoint

/// What an earlier version saved under the machine it was connected through, moved to the mesh.
final class AgentStateMigrationTests: XCTestCase {
    private func defaults() throws -> UserDefaults {
        let suite = "test.migration.\(UUID().uuidString)"
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        return try XCTUnwrap(UserDefaults(suiteName: suite))
    }
    private let old = AgentScope(host: "mesh:abc/m-studio", machine: "local", agent: "ag-1")
    private let new = AgentScope(host: "mesh:abc", machine: "m-studio", agent: "ag-1")

    func testGivenStateSavedPerMachineItShouldMoveToTheMeshOnce() throws {
        let defaults = try defaults()
        let other = AgentScope(host: "mesh:abc/m-studio", machine: "m-laptop", agent: "ag-2")
        defaults.set([old.storageKey: "a draft", other.storageKey: "another"], forKey: "pi.agentDrafts.v1")
        var navigation = AgentNavigationPreferences()
        navigation.pin(old)
        navigation.interact(old, at: 5)
        defaults.set(try JSONEncoder().encode(navigation), forKey: "pi.agentNavigation.v1")
        let cache = "pi.workspaceInventory.v1." + Data("mesh:abc/m-studio".utf8).base64EncodedString()
        defaults.set(Data([1]), forKey: cache)
        defaults.set("local", forKey: "lastLocation.pr-1")
        defaults.set("m-laptop", forKey: "lastLocation.pr-2")

        AgentStateMigration.run(defaults)
        func check(_ when: String) throws {
            XCTAssertEqual(defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String], [
                new.storageKey: "a draft", AgentScope(host: "mesh:abc", machine: "m-laptop", agent: "ag-2").storageKey: "another",
            ], when)
            let moved = try JSONDecoder().decode(AgentNavigationPreferences.self, from: XCTUnwrap(defaults.data(forKey: "pi.agentNavigation.v1")))
            XCTAssertTrue(moved.isPinned(new), when)
            XCTAssertFalse(moved.isPinned(old), when)
            XCTAssertNil(defaults.object(forKey: cache), "the machines are read again")
            XCTAssertNil(defaults.object(forKey: "lastLocation.pr-1"), "nothing says which machine `local` was")
            XCTAssertEqual(defaults.string(forKey: "lastLocation.pr-2"), "m-laptop")
        }
        try check("moved")
        AgentStateMigration.run(defaults)
        try check("moved again")
    }

    func testGivenAnUnfinishedLaunchItShouldNameItsMeshAndMachine() throws {
        let defaults = try defaults()
        let saved: [[String: Any]] = [["id": "1", "host": "mesh:abc/m-studio", "machine": "local", "project": "/repo"],
                                      ["id": "2", "host": "mesh:abc/m-studio", "machine": "m-laptop", "project": "/repo"]]
        defaults.set(try JSONSerialization.data(withJSONObject: saved), forKey: "pi.quickLaunch.v1")
        AgentStateMigration.run(defaults)
        let moved = try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap(defaults.data(forKey: "pi.quickLaunch.v1"))) as? [[String: String]])
        XCTAssertEqual(moved.map { $0["host"] }, ["mesh:abc", "mesh:abc"])
        XCTAssertEqual(moved.map { $0["machine"] }, ["m-studio", "m-laptop"])
        XCTAssertEqual(moved.map { $0["project"] }, ["/repo", "/repo"])
    }

    func testGivenAnAgentReachedThroughTwoMachinesBothItsDraftsAndPromptsShouldBeKept() throws {
        let defaults = try defaults()
        let through = AgentScope(host: "mesh:abc/m-laptop", machine: "m-studio", agent: "ag-1")
        defaults.set([old.storageKey: "one", through.storageKey: "two"], forKey: "pi.agentDrafts.v1")
        let recoveries = [old.storageKey: [AgentPromptRecovery(id: UUID(), text: "first", status: "Failed")],
                          through.storageKey: [AgentPromptRecovery(id: UUID(), text: "second", status: "Failed")]]
        defaults.set(try JSONEncoder().encode(recoveries), forKey: "pi.agentRecovery.v1")
        AgentStateMigration.run(defaults)
        let drafts = try XCTUnwrap(defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String])
        XCTAssertEqual(Array(drafts.keys), [new.storageKey])
        XCTAssertEqual(drafts[new.storageKey]?.components(separatedBy: "\n\n").sorted(), ["one", "two"])
        let moved = try JSONDecoder().decode([String: [AgentPromptRecovery]].self, from: XCTUnwrap(defaults.data(forKey: "pi.agentRecovery.v1")))
        XCTAssertEqual(moved[new.storageKey]?.map(\.text).sorted(), ["first", "second"])
    }

    func testGivenADraftThatReadsLikeAKeyItsTextShouldStay() throws {
        let defaults = try defaults()
        defaults.set([new.storageKey: old.storageKey], forKey: "pi.agentDrafts.v1")
        AgentStateMigration.run(defaults)
        XCTAssertEqual(defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String], [new.storageKey: old.storageKey])
    }

    func testGivenAKeySavedUnderBothNamesTheNewOneShouldWin() throws {
        let defaults = try defaults()
        defaults.set([old.storageKey: "old", new.storageKey: "new"], forKey: "pi.agentDrafts.v1")
        AgentStateMigration.run(defaults)
        XCTAssertEqual(defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String], [new.storageKey: "new"])
    }
}
