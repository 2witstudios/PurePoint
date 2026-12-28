import Foundation
import Testing
@testable import PurePoint

/// The saved prompts, agents and swarms, and what starting one sends.
@MainActor
struct DefinitionsStateTests {
    private let daemon = LibraryDaemon()

    private func definitions() -> DefinitionsState { DefinitionsState(client: daemon.client) }

    @Test func givenTwoProjectsShouldListEachOnesAndThoseOfEveryProjectOnce() async {
        daemon.prompt("tidy", root: "/a", body: "")
        daemon.prompt("tidy", root: "/b", body: "")
        daemon.prompt("ship", root: nil, body: "")
        let definitions = definitions()
        await definitions.loadAll(projectRoots: ["/a", "/b"])
        #expect(definitions.prompts.map(\.id).sorted() == ["/a:tidy", "/b:tidy", "global:ship"])
        #expect(definitions.loaded == Set(DefinitionsState.List.allCases))
        #expect(definitions.errors.isEmpty)
    }

    /// What `launch` starts, or why it didn't.
    private func launch(_ def: AgentDefinition, typed: String? = nil) async -> (DefinitionsState.Launch?, String?) {
        await withCheckedContinuation { continuation in
            definitions().launch(
                def, typed: typed, root: "/a", failed: { continuation.resume(returning: (nil, $0)) },
                start: { continuation.resume(returning: ($0, nil)) })
        }
    }

    @Test func aSavedPromptShouldWinOverTheAgentsOwnText() async {
        daemon.prompt("tidy", root: "/a", body: "Saved")
        let def = AgentDefinition(name: "cleaner", template: "tidy", inlinePrompt: "Own")
        #expect(await launch(def).0 == .init(agent: "claude", prompt: "Saved"))
        #expect(await launch(def, typed: "Typed").0?.prompt == "Typed")
        #expect(await launch(AgentDefinition(name: "own", inlinePrompt: "Own")).0?.prompt == "Own")
    }

    /// It was listed before any project was open.
    @Test func anAgentListedWithoutAProjectShouldStartWithThePromptOfTheOneItStartsIn() async {
        daemon.prompt("tidy", root: nil, body: "For every project")
        daemon.prompt("tidy", root: "/a", body: "For this one")
        var def = AgentDefinition(name: "cleaner", template: "tidy")
        def.root = DefinitionsState.noProject
        #expect(await launch(def).0?.prompt == "For this one")
    }

    @Test func anAgentWhoseSavedPromptIsGoneShouldNotStart() async {
        let (started, reason) = await launch(AgentDefinition(name: "cleaner", template: "gone", inlinePrompt: "Own"))
        #expect(started == nil)
        #expect(reason == "Could not start cleaner: its saved prompt gone was not found.")
    }

    @Test func aPromptWithoutAnAgentShouldStartClaude() {
        let prompt = SavedPrompt(name: "p", description: "", agent: "", body: "Go", source: "local", variables: [])
        #expect(DefinitionsState.launch(prompt) == .init(agent: "claude", prompt: "Go"))
    }

    @Test func aSwarmStartedOnlyInPartShouldSayWhatFailedAndWhichStarted() {
        let answer = DaemonClient.parse(
            Data(
                #"{"type":"run_swarm_partial","spawned_agents":["ag-1","ag-2"],"error_code":"SPAWN","error_message":"no claude"}"#
                    .utf8))
        guard case .error(let code, let message, _) = answer else {
            Issue.record("expected an error, got \(answer)")
            return
        }
        #expect(code == "SPAWN")
        #expect(message == "no claude. Started ag-1, ag-2")
    }
}
