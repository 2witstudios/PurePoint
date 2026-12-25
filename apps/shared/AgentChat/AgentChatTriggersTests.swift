import SwiftUI
import XCTest

@testable import PurePoint

private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
    try JSONDecoder().decode(type, from: Data(json.utf8))
}

private func object(_ value: some Encodable) throws -> NSDictionary {
    try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(value)) as? NSDictionary)
}

private func trigger(
    id: String = "tr-1", event: String = "turn_finished", action: String = #"{"kind":"send","message":{"text":"Go"}}"#,
    repeats: String = "every", limit: String = "null", enabled: Bool = true, paused: String = "null"
) throws -> ChatTrigger {
    try decode(
        ChatTrigger.self,
        """
        {"id":"\(id)","spec":{"event":"\(event)","action":\(action),"repeat":"\(repeats)","limit":\(limit)},
         "enabled":\(enabled),"round":0,"last":null,"paused":\(paused)}
        """)
}

private let prompts = [
    ConversationSavedPrompt(name: "pr-loop", description: "", body: "Work the PR.", file: "pr-loop.md"),
    ConversationSavedPrompt(name: "fix", description: "", body: "Fix {{BUG}}", file: "fix.md", variables: ["BUG"]),
]

/// A file of `crates/pu-core/tests/fixtures/triggers`, which the daemon and Windows tests read too.
private func fixture(_ name: String) throws -> Data {
    let root =
        ProcessInfo.processInfo.environment["PU_REPO_ROOT"].map { URL(fileURLWithPath: $0) }
        ?? URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent()
    return try Data(contentsOf: root.appendingPathComponent("crates/pu-core/tests/fixtures/triggers/\(name)"))
}

/// The words every app shows for a trigger (C4).
final class TriggerRowFixtureTests: XCTestCase {
    private struct Case: Decodable {
        let trigger: ChatTrigger
        let nowMs: Int64
        let title: String
        let status: String?
        let paused: Bool

        private enum CodingKeys: String, CodingKey {
            case trigger, title, status, paused
            case nowMs = "now_ms"
        }
    }

    func testEveryEventStartsWithTheSharedWords() throws {
        let starters = try JSONDecoder().decode([String: String].self, from: fixture("starters.json"))
        XCTAssertEqual(
            Dictionary(uniqueKeysWithValues: TriggerEvent.allCases.map { ($0.rawValue, $0.suggestedText) }), starters)
    }

    func testEveryRowReadsAsTheSharedFixtureSays() throws {
        let cases = try JSONDecoder().decode([Case].self, from: fixture("rows.json"))
        XCTAssertFalse(cases.isEmpty)
        for row in cases {
            let shown = TriggerRow(row.trigger, nowMs: row.nowMs)
            XCTAssertEqual(shown.title, row.title)
            XCTAssertEqual(shown.status, row.status, "\(row.trigger)")
            XCTAssertEqual(shown.isPaused, row.paused, "\(row.trigger)")
        }
    }
}

final class TriggerEditorTests: XCTestCase {
    func testANewTurnTriggerLoopsUntilItsDone() throws {
        let editor = TriggerEditor(event: .turnFinished)
        XCTAssertEqual(editor.repeats, [.once, .every, .untilDone])
        let draft = try XCTUnwrap(editor.draft(prompts: []))
        XCTAssertEqual(
            try object(draft),
            [
                "event": "turn_finished", "repeat": "until_done", "limit": 20,
                "action": ["kind": "send", "message": ["text": "Review your changes, then commit."]],
            ])
    }

    func testAPullRequestTriggerNeverLoops() throws {
        var editor = TriggerEditor(event: .checksFailed)
        XCTAssertEqual(editor.repeats, [.once, .every])
        editor.choose(TriggerRepeat.untilDone)
        editor.choose(TriggerEditor.Kind.run)
        XCTAssertEqual(editor.repeats, [.once, .every], "a check after another event can't repeat until it passes")
        editor.command = "make"
        let draft = try XCTUnwrap(editor.draft(prompts: []))
        XCTAssertEqual(draft.repeat, .every)
        XCTAssertNil(draft.limit, "only loops have a limit")
    }

    func testSwitchingToACheckKeepsTheLoopWithItsOwnLimit() throws {
        var editor = TriggerEditor(event: .turnFinished)
        editor.choose(TriggerEditor.Kind.run)
        XCTAssertNil(editor.draft(prompts: []), "a check needs a command")
        editor.command = "  cargo test \n"
        XCTAssertEqual(
            editor.draft(prompts: []),
            TriggerDraft(
                event: .turnFinished,
                action: .run(command: "cargo test", expectExit: nil, timeoutSecs: nil, onFail: nil),
                repeat: .untilPasses, limit: 3))
        editor.choose(TriggerEditor.Kind.send)
        XCTAssertEqual(editor.repeat, .untilDone)
        XCTAssertEqual(editor.limit, 20)
    }

    func testABlankMessageCantBeAdded() {
        var editor = TriggerEditor(event: .turnFinished)
        editor.text = " \n"
        XCTAssertNil(editor.draft(prompts: []))
    }

    func testASavedPromptAsksForItsVariables() throws {
        var editor = TriggerEditor(event: .turnFinished)
        editor.choose(TriggerEditor.Source.prompt("fix"))
        XCTAssertEqual(editor.variableNames(in: prompts), ["BUG"])
        XCTAssertNil(editor.draft(prompts: prompts), "a variable is missing")
        editor.variables["BUG"] = "the tests"
        XCTAssertEqual(
            try object(XCTUnwrap(editor.draft(prompts: prompts)).action),
            ["kind": "send", "message": ["prompt": "fix", "variables": ["BUG": "the tests"]]])
        editor.choose(TriggerEditor.Source.prompt("pr-loop"))
        XCTAssertEqual(editor.draft(prompts: prompts)?.action, .send(.prompt("pr-loop", variables: [:])))
    }

    func testTheLimitStaysBetweenOneAndAHundred() {
        var editor = TriggerEditor(event: .turnFinished)
        editor.setLimit(0)
        XCTAssertEqual(editor.limit, 1)
        editor.setLimit(500)
        XCTAssertEqual(editor.limit, 100)
    }

    /// Changing one setting must not lose the copied prompt, the exit code or the time limit.
    func testEditingAStoredTriggerKeepsWhatWasNotChanged() throws {
        let stored = try trigger(
            action: """
                {"kind":"run","command":"make","expect_exit":2,"timeout_secs":900,"on_fail":{"text":"Fix it","prompt":"fix"}}
                """, repeats: "until_passes", limit: "5")
        var editor = TriggerEditor(stored)
        XCTAssertEqual(editor.source, .copied("fix"))
        XCTAssertEqual(editor.copiedText, "Fix it")
        editor.setLimit(6)
        let draft = try XCTUnwrap(editor.draft(prompts: prompts))
        XCTAssertEqual(
            try object(draft),
            [
                "event": "turn_finished", "repeat": "until_passes", "limit": 6,
                "action": [
                    "kind": "run", "command": "make", "expect_exit": 2, "timeout_secs": 900,
                    "on_fail": ["text": "Fix it", "prompt": "fix"],
                ],
            ])
    }

    func testACheckKeepsATypedFailureMessageUntilAnotherIsChosen() throws {
        let stored = try trigger(action: #"{"kind":"run","command":"make","on_fail":{"text":"Fix it"}}"#)
        var editor = TriggerEditor(stored)
        guard case .run(_, _, _, let kept)? = editor.draft(prompts: [])?.action else { return XCTFail("no draft") }
        XCTAssertEqual(kept, .text("Fix it"))
        editor.choose(TriggerEditor.Source.typed)
        guard case .run(_, _, _, let output)? = editor.draft(prompts: [])?.action else { return XCTFail("no draft") }
        XCTAssertNil(output, "the output alone")
    }

    func testWritingOverACopiedPromptStartsFromItsText() throws {
        var editor = TriggerEditor(
            try trigger(action: #"{"kind":"send","message":{"text":"Work the PR.","prompt":"pr-loop"}}"#))
        editor.choose(TriggerEditor.Source.typed)
        XCTAssertEqual(editor.draft(prompts: prompts)?.action, .send(.text("Work the PR.")))
    }
}

final class TriggerListTests: XCTestCase {
    func testTheHeaderCountsWhatIsOnAndMarksAPause() throws {
        let list = try decode(
            AgentTriggers.self,
            """
            {"agent_id":"ag-1","revision":7,"pull_request":null,"offer_pr_events":false,"triggers":[]}
            """)
        XCTAssertEqual(list.summary, TriggerSummary(on: 0, paused: 0, revision: 7))
        let none = TriggersChip(summary: list.summary)
        XCTAssertEqual(none.text(tier: .full), "Triggers")
        XCTAssertNil(none.text(tier: .compact))
        XCTAssertEqual(none.accessibilityLabel, "Triggers, none on")
        let chip = TriggersChip(summary: TriggerSummary(on: 2, paused: 1, revision: 8))
        XCTAssertEqual(chip.text(tier: .full), "Triggers 2")
        XCTAssertEqual(chip.text(tier: .compact), "2")
        XCTAssertTrue(chip.needsAttention)
        XCTAssertEqual(chip.accessibilityLabel, "Triggers, 2 on, 1 paused")
    }

    func testANarrowHeaderMovesTriggersIntoMore() {
        let chip = TriggersChip(summary: TriggerSummary(on: 2, paused: 1, revision: 8))
        func items(_ tier: AgentChatHeaderTier) -> [AgentChatHeaderOverflow.Item] {
            AgentChatHeaderOverflow(tier: tier, context: nil, cost: nil, plan: nil, shells: nil, triggers: chip).items
        }
        XCTAssertEqual(items(.compact), [])
        XCTAssertEqual(items(.tight).last?.accessibilityLabel, "Triggers, 2 on, 1 paused")
    }

    func testAddListsEveryEventOnce() {
        let pullRequest = TriggerCatalog.pullRequest(nil)
        XCTAssertEqual(TriggerCatalog.chat.events + pullRequest.events, TriggerEvent.allCases)
        XCTAssertEqual(
            pullRequest.events.map(\.title),
            ["Checks fail", "Checks pass", "Review or comment", "Merge conflict", "Merged or closed"])
    }

    func testAddNamesTheChatsPullRequest() {
        let link = PullRequestLink(number: 702, url: "https://example.com/702", title: "Fix the pane")
        XCTAssertEqual(TriggerCatalog.pullRequest(link).title, "Pull request #702")
        XCTAssertEqual(TriggerCatalog.pullRequest(nil).title, "Pull request")
    }

    func testSubscribeIsListedUntilAllThreeEventsHaveATriggerThatIsOn() throws {
        func trigger(_ event: String, _ state: String = #""enabled":true"#) throws -> ChatTrigger {
            try decode(
                ChatTrigger.self,
                """
                {"id":"tr-\(event)",\(state),"round":0,"spec":{"event":"\(event)","repeat":"once",
                 "action":{"kind":"send","message":{"text":"My words."}}}}
                """)
        }
        XCTAssertTrue(TriggerCatalog.canSubscribe(beside: []))
        let two = [try trigger("checks_failed"), try trigger("review")]
        XCTAssertTrue(TriggerCatalog.canSubscribe(beside: two))
        XCTAssertFalse(TriggerCatalog.canSubscribe(beside: two + [try trigger("conflict")]))
        for state in [#""enabled":false"#, #""enabled":true,"paused":{"reason":"stopped","at_ms":1}"#] {
            XCTAssertTrue(TriggerCatalog.canSubscribe(beside: two + [try trigger("conflict", state)]), state)
        }
    }

    func testAPresetShowsItsCommandsBeforeItIsAdded() throws {
        let preset = try decode(
            TriggerPreset.self,
            """
            {"name":"ship-it","description":"Tidy","scope":"local","triggers":[
              {"event":"turn_finished","action":{"kind":"send","message":{"text":"/simplify"}},"repeat":"once"},
              {"event":"turn_finished","action":{"kind":"run","command":"cargo test","timeout_secs":900,
               "on_fail":{"prompt":"fix","variables":{"BUG":"it"}}},"repeat":"until_passes","limit":5}]}
            """)
        let lines = preset.triggers.map(TriggerPresetLine.init)
        XCTAssertEqual(lines.map(\.command), [nil, "cargo test"])
        XCTAssertEqual(lines.map(\.detail), ["/simplify · Once", "If it fails: fix · Until it passes · 5 rounds"])
        let broken = try decode(TriggerPreset.self, #"{"name":"x","scope":"global","error":"unknown field"}"#)
        XCTAssertEqual(broken.error, "unknown field")
    }
}

final class TriggerPresetEditorTests: XCTestCase {
    private func preset() throws -> TriggerPreset {
        try decode(
            TriggerPreset.self,
            """
            {"name":"ship-it","description":"Tidy","scope":"local","triggers":[
              {"event":"turn_finished","action":{"kind":"send","message":{"text":"/simplify"}},"repeat":"once"},
              {"event":"turn_finished","action":{"kind":"run","command":"cargo test","timeout_secs":900,
               "on_fail":{"prompt":"fix","variables":{"BUG":"it"}}},"repeat":"until_passes","limit":5}]}
            """)
    }

    func testOpeningAndSavingAPresetChangesNothing() throws {
        let preset = try preset()
        XCTAssertEqual(TriggerPresetEditor(preset).preset(prompts: prompts), preset)
        XCTAssertEqual(
            TriggerPresetEditor(preset).preset(prompts: []), preset, "its prompt isn't listed, so its variables stay")
    }

    func testTriggersKeepTheOrderTheyAreMovedTo() throws {
        var editor = TriggerPresetEditor(try preset())
        let (first, second) = (editor.items[0].id, editor.items[1].id)
        XCTAssertFalse(editor.canMove(first, by: -1))
        XCTAssertFalse(editor.canMove(second, by: 1))
        editor.move(second, by: 1)
        XCTAssertEqual(editor.items.map(\.id), [first, second])
        editor.move(second, by: -1)
        XCTAssertEqual(editor.items.map(\.id), [second, first])
        editor.remove(second)
        XCTAssertEqual(editor.items.map(\.id), [first])
    }

    func testANewPresetNeedsANameAndACompleteTrigger() throws {
        var editor = TriggerPresetEditor()
        editor.name = " tidy "
        XCTAssertNil(editor.preset(prompts: []), "no trigger yet")
        editor.add(.turnFinished)
        XCTAssertEqual(editor.preset(prompts: [])?.name, "tidy")
        editor.items[0].editor.text = ""
        XCTAssertNil(editor.preset(prompts: []))
    }

    func testANewPresetDoesNotReplaceOneOfTheSameNameAndScope() throws {
        let saved = [try preset()]
        var editor = TriggerPresetEditor()
        editor.name = "ship-it"
        XCTAssertTrue(editor.isTaken(in: saved))
        editor.scope = .global
        XCTAssertFalse(editor.isTaken(in: saved))
        XCTAssertFalse(TriggerPresetEditor(saved[0]).isTaken(in: saved), "editing it saves over it")
    }
}

@MainActor
final class AgentChatTriggersTests: XCTestCase {
    private struct Refused: LocalizedError { var errorDescription: String? { "Not allowed here." } }

    private var asked: [AgentTriggersRequest] = []
    private var answer: (AgentTriggersRequest) async throws -> AgentTriggers = { _ in throw Refused() }

    private func make() -> AgentChatTriggers {
        AgentChatTriggers(
            source: .init(
                ask: { [self] request in
                    asked.append(request)
                    return try await answer(request)
                },
                presets: { [] }, commitChecks: { _ in throw Refused() }))
    }

    private func list(
        _ revision: UInt64, _ triggers: [ChatTrigger], pullRequest: PullRequestLink? = nil, offer: Bool = false
    ) -> AgentTriggers {
        AgentTriggers(
            agentId: "ag-1", revision: revision, pullRequest: pullRequest, offerPrEvents: offer, triggers: triggers)
    }

    private let opened = PullRequestLink(number: 702, url: "https://example.com/702", title: "Fix the pane")
    private let offering = TriggerSummary(on: 0, paused: 0, revision: 1, offerPrEvents: true)

    /// Shows a status that offers the pull request's events, and waits for the list it reads.
    private func offered(_ triggers: AgentChatTriggers) async {
        answer = { _ in self.list(1, [], pullRequest: self.opened, offer: true) }
        triggers.show(offering)
        for _ in 0..<1000 where triggers.list == nil { await Task.yield() }
    }

    func testAnOpenedPullRequestIsOfferedAndNothingIsAddedByItself() async {
        let triggers = make()
        XCTAssertNil(triggers.offer)
        await offered(triggers)
        XCTAssertEqual(triggers.offer, opened)
        XCTAssertEqual(asked, [.get])
    }

    func testSubscribingIsOneRequestAndEndsTheOffer() async {
        let triggers = make()
        await offered(triggers)
        answer = { _ in self.list(2, [], pullRequest: self.opened) }
        let subscribed = await triggers.change(.subscribe)
        XCTAssertTrue(subscribed)
        XCTAssertEqual(asked, [.get, .subscribe])
        XCTAssertNil(triggers.offer)
    }

    func testDismissingEndsTheOfferEvenWhenAnOldStatusRepeatsIt() async {
        let triggers = make()
        await offered(triggers)
        answer = { _ in self.list(1, [], pullRequest: self.opened) }
        await triggers.change(.dismissOffer)
        XCTAssertEqual(asked, [.get, .dismissOffer])
        XCTAssertNil(triggers.offer)
        triggers.show(offering)
        XCTAssertNil(triggers.offer)
    }

    func testARefusedAnswerKeepsTheOfferAndSaysWhy() async {
        let triggers = make()
        await offered(triggers)
        answer = { _ in throw Refused() }
        let subscribed = await triggers.change(.subscribe)
        XCTAssertFalse(subscribed)
        XCTAssertEqual(triggers.offer, opened)
        XCTAssertEqual(triggers.error, "Not allowed here.")
    }

    func testAChangeUpdatesTheHeaderAtOnce() async throws {
        let stored = try trigger()
        let triggers = make()
        triggers.show(TriggerSummary(on: 0, paused: 0, revision: 1))
        answer = { _ in self.list(2, [stored]) }
        let changed = await triggers.change(.set(id: "tr-1", .on))
        XCTAssertTrue(changed)
        XCTAssertEqual(triggers.summary, TriggerSummary(on: 1, paused: 0, revision: 2))
        XCTAssertEqual(triggers.list?.triggers, [stored])
    }

    func testARefusalSaysWhyAndKeepsTheList() async throws {
        let stored = try trigger()
        let triggers = make()
        answer = { _ in self.list(1, [stored]) }
        await triggers.load()
        answer = { _ in throw Refused() }
        let changed = await triggers.change(.remove(id: "tr-1"))
        XCTAssertFalse(changed)
        XCTAssertEqual(triggers.error, "Not allowed here.")
        XCTAssertEqual(triggers.list?.triggers, [stored])
        XCTAssertFalse(triggers.isChanging)
    }

    /// The list read before a change answers after it: the change stands.
    func testALateReadDoesNotUndoAChange() async throws {
        let stored = try trigger()
        let triggers = make()
        answer = { request in
            guard request == .get else { return self.list(2, [stored]) }
            await triggers.change(.add([]))
            return self.list(1, [])
        }
        await triggers.load()
        XCTAssertEqual(triggers.list?.revision, 2)
    }

    /// Status read before a change can arrive after it.
    func testAnOlderCountDoesNotReplaceANewerOne() {
        let triggers = make()
        triggers.show(TriggerSummary(on: 2, paused: 0, revision: 5))
        triggers.show(TriggerSummary(on: 1, paused: 0, revision: 4))
        XCTAssertEqual(triggers.summary?.on, 2)
        triggers.show(TriggerSummary(on: 0, paused: 0, revision: 6))
        XCTAssertEqual(triggers.summary?.on, 0)
    }

    func testATerminalHidesTheControl() async throws {
        let triggers = make()
        XCTAssertNil(triggers.summary)
        triggers.show(TriggerSummary(on: 1, paused: 0, revision: 1))
        triggers.show(nil)
        XCTAssertNil(triggers.summary)
        XCTAssertNil(triggers.list)
    }
}

@MainActor
final class CommitChecksTests: XCTestCase {
    private let json = """
        {"hooks":"custom_hooks_path","checks":[
          {"phase":"before_push","command":"cargo clippy","timeout_secs":600,"enabled":true,"error":null},
          {"phase":"before_commit","command":"cargo fmt --check","timeout_secs":300,"enabled":false,"error":"unknown field"}]}
        """

    func testChecksAreListedByPhaseWithTheirErrors() throws {
        let checks = try decode(CommitChecks.self, json)
        XCTAssertEqual(checks.checks(.beforeCommit).map(\.error), ["unknown field"])
        XCTAssertEqual(checks.checks(.beforePush).map(\.limit), ["10 min"])
        XCTAssertEqual(checks.problem, "Not installed: this project has its own Git hooks folder.")
        XCTAssertNil(CommitChecks(hooks: .installed, checks: checks.checks).problem)
        XCTAssertNil(
            CommitChecks(hooks: .notInstalled, checks: checks.checks(.beforeCommit)).problem,
            "hooks are there only while a check is on")
        XCTAssertEqual(checks.checks.map(\.canSwitch), [true, false], "a broken one can't be turned on")
    }

    func testSwitchingACheckNamesItByPhaseAndCommand() async throws {
        let checks = try decode(CommitChecks.self, json)
        var asked: [CommitChecksRequest] = []
        let state = CommitChecksState { request in
            asked.append(request)
            return checks
        }
        await state.load()
        await state.set(checks.checks[0], enabled: false)
        XCTAssertEqual(asked, [.get, .set(.beforePush, command: "cargo clippy", enabled: false)])
    }
}

#if os(macOS)
/// The pull request offer answered from the keyboard (TRIG-ISSUE.8): the chat's own
/// screen above another text view, in a window that counts as key without taking the screen.
@MainActor
final class PullRequestOfferFocusTests: XCTestCase {
    private struct Refused: LocalizedError { var errorDescription: String? { "Not allowed here." } }

    private final class KeyWindow: NSWindow {
        override var canBecomeKey: Bool { true }
        override var isKeyWindow: Bool { true }
    }

    private struct Field: NSViewRepresentable {
        let view: NSTextView
        func makeNSView(context: Context) -> NSTextView { view }
        func updateNSView(_ view: NSTextView, context: Context) {}
    }

    /// The chat's own screen, with a message waiting: its button is between the offer and the
    /// message field, and the system would move the focus there by itself.
    private struct Chat: View {
        let triggers: AgentChatTriggers
        let snapshot: ConversationSnapshot
        let other: NSTextView

        var body: some View {
            VStack {
                AgentChatScreenContent(
                    snapshot: snapshot, draftHandle: AgentChatDraftHandle(get: { "" }, set: { _ in }),
                    actions: AgentChatActions(
                        send: { _, _, _ in false }, interrupt: {}, respond: { _, _ in }, triggers: triggers),
                    agentName: "Claude", showsHeader: false
                ) { Text("Transcript") }
                Field(view: other).frame(height: 30)
            }
            .frame(width: 700, height: 500)
        }
    }

    private let other = NSTextView()
    private var window: NSWindow!
    private var triggers: AgentChatTriggers!
    private var asked: [AgentTriggersRequest] = []
    private var reply: CheckedContinuation<AgentTriggers, Error>?

    private func list(_ revision: UInt64, offer: Bool) -> AgentTriggers {
        AgentTriggers(
            agentId: "ag-1", revision: revision,
            pullRequest: PullRequestLink(number: 702, url: "https://example.com/702", title: "Fix the pane"),
            offerPrEvents: offer, triggers: [])
    }

    override func setUp() async throws {
        // macOS reads this from the person's settings; a process can't turn it on for itself.
        try XCTSkipUnless(
            NSApplication.shared.isFullKeyboardAccessEnabled,
            "Buttons take the keyboard focus only with System Settings › Keyboard › Keyboard navigation on.")
        triggers = AgentChatTriggers(
            source: .init(
                ask: { [unowned self] request in
                    asked.append(request)
                    if request == .get { return list(1, offer: true) }
                    return try await withCheckedThrowingContinuation { reply = $0 }
                },
                presets: { [] }, commitChecks: { _ in throw Refused() }))
        triggers.show(TriggerSummary(on: 0, paused: 0, revision: 1, offerPrEvents: true))
        window = KeyWindow(
            contentRect: CGRect(x: -3000, y: -3000, width: 700, height: 500), styleMask: .borderless,
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let snapshot = try decode(
            ConversationSnapshot.self,
            #"""
            {"agent_id":"ag-1","revision":1,"thread":{"driver":"claude"},"capabilities":{},"turn":null,"requests":[],
             "items":[{"id":"u1","status":"completed","type":"user_message","text":"Hi"}],
             "session":{},"queued":[{"id":"q1","text":"Then this","state":"held"}]}
            """#)
        XCTAssertEqual(snapshot.queueCount, 1)
        window.contentView = NSHostingView(rootView: Chat(triggers: triggers, snapshot: snapshot, other: other))
        window.orderFrontRegardless()
    }

    override func tearDown() async throws {
        window?.close()
    }

    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertTrue(condition())
    }

    /// The screen's own message field.
    private var message: NSTextView? {
        func search(_ view: NSView) -> NSTextView? {
            if let text = view as? NSTextView { return text === other ? nil : text }
            return view.subviews.lazy.compactMap(search).first
        }
        return window.contentView.flatMap(search)
    }

    /// What Tab stops at on the way from the other field to the message field.
    private func tabStops() -> [NSResponder] {
        var stops: [NSResponder] = []
        window.makeFirstResponder(other)
        while stops.count < 10 {
            window.selectNextKeyView(nil)
            guard let next = window.firstResponder, next !== message, next !== other else { break }
            stops.append(next)
        }
        window.makeFirstResponder(other)
        return stops
    }

    /// Tabs to Subscribe and subscribes; returns with the change in flight. The change is started
    /// here: SwiftUI hears no key press in a window that isn't really key.
    private func subscribeFromTheOffer() async throws -> NSResponder {
        // Subscribe, Dismiss and the queued messages.
        try await waitUntil { message != nil && tabStops().count == 3 }
        // From the other field, as a person would: SwiftUI doesn't tell the bar about a focus the
        // window gave it by itself, on opening.
        try await Task.sleep(for: .milliseconds(100))
        window.selectNextKeyView(nil)
        let button = try XCTUnwrap(window.firstResponder)
        XCTAssertFalse(button is NSTextView)
        try await Task.sleep(for: .milliseconds(100))
        Task { await triggers.change(.subscribe) }
        try await waitUntil { reply != nil }
        XCTAssertEqual(asked, [.get, .subscribe])
        try await Task.sleep(for: .milliseconds(100))
        return button
    }

    func testSubscribingByKeyboardMovesTheFocusToTheMessageField() async throws {
        let button = try await subscribeFromTheOffer()
        XCTAssertTrue(window.firstResponder === button, "the focus stays while the change is in flight")
        reply?.resume(returning: list(2, offer: false))
        try await waitUntil { window.firstResponder === message }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(window.firstResponder === message)
        XCTAssertEqual(tabStops().count, 1, "only the queued messages are left")
    }

    func testTheOfferLeavesTheFocusWithSomeoneTypingElsewhere() async throws {
        _ = try await subscribeFromTheOffer()
        window.makeFirstResponder(other)
        try await Task.sleep(for: .milliseconds(100))
        reply?.resume(returning: list(2, offer: false))
        try await waitUntil { triggers.offer == nil }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertTrue(window.firstResponder === other)
    }

    func testARefusalKeepsTheFocusInTheOffer() async throws {
        let button = try await subscribeFromTheOffer()
        reply?.resume(throwing: Refused())
        try await waitUntil { triggers.error != nil }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(window.firstResponder === button)
    }
}
#endif
