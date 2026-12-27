import XCTest
@testable import PurePoint

/// The demo's machines, asked through the same service and models as real ones.
@MainActor
final class DemoMachinesTests: XCTestCase {
    private let demo = DemoMachines(pace: .milliseconds(1))
    private var service: DeviceMachines {
        let demo = demo
        return DeviceMachines(
            sessionMachine: "demo-studio", roster: MachineRoster(DemoContent.machines.map { .init(id: $0.id, name: $0.name) }),
            clients: { demo.client(for: $0) })
    }

    private func machines() async throws -> [AgentMachine] {
        var found: [AgentMachine] = []
        for try await machine in service.inventory(skipping: []) { found.append(machine) }
        return found.sorted { $0.id < $1.id }
    }
    private func agent(_ id: String) async throws -> (machine: AgentMachine, agent: ControlledAgent)? {
        for machine in try await machines() { if let agent = machine.agents.first(where: { $0.id == id }) { return (machine, agent) } }
        return nil
    }
    private func until(_ what: String, _ condition: () async throws -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !(try await condition()) {
            guard ContinuousClock.now < deadline else { return XCTFail("Waited for \(what)") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }
    private func chat(_ id: String) async throws -> PhoneConversation {
        let found = try await agent(id)
        let (machine, agent) = try XCTUnwrap(found)
        let chat = PhoneConversation(
            scope: AgentScope(host: "demo", machine: machine.id, agent: id), agent: agent, access: .act, client: demo.client(for: machine.id))
        chat.start()
        addTeardownBlock { @MainActor in chat.stop() }
        try await until("the chat") { chat.snapshot != nil }
        return chat
    }
    private func text(_ item: ConversationItem?) -> String? {
        if case .assistantMessage(let text)? = item?.body { text } else { nil }
    }

    func testGivenTheDemoEveryMachineShouldBeReadWhole() async throws {
        let read = try await machines()
        XCTAssertEqual(Set(read.map(\.name)), ["Mac Studio", "MacBook Pro", "Linux Server"])
        for machine in read {
            XCTAssertTrue(machine.online && machine.complete, machine.name)
            XCTAssertEqual(machine.metadataStatus, "complete", machine.metadataError ?? "")
            XCTAssertEqual(machine.registeredProjects?.count, 1)
            XCTAssertEqual(machine.worktrees?.count, 1)
            for agent in machine.agents { XCTAssertNotEqual(agent.signalPresentation().label, "Unknown", agent.name) }
        }
        XCTAssertEqual(read.flatMap(\.agents).count, DemoContent.agents.count)
        XCTAssertEqual(read.flatMap(\.agents).filter { $0.signalPresentation().needsAttention }.count, 2)
    }

    func testGivenFinishedWorkGitShouldShowTheFilesTheChatSaysChanged() {
        let made = DemoContent.changes("ag-checkout")
        XCTAssertEqual(DemoContent.git(["status", "--porcelain=v1", "-z"], changes: made), " M src/checkout/Checkout.tsx\0A  tests/checkout-speed.test.ts\0")
        XCTAssertEqual(
            DemoContent.git(["diff", "--numstat", "-z", "HEAD", "--"], changes: made),
            "1\t1\tsrc/checkout/Checkout.tsx\0" + "4\t0\ttests/checkout-speed.test.ts\0")
        XCTAssertEqual(DemoContent.git(["diff", "HEAD", "--", "src/checkout/Checkout.tsx"], changes: made), """
            diff --git a/src/checkout/Checkout.tsx b/src/checkout/Checkout.tsx
            --- a/src/checkout/Checkout.tsx
            +++ b/src/checkout/Checkout.tsx
            @@ -1,2 +1,2 @@
            -const quote = await getQuote(cart)
            +const quote = useQuote(cart)
             return <Form quote={quote} />

            """)
        XCTAssertEqual(DemoContent.git(["diff", "--cached", "--name-status", "-z", "--"], changes: made), "")
    }

    func testGivenAMessageTheAgentShouldAnswerAndSayItIsADemo() async throws {
        let chat = try await chat("ag-checkout")
        let before = chat.items.count
        let sent = await chat.send(text: "Try it with a coupon", attachments: [], mentions: [])
        XCTAssertTrue(sent, chat.error ?? "")
        try await until("the reply") { chat.items.count == before + 2 && !chat.isRunning }
        XCTAssertTrue(text(chat.items.last)?.contains("This is a demo") == true)
        XCTAssertTrue(text(chat.items.last)?.contains("storefront") == true)
        chat.refresh()
        try await until("it read again") { chat.items.count == before + 2 }
    }

    func testGivenAMessageWhileItWorksItShouldBeAnsweredNext() async throws {
        let chat = try await chat("ag-search")
        let before = chat.items.count
        let first = await chat.send(text: "One", attachments: [], mentions: [])
        let second = await chat.queueNextTurn(text: "Two", attachments: [], mentions: [])
        XCTAssertTrue(first && second, chat.error ?? "")
        try await until("both replies") { chat.items.count == before + 4 && !chat.isRunning }
        XCTAssertEqual(chat.snapshot?.queued.count, 0)
    }

    func testGivenAStopTheReplyShouldEnd() async throws {
        let slow = DemoMachines(pace: .milliseconds(200))
        let found = try await agent("ag-docs")
        let (machine, agent) = try XCTUnwrap(found)
        let chat = PhoneConversation(
            scope: AgentScope(host: "demo", machine: machine.id, agent: agent.id), agent: agent, access: .act, client: slow.client(for: machine.id))
        chat.start()
        defer { chat.stop() }
        try await until("the chat") { chat.snapshot != nil }
        _ = await chat.send(text: "Go", attachments: [], mentions: [])
        try await until("the turn") { chat.isRunning }
        chat.interrupt()
        try await until("the stop") { chat.snapshot?.turn?.status == "interrupted" }
    }

    func testGivenAPermissionAllowedTheAgentShouldPushAndFinish() async throws {
        let chat = try await chat("ag-refund")
        let request = try XCTUnwrap(chat.requests.first)
        chat.respond(to: request, decision: ConversationDecision(optionId: "once"))
        try await until("the push") { self.text(chat.items.last)?.hasPrefix("Pushed.") == true && !chat.isRunning }
        XCTAssertTrue(chat.requests.isEmpty)
        let after = try await agent("ag-refund")
        XCTAssertEqual(after?.agent.signalPresentation().needsAttention, false)
    }

    func testGivenAPermissionDeniedNothingShouldBePushed() async throws {
        let chat = try await chat("ag-refund")
        let before = chat.items.count
        chat.respond(to: try XCTUnwrap(chat.requests.first), decision: ConversationDecision(optionId: "deny"))
        try await until("the reply") { chat.items.count == before + 1 && !chat.isRunning }
        XCTAssertTrue(text(chat.items.last)?.contains("won't push") == true)
    }

    func testGivenAnAnswerTheAgentShouldGoByIt() async throws {
        let chat = try await chat("ag-onboard")
        let request = try XCTUnwrap(chat.requests.first)
        XCTAssertEqual(request.questions.count, 1)
        chat.respond(to: request, decision: ConversationDecision(answers: ["signup": ["At the start"]]))
        try await until("the reply") { self.text(chat.items.last)?.hasPrefix("At the start") == true && !chat.isRunning }
    }

    func testGivenANewAgentItShouldStartBeRenamedAndStop() async throws {
        func perform(_ action: WorkspaceRequest.Action) async -> WorkspaceOperation {
            await service.perform(WorkspaceRequest(id: UUID().uuidString, machine: "demo-studio", project: "/code/storefront", action: action))
        }
        let placed = AgentWorkspacePlacement(workspaceId: "ws-ag-checkout", anchorAgentId: "ag-checkout", leafId: 0, action: .tab)
        let layout = try await service.layout(machine: "demo-studio", project: "/code/storefront", agent: "ag-checkout")
        let started = await perform(.spawn(agentType: "codex", preset: nil, worktree: "wt-checkout", placement: .init(
            workspaceId: layout.id, anchorAgentId: placed.anchorAgentId, leafId: placed.leafId, action: placed.action)))
        XCTAssertEqual(started.state, "succeeded", started.message ?? "")
        XCTAssertNil(started.message, "and its tab is saved")
        let id = try XCTUnwrap(started.detail?.agentId)
        let renamed = await perform(.rename(agent: id, name: "Coupons"))
        XCTAssertEqual(renamed.state, "succeeded")
        let named = try await agent(id)
        XCTAssertEqual(named?.agent.name, "Coupons")
        let stopped = await perform(.stop(agent: id))
        XCTAssertEqual(stopped.state, "succeeded")
        let gone = try await agent(id)
        XCTAssertNil(gone)
        let worktree = await perform(.createWorktree(name: "coupons", parent: nil, base: .fetched))
        XCTAssertEqual(worktree.state, "succeeded", worktree.message ?? "")
        let removed = await perform(.removeWorktreeLocal(worktree: try XCTUnwrap(worktree.detail?.worktreeId)))
        XCTAssertEqual(removed.state, "succeeded", removed.message ?? "")
    }

    func testGivenTheTerminalItShouldShowItsScreenAndAnswerACommand() async throws {
        let terminal = try await service.openTerminal(machine: "demo-server", agent: "ag-term")
        defer { terminal.close() }
        try await terminal.claim(cols: 44, rows: 30)
        let size = await terminal.next()
        XCTAssertEqual(size, .size(cols: 44, rows: 30))
        guard case .output(let screen)? = await terminal.next() else { return XCTFail("no screen") }
        XCTAssertTrue(String(decoding: screen, as: UTF8.self).contains("71 passed"))
        try await terminal.input(Data("ls\r".utf8))
        guard case .output(let typed)? = await terminal.next() else { return XCTFail("no answer") }
        XCTAssertTrue(String(decoding: typed, as: UTF8.self).contains("README.md"))
        let prompted = try await service.prompt(machine: "demo-server", agent: "ag-term", text: "git status")
        XCTAssertEqual(prompted.outcome, .sent)
    }

    func testGivenAFileAChatNamesItShouldOpenAndAStaleWriteShouldBeRefused() async throws {
        let client = demo.client(for: "demo-server")
        let root = try XCTUnwrap(DemoContent.worktrees.first { $0.project == "/code/payments-api" }).path
        let path = root + "/" + (try XCTUnwrap(DemoContent.changes("ag-refund").first).path)
        guard case .fsReadResult(_, _, _, let read, _) = try await client.send(.fsRead(path: path)) else { return XCTFail("not read") }
        func write(_ path: String, _ expected: Int64) async throws -> DaemonResponse {
            try await client.send(.fsWrite(path: path, data: Data("a".utf8), expectedModifiedMs: expected, createDirs: true))
        }
        guard case .fsWriteResult = try await write(path, read) else { return XCTFail("not written") }
        for (place, expected) in [(path, read), (path, -1)] {
            guard case .error(let code, _, _) = try await write(place, expected) else { return XCTFail("overwritten") }
            XCTAssertEqual(code, "conflict")
        }
        guard case .fsWriteResult = try await write(root + "/new.txt", -1) else { return XCTFail("not created") }
    }

    func testGivenSomethingTheDemoCannotDoItShouldSaySo() async throws {
        do {
            _ = try await service.openBrowser(machine: "demo-studio", project: "/code/storefront", tab: "T")
            XCTFail("refused")
        } catch let error as AgentControlFailure {
            XCTAssertTrue(error.message.contains("Connect a computer"))
        }
    }
}
