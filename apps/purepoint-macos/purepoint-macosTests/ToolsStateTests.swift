import Foundation
import Testing
@testable import PurePoint

/// Keeps tools as a computer's daemon does. Its answers go through the app's own client.
nonisolated private final class ToolsDaemon: @unchecked Sendable {
    private let lock = NSLock()
    private var tools: [String: [String: Any]] = [:]
    private var revision = 1
    private var refusal: (code: String, message: String)?
    private var received: [[String: Any]] = []

    private(set) lazy var client = PresetDaemon { self.answer($0) }.client

    func requests(_ type: String) -> [[String: Any]] {
        lock.withLock { received.filter { $0["type"] as? String == type } }
    }

    func put(_ name: String, state: String = "ready", _ fields: [String: Any] = [:]) {
        lock.withLock {
            let tool: [String: Any] = ["name": name, "runs": ["kind": "web", "url": "https://\(name).example"]]
            tools[name] = ["tool": tool.merging(fields) { $1 }, "state": state, "added_at": 1]
            revision += 1
        }
    }

    func drop(_ name: String) { lock.withLock { (tools[name], revision) = (nil, revision + 1) } }

    func refuse(_ message: String?, code: String = "OWN_TOOL") {
        lock.withLock { refusal = message.map { (code, $0) } }
    }

    private func answer(_ request: [String: Any]) -> String {
        let type = request["type"] as? String ?? ""
        let isSeen = lock.withLock { type == "own_tool_list" && request["after"] as? String == "\(revision)" }
        // The daemon waits for a change here.
        if isSeen { Thread.sleep(forTimeInterval: 0.01) }
        let reply = lock.withLock { () -> [String: Any] in
            received.append(request)
            if let refusal { return ["type": "error", "code": refusal.code, "message": refusal.message] }
            let name = request["name"] as? String ?? ""
            let all: () -> [String: Any] = {
                ["type": "own_tools", "revision": "\(self.revision)", "tools": Array(self.tools.values)]
            }
            switch type {
            case "own_tool_list": return all()
            case "own_tool_save":
                let tool = request["tool"] as! [String: Any]
                let name = tool["name"] as! String
                guard tools[name] == nil || request["change"] != nil else {
                    return ["type": "error", "code": "OWN_TOOL", "message": "There is a tool \(name) already."]
                }
                tools[name] = ["tool": tool, "state": "ready", "added_at": 1]
                revision += 1
                return ["type": "own_tool", "tool": tools[name]!]
            case "own_tool_switch", "own_tool_try", "own_tool_fetch", "own_tool_signed_in", "own_tool_sign_out":
                tools[name]?["state"] = request["on"] as? Bool == false ? "off" : "running"
                revision += 1
                return ["type": "own_tool", "tool": tools[name]!]
            case "own_tool_remove":
                (tools[name], revision) = (nil, revision + 1)
                return ["type": "ok"]
            case "own_tool_sign_in": return ["type": "own_tool_sign_in_at", "url": "https://sign.example/in"]
            case "own_tools_bring_in": return all()
            default: return ["type": "ok"]
            }
        }
        return String(decoding: try! JSONSerialization.data(withJSONObject: reply), as: UTF8.self)
    }
}

@MainActor
private final class TestReturn: SignInReturn {
    private(set) var shown: [URL] = []
    private(set) var isClosed = false
    private var waiting: CheckedContinuation<String?, Never>?

    func open() async throws -> String { "http://127.0.0.1:1/signed-in" }
    func show(_ url: URL) { shown.append(url) }
    func wait() async throws -> String? { await withCheckedContinuation { waiting = $0 } }
    func come(back address: String) { finish(address) }
    func close() { (isClosed, _) = (true, finish(nil)) }

    private func finish(_ address: String?) {
        waiting?.resume(returning: address)
        waiting = nil
    }
}

/// The person's tools on every computer, and the page's edits of one.
@MainActor
struct ToolsStateTests {
    private let here = ToolsDaemon()
    private let there = ToolsDaemon()
    private let desk = ToolPlace(machineId: UUID(), name: "Desk", isHub: true)
    private let mac = ToolPlace(machineId: nil, name: "Mac")
    private let back = TestReturn()

    private func state() -> ToolsState {
        ToolsState(
            clientFor: { $0 == nil ? here.client : there.client }, makeReturn: { back }, again: .milliseconds(5))
    }

    private func library(_ tools: ToolsState) -> LibraryState {
        let client = LibraryDaemon().client
        return LibraryState(
            definitions: DefinitionsState(client: client), triggers: TriggerSettingsState(client: client),
            skills: SkillsState(client: client), tools: tools)
    }

    private func until(_ what: Comment, _ done: () -> Bool) async throws {
        for _ in 0..<400 where !done() { try await Task.sleep(for: .milliseconds(5)) }
        #expect(done(), what)
    }

    private func names(_ state: ToolsState) -> [String] { state.tools.map(\.info.tool.name) }

    // MARK: - Lists

    @Test func theListsShouldFollowEachComputerAndFailOnTheirOwn() async throws {
        here.put("beta")
        here.put("alpha")
        there.refuse("not now")
        let tools = state()
        #expect(!tools.hasLoaded)
        let following = Task { await tools.follow([mac, desk]) }
        defer { following.cancel() }
        try await until("this computer's are listed") { names(tools) == ["alpha", "beta"] }
        try await until("the other says why") { tools.places.last?.failure == "not now" }

        there.put("wiki")
        there.refuse(nil)
        try await until("it is asked again") { names(tools) == ["alpha", "beta", "wiki"] }
        #expect(tools.places.last?.failure == nil)
        here.drop("beta")
        try await until("a change shows") { names(tools) == ["alpha", "wiki"] }
    }

    @Test func aComputerThatWentShouldKeepWhatItHad() async throws {
        there.put("wiki")
        let tools = state()
        let following = Task { await tools.follow([desk]) }
        try await until("it is listed") { names(tools) == ["wiki"] }
        following.cancel()
        await following.value
        var gone = desk
        gone.isReachable = false
        await tools.follow([gone])
        #expect(names(tools) == ["wiki"])
        #expect(tools.tools.first?.place.isReachable == false)
    }

    @Test func aComputerFromBeforeToolsShouldSayWhatToDo() async throws {
        here.refuse("unknown variant `own_tool_list`", code: "PARSE_ERROR")
        let tools = state()
        let following = Task { await tools.follow([mac]) }
        defer { following.cancel() }
        try await until("it says so") { tools.places.first?.failure?.hasPrefix("Update PurePoint") == true }
    }

    // MARK: - Signing in

    @Test func signingInShouldEndWithWhereTheBrowserWent() async throws {
        here.put("linear", state: "needs_sign_in")
        let tools = state()
        let following = Task { await tools.follow([mac]) }
        defer { following.cancel() }
        try await until("it is listed") { !tools.tools.isEmpty }
        let tool = try #require(tools.tools.first)
        let signingIn = Task { try await tools.signIn(tool) }
        try await until("the browser opens") { !back.shown.isEmpty }
        #expect(tools.signingIn == [tool.id])
        await Task.yield()
        back.come(back: "http://127.0.0.1:1/signed-in?code=c")
        try await signingIn.value
        #expect(here.requests("own_tool_sign_in").first?["return_to"] as? String == "http://127.0.0.1:1/signed-in")
        #expect(here.requests("own_tool_signed_in").first?["address"] as? String == "http://127.0.0.1:1/signed-in?code=c")
        #expect(tools.signingIn.isEmpty && back.isClosed)
    }

    @Test func givingUpASignInShouldTellTheDaemonNothing() async throws {
        here.put("linear", state: "needs_sign_in")
        let tools = state()
        let following = Task { await tools.follow([mac]) }
        defer { following.cancel() }
        try await until("it is listed") { !tools.tools.isEmpty }
        let tool = try #require(tools.tools.first)
        let signingIn = Task { try await tools.signIn(tool) }
        try await until("the browser opens") { !back.shown.isEmpty }
        tools.cancelSignIn(tool)
        #expect(tools.signingIn.isEmpty)
        try await signingIn.value
        #expect(here.requests("own_tool_signed_in").isEmpty)
    }

    @Test func theAddressToComeBackToShouldTakeOnlyASignIn() async throws {
        let answer = LoopbackAnswer()
        let host = "http://127.0.0.1:\(try await answer.start())"
        let status = { (path: String) in
            let (_, response) = try await URLSession.shared.data(from: URL(string: host + path)!)
            return (response as? HTTPURLResponse)?.statusCode
        }
        #expect(try await status("/favicon.ico") == 404)
        #expect(try await status("/signed-in-not?a=b") == 404)
        #expect(try await status("/signed-in?code=a&state=b") == 200)
        #expect(try await answer.answer() == "/signed-in?code=a&state=b")
    }

    // MARK: - On the page

    /// The page with this computer's `linear` open.
    private func openLinear() async throws -> (LibraryState, DefinitionSession, Task<Void, Never>) {
        let tools = state()
        let library = library(tools)
        let following = Task { await tools.follow([mac]) }
        try await until("it is listed") { !tools.tools.isEmpty }
        library.select(.tool("local:linear"))
        let draft = try #require(library.drafts[.tool("local:linear")])
        try await until("its guide opens") { draft.editor?.currentFile != nil }
        return (library, draft, following)
    }

    private func edit(_ draft: DefinitionSession, _ change: (inout ToolDraft) -> Void) {
        guard case .tool(var tool) = draft.item else { return }
        change(&tool)
        draft.item = .tool(tool)
    }

    @Test func fieldsSecretsAndGuideShouldBeSavedAsOne() async throws {
        here.put("linear", ["off": true])
        let (library, draft, following) = try await openLinear()
        defer { following.cancel() }
        #expect(draft.editor?.currentFile?.name == "guide.md")
        #expect(!draft.isDirty)
        edit(draft) {
            $0.addName()
            ($0.named[0].name, $0.named[0].value) = ("Authorization", "key")
        }
        draft.editor?.updateContent(content: "Use it for issues.")
        #expect(library.hasUnsavedEdits(draft.id))
        await draft.save()
        #expect(draft.error == nil)
        #expect(!draft.isDirty, "a value that was sent is gone from the page")
        let sent = try #require(here.requests("own_tool_save").first)
        #expect(sent["secrets"] as? [String: String] == ["Authorization": "key"])
        #expect(sent["change"] as? String == "linear")
        let tool = sent["tool"] as? [String: Any]
        #expect(tool?["guide"] as? String == "Use it for issues.")
        #expect(tool?["off"] as? Bool == true, "saving doesn't turn it on")
        #expect(here.requests("own_tool_save").count == 1)
    }

    @Test func aCommandShouldBeSentAsWordsWithWhatTheToolRuns() async throws {
        here.put("linear", ["runs": ["kind": "program", "command": "mail", "args": [], "env": ["KEY"]]])
        let (library, _, following) = try await openLinear()
        defer { following.cancel() }
        let tool = try #require(library.tools.tools.first)
        #expect(tool.info.tool.runs.line == "mail")
        #expect(OwnTool.Runs.server(command: "npx", args: ["a b"], env: [], folder: nil).line == #"npx "a b""#)
        #expect(OwnTool.Runs.server(command: "npx", args: ["a"], env: [], folder: "/opt").line == "npx a, in /opt")
        try await library.tools.fetch("KEY", with: #"pass show "my mail""#, for: tool)
        try await library.tools.fetch("KEY", with: nil, for: tool)
        let sent = here.requests("own_tool_fetch")
        #expect(sent.map { $0["secret"] as? String } == ["KEY", "KEY"])
        #expect((sent[0]["runs"] as? [String: Any])?["command"] as? String == "mail")
        let from = sent[0]["from"] as? [String: Any]
        #expect(from?["from"] as? String == "command")
        #expect(from?["run"] as? [String] == ["pass", "show", "my mail"])
        #expect(sent[1]["from"] == nil)
    }

    @Test func turningItOffShouldNotTouchWhatIsBeingTyped() async throws {
        here.put("linear")
        let (library, draft, following) = try await openLinear()
        defer { following.cancel() }
        edit(draft) { $0.url = "https://other.example" }
        try await library.tools.turn(try #require(library.tools.tools.first), on: false)
        try await until("its row says so") { library.section(.tools).rows.first?.note == "Off" }
        guard case .tool(let now) = draft.item else { return }
        #expect(now.url == "https://other.example")
        await draft.save()
        #expect(draft.error == nil && draft.editor?.saveConflict != true)
    }

    @Test func aChangeMadeElsewhereShouldNotBeSavedOver() async throws {
        here.put("linear")
        let (_, draft, following) = try await openLinear()
        defer { following.cancel() }
        edit(draft) { $0.url = "https://mine.example" }
        here.put("linear", ["time_limit": 60])
        await draft.save()
        #expect(draft.editor?.saveConflict == true)
        #expect(here.requests("own_tool_save").isEmpty)
    }

    @Test func aToolOpenedWhileItsComputerWasAwayShouldBecomeEditable() async throws {
        // The page opens the first one by itself.
        here.put("atlas")
        here.put("linear")
        let tools = state()
        let library = library(tools)
        let following = Task { await tools.follow([mac]) }
        defer { following.cancel() }
        try await until("it is listed") { !tools.tools.isEmpty }
        here.refuse("The computer is away.", code: "UNREACHABLE")
        let asked = here.requests("own_tool_list").count
        library.select(.tool("local:linear"))
        let draft = try #require(library.drafts[.tool("local:linear")])
        try await until("it was asked for in vain") { here.requests("own_tool_list").count > asked + 4 }
        #expect(draft.editor?.currentFile == nil)
        here.refuse(nil)
        here.put("linear", ["time_limit": 60])
        await draft.refresh()
        try await until("its guide opens") { draft.editor?.currentFile != nil }
        edit(draft) { $0.url = "https://mine.example" }
        #expect(draft.canSave)
        await draft.save()
        #expect(here.requests("own_tool_save").count == 1)
    }

    @Test func theSectionShouldGroupByComputerAndHelpWhenItIsEmpty() async throws {
        let tools = state()
        let library = library(tools)
        #expect(!library.section(.tools).isLoaded)
        let following = Task { await tools.follow([mac, desk]) }
        defer { following.cancel() }
        try await until("both answered") { tools.hasLoaded }
        #expect(library.section(.tools).groups.map(\.isFirstRun) == [true])
        there.put("wiki", state: "failed")
        try await until("it is listed") { !tools.tools.isEmpty }
        let groups = library.section(.tools).groups
        #expect(groups.map(\.title) == ["Desk"])
        #expect(groups.first?.note == "hub")
        #expect(groups.first?.rows.first?.needsPerson == true)
        try await library.add(OwnTool(name: "memory", kind: .server, what: "npx memory"), to: mac)
        #expect(library.selection == .tool("local:memory"))
        #expect(library.section(.tools).groups.map(\.title) == ["Mac", "Desk"])
        try await library.delete(.tool("local:memory"), projectRoots: [])
        #expect(here.requests("own_tool_remove").count == 1)
        #expect(library.selection != .tool("local:memory"))
    }
}
