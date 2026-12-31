import XCTest
import SwiftUI

@testable import PurePoint

@MainActor
final class AgentChatComposerSubmissionTests: XCTestCase {
    private let image = ConversationAttachment(path: "/uploads/chart.png", mime: "image/png", name: "chart.png")

    func testGivenAnUnacknowledgedImageOnlySendShouldKeepTheUploadForRetry() async {
        let composer = AgentChatComposerDraft()
        composer.attachments = [
            AgentChatPendingAttachment(name: image.name, localURL: URL(fileURLWithPath: image.path), state: .uploaded(image))
        ]
        let text = Binding.constant("")

        let accepted = await composer.submit(text: text, includesAttachments: true) { _, attachments, _ in
            XCTAssertEqual(attachments, [image])
            XCTAssertEqual(composer.attachments.compactMap(\.uploaded), [image], "Pending the receipt")
            return false
        }
        XCTAssertFalse(accepted)
        XCTAssertEqual(composer.attachments.compactMap(\.uploaded), [image], "After losing the receipt")

        let retried = await composer.submit(text: text, includesAttachments: true) { _, attachments, _ in
            XCTAssertEqual(attachments, [image])
            return true
        }
        XCTAssertTrue(retried)
        XCTAssertTrue(composer.attachments.isEmpty, "After the daemon accepts the retry")
    }

    func testGivenARejectedSendShouldKeepTheExactTextAndStructuredMentions() async {
        let composer = AgentChatComposerDraft()
        composer.mentions = ["notes.md"]
        let original = "  Read @notes.md "
        var draft = original
        let text = Binding(get: { draft }, set: { draft = $0 })

        let accepted = await composer.submit(text: text, includesAttachments: false) { sent, _, mentions in
            XCTAssertEqual(sent, "Read @notes.md")
            XCTAssertEqual(mentions, [.init(path: "notes.md")])
            XCTAssertEqual(draft, original, "Pending the receipt")
            XCTAssertEqual(composer.mentions, ["notes.md"])
            return false
        }
        XCTAssertFalse(accepted)
        XCTAssertEqual(draft, original)
        XCTAssertEqual(composer.mentions, ["notes.md"])

        let retried = await composer.submit(text: text, includesAttachments: false) { _, _, mentions in
            XCTAssertEqual(mentions, [.init(path: "notes.md")])
            return true
        }
        XCTAssertTrue(retried)
        XCTAssertEqual(draft, "")
        XCTAssertTrue(composer.mentions.isEmpty)
    }

    func testGivenAPendingSendShouldPreventAMatchingSecondSubmission() async {
        let composer = AgentChatComposerDraft()
        let text = Binding.constant("Send this once")

        let accepted = await composer.submit(text: text, includesAttachments: false) { _, _, _ in
            XCTAssertTrue(composer.isSending)
            let repeated = await composer.submit(text: text, includesAttachments: false) { _, _, _ in
                XCTFail("A second send must wait for the first receipt")
                return true
            }
            XCTAssertFalse(repeated)
            return true
        }
        XCTAssertTrue(accepted)
        XCTAssertFalse(composer.isSending)
    }
}

// The approvals, header and composer rules (CHAT-3.4–3.6). Compiled into the macOS, iPad and
// iPhone test bundles, and run on its own by `apps/shared/AgentChat/check-agent-chat.py`.

private func decode<T: Decodable>(_ type: T.Type, _ json: String) -> T {
    try! JSONDecoder().decode(T.self, from: Data(json.utf8))
}

private func snapshot(
    driver: String = "claude", capabilities: String = "{}", session: String = "{}", turn: String? = nil,
    items: String = "[]", requests: String = "[]"
) -> ConversationSnapshot {
    decode(
        ConversationSnapshot.self,
        """
        {"agent_id":"a1","revision":1,"thread":{"driver":"\(driver)","model":"claude-opus"},
         "capabilities":\(capabilities),"turn":\(turn ?? "null"),"items":\(items),"requests":\(requests),
         "session":\(session)}
        """)
}

private func request(
    kind: String, title: String = "Bash", detail: String = "", reason: String? = nil, options: String, itemId: String? = nil
) -> ConversationRequest {
    decode(
        ConversationRequest.self,
        """
        {"id":"r1","kind":"\(kind)","title":"\(title)","detail":\(String(reflecting: detail)),"status":"pending",
         "reason":\(reason.map { String(decoding: try! JSONEncoder().encode($0), as: UTF8.self) } ?? "null"),
         "item_id":\(itemId.map { "\"\($0)\"" } ?? "null"),"options":\(options)}
        """)
}

private func command(_ name: String, kind: String, description: String = "", hint: String? = nil) -> ConversationCommand {
    decode(
        ConversationCommand.self,
        """
        {"name":"\(name)","kind":"\(kind)","description":"\(description)","argument_hint":\(hint.map { "\"\($0)\"" } ?? "null")}
        """)
}

// MARK: - Approvals (CHAT-3.4)

final class AgentChatApprovalTests: XCTestCase {
    private let commandOptions = """
        [{"id":"once","label":"Yes","kind":"allow_once"},
         {"id":"always","label":"Always allow cargo test","kind":"allow_always"},
         {"id":"no","label":"No","kind":"deny"}]
        """

    func testCommandApprovalHasAllowAlwaysWithTheAgentsLabelAndDenyLast() {
        let card = AgentChatApproval(request: request(kind: "command", detail: "cargo test -p pu-core", options: commandOptions))
        XCTAssertEqual(card.title, "Run this command?")
        XCTAssertEqual(card.body, .command("cargo test -p pu-core"))
        XCTAssertEqual(card.buttons.map(\.label), ["Allow", "Always allow cargo test", "Deny"])
        XCTAssertEqual(card.buttons.map(\.role), [.primary, .secondary, .deny])
        XCTAssertEqual(card.buttons.map(\.optionId), ["once", "always", "no"])
    }

    func testGenericAllowAlwaysLabelIsShortened() {
        let options = """
            [{"id":"a","label":"Allow once","kind":"allow_once"},{"id":"b","label":"Allow always","kind":"allow_always"},
             {"id":"c","label":"Reject","kind":"deny"}]
            """
        let card = AgentChatApproval(request: request(kind: "command", detail: "ls", options: options))
        XCTAssertEqual(card.buttons.map(\.label), ["Allow", "Always allow", "Deny"])
    }

    func testAQuestionThatAPhoneSignsOffersOnlyNoItself() {
        let asked = decode(
            ConversationRequest.self,
            """
            {"id":"person:signed:rq-1","kind":"tool","title":"thirdhand asks you something","status":"pending",
             "options":[{"id":"no","label":"Don't allow","kind":"deny"}]}
            """)
        XCTAssertTrue(asked.needsSignature)
        XCTAssertTrue(asked.isPersonOnly)
        XCTAssertFalse(asked.bringsPlan)
        XCTAssertEqual(AgentChatApproval(request: asked).buttons.map(\.label), ["Don't allow"])
    }

    func testAQuestionThatOnlyThePersonCanAnswerShowsItsOwnAnswers() {
        let asked = decode(
            ConversationRequest.self,
            """
            {"id":"person:rq-1","kind":"tool","title":"Send “Offer” to Ana","status":"pending",
             "detail":"App: Mail\\nMachine: studio\\nAsked by: hand",
             "options":[{"id":"once","label":"Allow once","kind":"allow_once"},
                        {"id":"job","label":"Allow for this job","kind":"allow_session"},
                        {"id":"no","label":"Don't allow","kind":"deny"}]}
            """)
        let card = AgentChatApproval(request: asked)
        XCTAssertEqual(card.title, "Send “Offer” to Ana?")
        XCTAssertEqual(card.body, .other(detail: "App: Mail\nMachine: studio\nAsked by: hand"))
        XCTAssertEqual(card.buttons.map(\.label), ["Allow once", "Allow for this job", "Don't allow"])
        XCTAssertEqual(card.buttons.map(\.role), [.primary, .secondary, .deny])
    }

    func testAQuestionThatCanBeAnsweredForGoodShowsAlwaysAndNever() {
        let asked = decode(
            ConversationRequest.self,
            """
            {"id":"person:rq-2","kind":"tool","title":"Press “Send” in Mail","status":"pending",
             "detail":"App: Mail",
             "options":[{"id":"once","label":"Allow once","kind":"allow_once"},
                        {"id":"job","label":"Allow for this job","kind":"allow_session"},
                        {"id":"always","label":"Always","kind":"allow_always"},
                        {"id":"no","label":"Don't allow","kind":"deny"},
                        {"id":"never","label":"Never","kind":"deny"}]}
            """)
        let card = AgentChatApproval(request: asked)
        XCTAssertEqual(card.buttons.map(\.optionId), ["once", "job", "always", "no", "never"])
        XCTAssertEqual(
            card.buttons.map(\.label), ["Allow once", "Allow for this job", "Always", "Don't allow", "Never"])
        XCTAssertEqual(card.buttons.map(\.role), [.primary, .secondary, .secondary, .deny, .deny])
    }

    @MainActor
    func testAnAppThatCantProveItselfSaysWhyUntilItCan() async {
        let proof = AgentChatAppProof()
        var answers: [String?] = ["it was changed on disk", nil]
        proof.check = {
            XCTAssertTrue(proof.isChecking)
            proof.failure = answers.removeFirst()
        }
        await proof.tryAgain()
        XCTAssertFalse(proof.isChecking)
        XCTAssertEqual(
            proof.failure.map(AgentChatAppProof.told),
            "This Mac can’t tell that it’s PurePoint that answers, so the answer is no: it was changed on disk. "
                + "Answer on your paired phone, or quit PurePoint and open it again.")
        await proof.tryAgain()
        XCTAssertNil(proof.failure)
    }

    func testAQuestionWithAPlanIsHereOnlyInItsStandIn() {
        let standIn = decode(
            ConversationRequest.self,
            """
            {"id":"person:plan:rq-3","kind":"tool","title":"Too old","status":"pending",
             "options":[{"id":"no","label":"Don't allow","kind":"deny"}]}
            """)
        XCTAssertTrue(standIn.isPersonOnly)
        XCTAssertTrue(standIn.bringsPlan)
        XCTAssertEqual(AgentChatApproval(request: standIn).buttons.map(\.role), [.deny])
        XCTAssertEqual(
            AgentChatApproval.refusing([
                .init(optionId: "once", label: "Allow once", role: .primary),
                .init(optionId: "no", label: "Don't allow", role: .deny),
                .init(optionId: "never", label: "Never", role: .deny),
            ]).map(\.optionId), ["no"])
        let asked = decode(
            AgentChatPlanQuestion.self,
            """
            {"type":"conversation_plan","plan":["Replace the description, en-US","And **de-DE**"],
             "request":{"id":"person:plan:rq-3","kind":"tool","title":"Replace the page?","status":"pending",
             "detail":"App: Shop","options":[{"id":"once","label":"Allow once","kind":"allow_once"},
             {"id":"no","label":"Don't allow","kind":"deny"}]}}
            """)
        XCTAssertEqual(asked.plan, ["Replace the description, en-US", "And **de-DE**"])
        XCTAssertEqual(AgentChatPlanQuestion.scroll(by: .end, height: 200), .edge(.bottom))
        XCTAssertEqual(AgentChatPlanQuestion.scroll(by: .space, height: 200), .by(160))
        XCTAssertNil(AgentChatPlanQuestion.scroll(by: .return, height: 200))
        XCTAssertEqual(asked.heading, "What it will do, in the tool's words (2)")
        XCTAssertNil(asked.whole(1), "a plan without longer texts")
        XCTAssertEqual(AgentChatApproval(request: asked.request).buttons.map(\.role), [.primary, .deny])
    }

    func testALineOfAPlanHasTheWholeTextThatIsAboutIt() {
        let asked = decode(
            AgentChatPlanQuestion.self,
            """
            {"type":"conversation_plan","plan":["Replace the name","Replace the description"],
             "texts":[{"line":2,"text":"First **line**\\nSecond line"}],
             "request":{"id":"person:plan:rq-3","kind":"tool","title":"Replace the page?","status":"pending",
             "options":[]}}
            """)
        XCTAssertNil(asked.whole(1))
        XCTAssertEqual(asked.whole(2), "First **line**\nSecond line")
    }

    func testAPlanIsReadOnceItsEndHasBeenInView() {
        let most = AgentChatPlanQuestion.maxListHeight
        func shows(_ y: CGFloat, _ height: CGFloat) -> Bool {
            AgentChatPlanQuestion.showsEnd(of: CGRect(x: 0, y: y, width: 400, height: height))
        }
        XCTAssertFalse(shows(0, 0), "not laid out yet")
        XCTAssertTrue(shows(0, most), "all of it is in view")
        XCTAssertFalse(shows(0, most * 3))
        XCTAssertFalse(shows(-most, most * 3))
        XCTAssertTrue(shows(-most * 2, most * 3), "scrolled to the end")
    }

    func testCommandWithoutAllowAlwaysShowsOnlyAllowAndDeny() {
        let options = """
            [{"id":"a","label":"Allow","kind":"allow_once"},{"id":"c","label":"Cancel","kind":"cancel"}]
            """
        let card = AgentChatApproval(request: request(kind: "command", detail: "ls", options: options))
        XCTAssertEqual(card.buttons.map(\.label), ["Allow", "Deny"])
        XCTAssertEqual(card.buttons.filter { $0.role == .primary }.count, 1)
    }

    func testGivenOnlyAnAlwaysAllowOptionShouldShowItsScopeOnThePrimaryButton() {
        let buttons = AgentChatApproval.buttons(for: [
            .init(id: "always", label: "Always allow", kind: "allow_always"),
            .init(id: "deny", label: "Deny", kind: "deny"),
        ], kind: "command")

        XCTAssertEqual(buttons.map(\.label), ["Always allow", "Deny"])
        XCTAssertEqual(buttons.map(\.role), [.primary, .deny])
    }

    func testEditApprovalCountsLinesAndOffersApplyAllWhenTheSessionOptionExists() {
        let options = """
            [{"id":"a","label":"Yes","kind":"allow_once"},{"id":"s","label":"Yes, for this session","kind":"allow_session"},
             {"id":"d","label":"No","kind":"deny"}]
            """
        let card = AgentChatApproval(
            request: request(
                kind: "file_change", title: "Services/CLIInstaller.swift",
                detail: "--- a\n+++ b\n@@ -31 +31,2 @@\n-static func installIfNeeded() {\n+static func start() {\n+static func wait() {",
                options: options))
        XCTAssertEqual(card.title, "Edit")
        guard case .edit(let path, let added, let removed, let lines) = card.body else { return XCTFail() }
        XCTAssertEqual(path, "Services/CLIInstaller.swift")
        XCTAssertEqual(added, 2)
        XCTAssertEqual(removed, 1)
        XCTAssertEqual(lines.map(\.number), [31, 31, 32])
        XCTAssertEqual(card.buttons.map(\.label), ["Apply", "Apply all edits this session", "Deny"])
    }

    func testEditWithoutSessionOptionHasNoApplyAll() {
        let options = """
            [{"id":"a","label":"Allow","kind":"allow_once"},{"id":"d","label":"Deny","kind":"deny"}]
            """
        let card = AgentChatApproval(request: request(kind: "file_change", detail: "+x", options: options))
        XCTAssertEqual(card.buttons.map(\.label), ["Apply", "Deny"])
    }

    func testEditPreviewUsesTheItemsHunksForLineNumbers() {
        let item = decode(
            ConversationItem.self,
            """
            {"id":"i1","status":"running","type":"file_change","changes":[{"path":"a.swift","kind":"modify",
             "diff":"","hunks":[{"old_start":31,"old_lines":2,"new_start":31,"new_lines":3,
             "lines":["-old"," same","+new1","+new2"]}]}]}
            """)
        let card = AgentChatApproval(
            request: request(
                kind: "file_change", options: #"[{"id":"a","label":"Allow","kind":"allow_once"}]"#, itemId: "i1"),
            items: [item])
        guard case .edit(let path, let added, let removed, let lines) = card.body else { return XCTFail() }
        XCTAssertEqual(path, "a.swift")
        XCTAssertEqual([added, removed], [2, 1])
        XCTAssertEqual(lines.map(\.number), [31, 31, 32, 33])
        XCTAssertEqual(lines.map(\.kind), [.removed, .context, .added, .added])
    }

    func testPlanSignOffNumbersStepsAndLabelsStartBuildingAndKeepPlanning() {
        let card = AgentChatApproval(
            request: request(
                kind: "plan", title: "Plan", detail: "1. Split the view\n2. Group tool calls\n\n- Add menus",
                options: #"[{"id":"y","label":"Yes","kind":"allow_once"},{"id":"n","label":"No","kind":"deny"}]"#))
        XCTAssertEqual(card.title, "Plan")
        XCTAssertEqual(card.body, .plan(["Split the view", "Group tool calls", "Add menus"]))
        XCTAssertEqual(card.buttons.map(\.label), ["Start building", "Keep planning"])
    }

    func testACardShowsTheRequestsReasonUnderItsHeading() {
        let reason = "Claude's safety check asks even in Bypass permissions: Dangerous rm operation on statically-unresolvable target: command substitution output"
        let card = AgentChatApproval(
            request: request(
                kind: "command", detail: "rm -rf $(cat dirs)", reason: "  \(reason)\n",
                options: #"[{"id":"y","label":"Allow","kind":"allow_once"},{"id":"n","label":"Deny","kind":"deny"}]"#))
        XCTAssertEqual(card.title, "Run this command?")
        XCTAssertEqual(card.reason, reason, "the field, trimmed")
        XCTAssertEqual(card.body, .command("rm -rf $(cat dirs)"))

        for kind in ["file_change", "tool", "plan"] {
            XCTAssertEqual(
                AgentChatApproval(request: request(kind: kind, reason: "Outside the workspace", options: "[]")).reason,
                "Outside the workspace", kind)
        }
    }

    func testACardWithoutAReasonIsUnchangedAndTheTitleIsNeverParsed() {
        let card = AgentChatApproval(request: request(kind: "command", detail: "cargo test", options: "[]"))
        XCTAssertEqual(card.title, "Run this command?")
        XCTAssertNil(card.reason)
        XCTAssertNil(
            AgentChatApproval(request: request(kind: "tool", reason: " \n ", options: "[]")).reason,
            "a blank reason is none")

        let dashed = AgentChatApproval(request: request(kind: "tool", title: "Fetch — docs.rs", options: "[]"))
        XCTAssertEqual(dashed.title, "Fetch — docs.rs?", "a plain title is shown whole, dash and all")
        XCTAssertNil(dashed.reason)
        let bare = AgentChatApproval(request: request(kind: "command", title: "Bash — Delete the build", options: "[]"))
        XCTAssertEqual(bare.body, .command("Bash — Delete the build"))
        XCTAssertNil(bare.reason)

        let question = decode(
            ConversationRequest.self,
            #"{"id":"r","kind":"question","title":"Questions","reason":"Why","status":"pending","questions":[{"id":"a","question":"A?"},{"id":"b","question":"B?"}]}"#)
        XCTAssertNil(AgentChatApproval(request: question).reason, "question cards carry no reason")
        let mcp = decode(
            ConversationRequest.self,
            #"{"id":"e","kind":"question","title":"Sign in","reason":"Why","status":"pending","server":"docs","url":"https://docs.example.com/login","options":[{"id":"accept","label":"Done","kind":"allow_once"}]}"#)
        XCTAssertNil(AgentChatApproval(request: mcp).reason, "MCP cards carry no reason")
    }

    func testOtherToolAsksWithAQuestionMarkAndKeepsTheAgentsOptions() {
        let card = AgentChatApproval(
            request: request(
                kind: "tool", title: "WebFetch", detail: "https://example.com",
                options: #"[{"id":"y","label":"Allow","kind":"allow_once"},{"id":"x","label":"Open in browser","kind":"other"},{"id":"n","label":"No","kind":"deny"}]"#))
        XCTAssertEqual(card.title, "WebFetch?")
        XCTAssertEqual(card.buttons.map(\.label), ["Allow", "Open in browser", "Deny"])
    }

    func testQuestionAnswersNeedEveryQuestionAndCustomTextReplacesASingleChoice() {
        let question = decode(
            ConversationQuestion.self,
            #"{"id":"q","question":"Which apps first?","options":[{"label":"macOS"},{"label":"Windows"}],"allow_custom":true}"#)
        let multi = decode(
            ConversationQuestion.self,
            #"{"id":"m","question":"Which?","options":[{"label":"A"},{"label":"B"}],"multi_select":true}"#)
        XCTAssertNil(AgentChatApproval.answers(for: [question, multi], picked: ["q": ["macOS"]], typed: [:]))
        XCTAssertEqual(
            AgentChatApproval.answers(for: [question, multi], picked: ["q": ["macOS"], "m": ["B", "A"]], typed: [:]),
            ["q": ["macOS"], "m": ["A", "B"]])
        XCTAssertEqual(
            AgentChatApproval.answers(for: [question], picked: ["q": ["macOS"]], typed: ["q": " iPhone "]),
            ["q": ["iPhone"]])
        XCTAssertNil(
            AgentChatApproval.answers(for: [multi], picked: [:], typed: ["m": "C"]),
            "text is ignored where the agent takes no custom answer")
    }

    func testASecretQuestionMasksItsTypedAnswer() {
        let secret = decode(
            ConversationQuestion.self,
            #"{"id":"key","question":"API key?","options":[],"allow_custom":true,"secret":true}"#)
        let plain = decode(
            ConversationQuestion.self,
            #"{"id":"q","question":"Which apps first?","options":[{"label":"macOS"}],"allow_custom":true}"#)
        XCTAssertEqual(
            AgentChatApproval.TypedAnswer(secret, label: "API key"),
            .init(placeholder: "API key", accessibilityLabel: "API key", masked: true))
        XCTAssertEqual(
            AgentChatApproval.TypedAnswer(plain, label: "Apps"),
            .init(placeholder: "Something else…", accessibilityLabel: "Something else", masked: false),
            "a question with choices offers Something else, unmasked")
        XCTAssertEqual(
            AgentChatApproval.answers(for: [secret], picked: [:], typed: ["key": " sk-123 "]), ["key": ["sk-123"]],
            "the masked text is still the answer")
    }

        func testRadioReplacesAndCheckboxToggles() {
        let radio = decode(ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"},{"label":"B"}]}"#)
        let check = decode(
            ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"}],"multi_select":true}"#)
        XCTAssertEqual(AgentChatApproval.toggle("B", in: radio, current: ["A"]), ["B"])
        XCTAssertEqual(AgentChatApproval.toggle("A", in: check, current: ["A"]), [])
        XCTAssertEqual(AgentChatApproval.toggle("B", in: check, current: ["A"]), ["A", "B"])
    }

    func testGivenTypedTextWhereTheAgentTakesNoCustomAnswerShouldLeaveTheQuestionUnanswered() {
        let closed = decode(
            ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"}],"multi_select":true}"#)
        let open = decode(ConversationQuestion.self, #"{"id":"o","question":"Why?"}"#)
        XCTAssertEqual(AgentChatApproval.answer(for: closed, picked: [], typed: "C"), [])
        XCTAssertEqual(AgentChatApproval.answer(for: open, picked: [], typed: " because "), ["because"])
    }

    func testGivenTheSecondPageWithTheFirstAnsweredShouldMarkAnsweredCurrentAndOpenSteps() {
        let questions = ["a", "b", "c"].map {
            decode(ConversationQuestion.self, #"{"id":"\#($0)","question":"?","options":[{"label":"A"}]}"#)
        }
        XCTAssertEqual(
            AgentChatApproval.steps(for: questions, page: 1, picked: ["a": ["A"], "c": []], typed: [:]),
            [.answered, .current, .open])
    }

    func testGivenSeveralQuestionsShouldCountThePageAndGivenOneShouldShowNoCounter() {
        XCTAssertEqual(AgentChatApproval.counter(page: 1, count: 3), "2 of 3")
        XCTAssertNil(AgentChatApproval.counter(page: 0, count: 1))
    }

    func testGivenASingleChoicePickBeforeTheLastPageShouldMoveOnAndOtherwiseStay() {
        let radio = decode(ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"}]}"#)
        let check = decode(
            ConversationQuestion.self, #"{"id":"m","question":"?","options":[{"label":"A"}],"multi_select":true}"#)
        XCTAssertTrue(AgentChatApproval.advancesOnPick(radio, page: 0, count: 3))
        XCTAssertFalse(AgentChatApproval.advancesOnPick(radio, page: 1, count: 2), "the last page waits for Answer")
        XCTAssertFalse(AgentChatApproval.advancesOnPick(check, page: 0, count: 3), "multi-select waits for Next")
    }

    func testGivenANumberKeyShouldPickTheMatchingOptionAndIgnoreKeysPastTheList() {
        XCTAssertEqual(AgentChatApproval.shortcut("1", optionCount: 2), 0)
        XCTAssertEqual(AgentChatApproval.shortcut("2", optionCount: 2), 1)
        XCTAssertNil(AgentChatApproval.shortcut("3", optionCount: 2))
        XCTAssertNil(AgentChatApproval.shortcut("0", optionCount: 9))
        XCTAssertNil(AgentChatApproval.shortcut("a", optionCount: 9))
    }

    func testGivenQuestionKeysShouldPickGoOnAndGoBack() {
        func action(_ key: AgentChatQuestionKey, page: Int = 1, canGoOn: Bool = true) -> AgentChatQuestionKeyAction? {
            AgentChatApproval.keyAction(key, modified: false, typing: false, enabled: true, canGoOn: canGoOn, page: page, optionCount: 3)
        }
        XCTAssertEqual(action(.character("2")), .pick(1))
        XCTAssertEqual(action(.enter), .goOn)
        XCTAssertEqual(action(.escape), .back)
        XCTAssertNil(action(.escape, page: 0), "nothing before the first page")
        XCTAssertNil(action(.enter, canGoOn: false), "an unanswered page waits")
    }

    func testGivenAModifierHeldShouldLeaveTheKeyToTheApp() {
        XCTAssertNil(AgentChatApproval.keyAction(
            .character("1"), modified: true, typing: false, enabled: true, canGoOn: true, page: 0, optionCount: 3))
        XCTAssertNil(AgentChatApproval.keyAction(
            .enter, modified: true, typing: false, enabled: true, canGoOn: true, page: 0, optionCount: 3))
    }

    func testGivenTypingInSomethingElseShouldTreatNumbersAndEscapeAsText() {
        XCTAssertNil(AgentChatApproval.keyAction(
            .character("1"), modified: false, typing: true, enabled: true, canGoOn: true, page: 1, optionCount: 3))
        XCTAssertNil(AgentChatApproval.keyAction(
            .escape, modified: false, typing: true, enabled: true, canGoOn: true, page: 1, optionCount: 3))
    }

    func testGivenACardThatIsSendingShouldIgnoreEveryKey() {
        XCTAssertNil(AgentChatApproval.keyAction(
            .escape, modified: false, typing: false, enabled: false, canGoOn: true, page: 1, optionCount: 3))
        XCTAssertNil(AgentChatApproval.keyAction(
            .character("1"), modified: false, typing: false, enabled: false, canGoOn: true, page: 1, optionCount: 3))
    }

    func testGivenMoreThanNineOptionsShouldNumberOnlyTheFirstNine() {
        XCTAssertEqual(AgentChatApproval.keyLabel(0), "1")
        XCTAssertEqual(AgentChatApproval.keyLabel(8), "9")
        XCTAssertNil(AgentChatApproval.keyLabel(9))
    }

    private var radio: ConversationQuestion {
        decode(ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"}],"allow_custom":true}"#)
    }

    func testGivenASingleChoicePickShouldMoveOnOnceTheDelayPasses() {
        var pager = AgentChatQuestionPager(count: 3)
        pager.picked(radio)
        XCTAssertTrue(pager.advance(at: 10))
        XCTAssertEqual(pager.page, 1)
    }

    func testGivenBackBeforeTheDelayPassesShouldCancelTheMove() {
        var pager = AgentChatQuestionPager(count: 3)
        pager.go(to: 1)
        pager.picked(radio)
        pager.go(to: 0)
        XCTAssertFalse(pager.advance(at: 10))
        XCTAssertEqual(pager.page, 0)
    }

    func testGivenTypingBeforeTheDelayPassesShouldStayOnThePage() {
        var pager = AgentChatQuestionPager(count: 3)
        pager.picked(radio)
        pager.cancelAdvance()
        XCTAssertFalse(pager.advance(at: 10))
        XCTAssertEqual(pager.page, 0)
    }

    func testGivenAPickOnTheLastPageShouldNotMoveOn() {
        var pager = AgentChatQuestionPager(count: 2)
        pager.go(to: 1)
        pager.picked(radio)
        XCTAssertFalse(pager.advance(at: 10))
        XCTAssertEqual(pager.page, 1)
    }

    func testGivenATapJustAfterAPickMovedOnShouldIgnoreItAsADoubleClick() {
        var pager = AgentChatQuestionPager(count: 3)
        pager.picked(radio)
        _ = pager.advance(at: 10)
        XCTAssertFalse(pager.acceptsTap(at: 10.1))
        XCTAssertTrue(pager.acceptsTap(at: 10.3))
        var manual = AgentChatQuestionPager(count: 3)
        manual.go(to: 1)
        XCTAssertTrue(manual.acceptsTap(at: 0), "Next and Back take the next click at once")
    }

    func testQuestionCardTitleIsTheQuestion() {
        let r = decode(
            ConversationRequest.self,
            #"{"id":"r","kind":"question","title":"Question","status":"pending","questions":[{"id":"q","question":"Which apps first?"}]}"#)
        let card = AgentChatApproval(request: r)
        XCTAssertEqual(card.title, "Which apps first?")
        XCTAssertTrue(card.buttons.isEmpty)
    }
}

// MARK: - Header (CHAT-3.5)

final class AgentChatHeaderTests: XCTestCase {
    private func turn(_ status: String, startedAt: Int64 = 1_000_000) -> ConversationTurn {
        ConversationTurn(id: "t", status: status, startedAtMs: startedAt)
    }

    func testStatusPillDerivation() {
        XCTAssertEqual(AgentChatStatus.derive(turn: nil, pendingRequests: 0, nowMs: 0), .ready)
        XCTAssertEqual(AgentChatStatus.derive(turn: turn("completed"), pendingRequests: 0, nowMs: 0), .ready)
        XCTAssertEqual(AgentChatStatus.derive(turn: turn("interrupted"), pendingRequests: 0, nowMs: 0), .ready)
        XCTAssertEqual(AgentChatStatus.derive(turn: turn("failed"), pendingRequests: 0, nowMs: 0), .failed)
        XCTAssertEqual(
            AgentChatStatus.derive(turn: turn("running"), pendingRequests: 0, nowMs: 1_048_900), .working(seconds: 48))
        XCTAssertEqual(AgentChatStatus.derive(turn: turn("running"), pendingRequests: 1, nowMs: 1_048_900), .waiting)
    }

    func testStatusLabels() {
        XCTAssertEqual(AgentChatStatus.ready.label, "Ready")
        XCTAssertEqual(AgentChatStatus.working(seconds: 48).label, "Working · 0:48")
        XCTAssertEqual(AgentChatStatus.working(seconds: 3723).label, "Working · 1:02:03")
        XCTAssertEqual(AgentChatStatus.waiting.label, "Waiting for you")
        XCTAssertEqual(AgentChatStatus.failed.label, "Failed")
    }

    func testTokenAbbreviations() {
        XCTAssertEqual(AgentChatFormat.tokens(999), "999")
        XCTAssertEqual(AgentChatFormat.tokens(48_200), "48.2k")
        XCTAssertEqual(AgentChatFormat.tokens(76_000), "76k")
        XCTAssertEqual(AgentChatFormat.tokens(200_000), "200k")
        XCTAssertEqual(AgentChatFormat.tokens(999_700), "1M")
        XCTAssertEqual(AgentChatFormat.tokens(1_200_000), "1.2M")
    }

    func testCostFormatting() {
        XCTAssertEqual(AgentChatFormat.cost(ConversationCost(amount: 0.4249, currency: "USD")), "$0.42")
        XCTAssertEqual(AgentChatFormat.cost(ConversationCost(amount: 0.004, currency: "USD")), "<$0.01")
        XCTAssertEqual(AgentChatFormat.cost(ConversationCost(amount: 0, currency: "USD")), "$0.00")
        XCTAssertEqual(AgentChatFormat.cost(ConversationCost(amount: 1.5, currency: "EUR")), "1.50 EUR")
    }

    func testContextRingNeedsAWindowAndHidesWithoutUsage() {
        let full = snapshot(session: #"{"usage":{"context_used":76000,"context_window":200000}}"#)
        let context = AgentChatContextUsage(usage: full.session.usage)
        XCTAssertEqual(context?.summary, "76k of 200k")
        XCTAssertEqual(context?.percent, 38)
        XCTAssertEqual(context?.headerText, "38%")
        XCTAssertEqual(context?.accessibilityLabel, "Context used: 38 percent of 200k tokens")
        let noWindow = AgentChatContextUsage(usage: snapshot(session: #"{"usage":{"context_used":76000}}"#).session.usage)
        XCTAssertNil(noWindow?.percent)
        XCTAssertEqual(noWindow?.headerText, "76k")
        let emptyWindow = AgentChatContextUsage(
            usage: snapshot(session: #"{"usage":{"context_used":0,"context_window":200000}}"#).session.usage)
        XCTAssertEqual(emptyWindow?.headerText, "0%")
        XCTAssertNil(AgentChatContextUsage(usage: nil))
    }

    func testCostIsHiddenWithoutTheCapability() {
        let session = #"{"usage":{"context_used":1,"cost":{"amount":0.42,"currency":"USD"}}}"#
        XCTAssertNil(AgentChatUsageSummary.cost(snapshot(session: session)))
        XCTAssertEqual(AgentChatUsageSummary.cost(snapshot(capabilities: #"{"cost":true}"#, session: session)), "$0.42")
    }

    func testUsagePopoverRows() {
        let s = snapshot(
            capabilities: #"{"cost":true,"compact":true}"#,
            session: """
                {"usage":{"context_used":76000,"context_window":200000,
                  "total":{"input_tokens":48200,"cache_read_tokens":21600,"output_tokens":6100},
                  "cost":{"amount":0.42,"currency":"USD"}},
                 "models":[{"id":"opus","label":"Opus 5.5"}],"current_model":"opus",
                 "mcp_servers":[{"name":"a","status":"connected"},{"name":"b","status":"connected"},{"name":"c","status":"failed"}],
                 "account":{"label":"me","plan":"Max plan"}}
                """)
        let usage = AgentChatUsageSummary(snapshot: s)
        XCTAssertEqual(usage.tokenRows.map(\.label), ["Input", "Cached", "Output", "Cost this chat"])
        XCTAssertEqual(usage.tokenRows.map(\.value), ["48.2k", "21.6k", "6.1k", "$0.42"])
        XCTAssertEqual(usage.model, "Opus 5.5")
        XCTAssertEqual(usage.mcp, .init(text: "2 of 3 connected", allConnected: false))
        XCTAssertEqual(usage.account, "Max plan")
        XCTAssertTrue(usage.canCompact)

        let bare = AgentChatUsageSummary(snapshot: snapshot())
        XCTAssertTrue(bare.tokenRows.isEmpty)
        XCTAssertNil(bare.mcp)
        XCTAssertNil(bare.account)
        XCTAssertFalse(bare.canCompact)
        XCTAssertEqual(bare.model, "claude-opus", "falls back to the thread's model")
        XCTAssertEqual(AgentChatUsageSummary.mcp([.init(name: "a", status: "connected")])?.text, "1 connected")
    }

    func testTitleAndSubtitle() {
        XCTAssertEqual(AgentChatHeaderText.title(sessionTitle: "Fix stale daemon", agentName: "Claude", isEmpty: false), "Fix stale daemon")
        XCTAssertEqual(AgentChatHeaderText.title(sessionTitle: nil, agentName: "Claude", isEmpty: false), "Claude")
        XCTAssertEqual(
            AgentChatHeaderText.title(sessionTitle: nil, agentName: "Claude", isEmpty: false, fallbackTitle: "Release reviewer"),
            "Release reviewer")
        XCTAssertEqual(AgentChatHeaderText.title(sessionTitle: " ", agentName: "Codex", isEmpty: true), "New chat · Codex")
        XCTAssertEqual(
            AgentChatHeaderText.subtitle(agentName: "Claude", project: "purepoint", branch: "pu/x"),
            "Claude · purepoint · pu/x")
        XCTAssertEqual(AgentChatHeaderText.subtitle(agentName: "Claude", project: "purepoint", branch: nil), "Claude · purepoint")
    }

    func testPlanProgressUsesTheNewestPlan() {
        let items = """
            [{"id":"p1","status":"completed","type":"plan","entries":[{"text":"old","status":"pending"}]},
             {"id":"p2","status":"completed","type":"plan","entries":[
               {"text":"a","status":"completed"},{"text":"b","status":"completed"},{"text":"c","status":"completed"},
               {"text":"d","status":"in_progress"},{"text":"e","status":"pending"}]}]
            """
        let plan = AgentChatPlanProgress(items: snapshot(items: items).items)
        XCTAssertEqual(plan?.countText, "3 of 5")
        XCTAssertEqual(plan?.chipText, "Plan · 3 of 5")
        XCTAssertEqual(plan?.fraction ?? 0, 0.6, accuracy: 0.0001)
        XCTAssertEqual(plan?.steps.map(\.state), [.done, .done, .done, .active, .todo])
        XCTAssertNil(AgentChatPlanProgress(items: []))
    }

    func testPlanPanelSitsBesideTheTranscriptOnlyWhenWide() {
        XCTAssertTrue(AgentChatLayout.showsPlanBeside(width: 1040))
        XCTAssertFalse(AgentChatLayout.showsPlanBeside(width: 900))
    }
}

// MARK: - Composer (CHAT-3.6)

final class AgentChatComposerMenuTests: XCTestCase {
    private let commands = [
        command("review", kind: "command", description: "Review the changes"),
        command("resume", kind: "command", description: "Pick up an earlier session"),
        command("rust-skills", kind: "skill", description: "Rust guidelines"),
        command("Explore", kind: "agent", description: "Explore agent"),
    ]
    private let prompts = [ConversationSavedPrompt(name: "refactor", description: "", body: "Refactor this\n", file: "refactor.md")]

    func testSlashMenuGroupsCommandsSkillsAndSavedPrompts() {
        let groups = AgentChatMenu.slashGroups(query: "", commands: commands, savedPrompts: prompts)
        XCTAssertEqual(groups.map(\.title), ["Commands", "Skills", "Saved prompts"])
        XCTAssertEqual(groups[0].rows.map(\.title), ["/review", "/resume", "/Explore"], "agent kind joins Commands")
        XCTAssertEqual(groups[2].rows.first?.detail, "PurePoint · refactor.md")
    }

    func testSlashMenuFiltersAndDropsEmptyGroups() {
        let groups = AgentChatMenu.slashGroups(query: "re", commands: commands, savedPrompts: prompts)
        XCTAssertEqual(groups.map(\.title), ["Commands", "Saved prompts"])
        XCTAssertEqual(groups[0].rows.map(\.title), ["/review", "/resume", "/Explore"], "prefix matches before contains")
        XCTAssertTrue(AgentChatMenu.slashGroups(query: "zzz", commands: commands, savedPrompts: prompts).isEmpty)
    }

    func testCodexCommandsRefusedDuringATurnSayAfterThisTurn() {
        let running = snapshot(driver: "codex", turn: #"{"id":"t","status":"running"}"#)
        let waiting = AgentChatMenu.waitingCommands(running)
        XCTAssertEqual(waiting, ["review", "compact", "plan", "fork", "init", "resume", "new"])
        XCTAssertTrue(AgentChatMenu.waitingCommands(snapshot(driver: "codex")).isEmpty)
        XCTAssertTrue(AgentChatMenu.waitingCommands(snapshot(driver: "claude", turn: #"{"id":"t","status":"running"}"#)).isEmpty)
        let rows = AgentChatMenu.slashGroups(query: "", commands: commands, savedPrompts: [], waiting: waiting)[0].rows
        XCTAssertEqual(rows.map(\.waits), ["after this turn", "after this turn", nil])
        XCTAssertEqual(rows[0].accessibilityLabel, "/review, Review the changes, after this turn")
        XCTAssertEqual(rows[2].accessibilityLabel, "/Explore, Explore agent")
    }

    func testTheIPhoneContextLineIsReadInFull() {
        XCTAssertEqual(
            AgentChatHeaderText.placeLabel(project: "purepoint", branch: "main", machine: "Studio"),
            "Project purepoint, branch main, machine Studio")
        XCTAssertEqual(
            AgentChatHeaderText.placeLabel(project: "purepoint", branch: nil, machine: "Studio"),
            "Project purepoint, machine Studio")
    }

    func testChoosingReviewOpensTheReviewPickerWhenOffered() {
        let row = AgentChatMenu.slashGroups(query: "review", commands: commands, savedPrompts: [])[0].rows[0]
        var caps = ConversationCapabilities()
        XCTAssertFalse(AgentChatMenu.opensReview(row, capabilities: caps))
        caps.reviewTargets = true
        XCTAssertTrue(AgentChatMenu.opensReview(row, capabilities: caps))
        let resume = AgentChatMenu.slashGroups(query: "resume", commands: commands, savedPrompts: [])[0].rows[0]
        XCTAssertFalse(AgentChatMenu.opensReview(resume, capabilities: caps))
    }

    func testReviewSentAloneOpensThePickerAndOtherCommandsGoToTheAgent() {
        var caps = ConversationCapabilities()
        XCTAssertFalse(AgentChatMenu.opensReview(sending: "/review", capabilities: caps), "not offered: sent as typed")
        caps.reviewTargets = true
        XCTAssertTrue(AgentChatMenu.opensReview(sending: " /review\n", capabilities: caps))
        XCTAssertFalse(AgentChatMenu.opensReview(sending: "/review look at errors", capabilities: caps), "the driver takes arguments")
        XCTAssertFalse(AgentChatMenu.opensReview(sending: "/permissions", capabilities: caps))
    }

    /// CX-I: a Codex terminal command goes to the agent as typed; its refusal ("/permissions is a
    /// Codex terminal command. Choose what Codex may do with …") is the chat's error and the
    /// draft stays, as Windows.
    @MainActor
    func testARefusedCodexTerminalCommandKeepsTheDraftForTheAgentsEquivalent() async {
        let composer = AgentChatComposerDraft()
        var draft = "/permissions"
        let text = Binding(get: { draft }, set: { draft = $0 })
        var sent: [String] = []
        let accepted = await composer.submit(text: text, includesAttachments: false) { message, _, _ in
            sent.append(message)
            return false
        }
        XCTAssertFalse(accepted)
        XCTAssertEqual(sent, ["/permissions"], "sent to the driver, not handled here")
        XCTAssertEqual(draft, "/permissions")
    }

    func testInlineSlashMenuOnlyOffersSkills() {
        let groups = AgentChatMenu.slashGroups(query: "", commands: commands, savedPrompts: prompts, skillsOnly: true)
        XCTAssertEqual(groups.map(\.title), ["Skills"])
        XCTAssertEqual(AgentChatMenu.rows(groups).map(\.title), ["/rust-skills"])
    }

    func testSlashMenuShowsAtMostEightPerGroup() {
        let many = (0..<20).map { command("cmd\($0)", kind: "command") }
        XCTAssertEqual(AgentChatMenu.slashGroups(query: "cmd", commands: many, savedPrompts: []).first?.rows.count, 8)
    }

    func testFuzzyRankingPrefersPrefixThenContainsThenSubsequence() {
        let names = ["unrelated", "MyStateView", "EditorState", "state"]
        XCTAssertEqual(
            ChatFuzzyMatch.rank(names, query: "state", name: { $0 }, text: { $0 }), ["state", "MyStateView", "EditorState"])
        XCTAssertEqual(ChatFuzzyMatch.score(query: "st", name: "state"), ChatFuzzyMatch.prefixScore)
        XCTAssertEqual(ChatFuzzyMatch.score(query: "edst", name: "EditorState"), ChatFuzzyMatch.subsequenceScore)
        XCTAssertNil(ChatFuzzyMatch.score(query: "edst", name: "EditorState", allowSubsequence: false))
        XCTAssertEqual(ChatFuzzyMatch.score(query: "", name: "x"), 0)
    }

    func testFileMenuShowsNameAndFolder() {
        let files = [
            ConversationFileEntry(relativePath: "apps/shared/AgentChat/AgentChatView.swift"),
            ConversationFileEntry(relativePath: "docs/guide/chat-agents.md"),
            ConversationFileEntry(relativePath: "README.md"),
        ]
        let rows = AgentChatMenu.rows(AgentChatMenu.fileGroups(query: "agentchat", files: files))
        XCTAssertEqual(rows.first?.title, "AgentChatView.swift")
        XCTAssertEqual(rows.first?.detail, "apps/shared/AgentChat")
        XCTAssertEqual(AgentChatMenu.rows(AgentChatMenu.fileGroups(query: "readme", files: files)).first?.detail, "")
        XCTAssertTrue(AgentChatMenu.fileGroups(query: "nothing-matches", files: files).isEmpty)
    }

    func testChoosingARowInsertsCommandPromptOrMention() {
        let rows = AgentChatMenu.rows(AgentChatMenu.slashGroups(query: "", commands: commands, savedPrompts: prompts))
        XCTAssertEqual(AgentChatMenu.insertion(for: rows[0]), "/review ")
        XCTAssertEqual(AgentChatMenu.insertion(for: rows.last!), prompts[0].body)
        let file = AgentChatMenuRow(id: "f", title: "a.rs", detail: "src", action: .file(path: "src/a.rs"))
        XCTAssertEqual(AgentChatMenu.insertion(for: file), "@src/a.rs ")
        let trigger = ChatComposerTrigger.find(in: "/re", cursor: 3)!
        XCTAssertEqual(trigger.applying(AgentChatMenu.insertion(for: rows[0]), to: "/re").text, "/review ")
    }

    func testGivenSavedPromptShouldInsertTheBodyVerbatim() {
        let body = "    indented code\n\n"
        let row = AgentChatMenuRow(id: "p", title: "/prompt", detail: "", action: .savedPrompt(body: body))
        let trigger = ChatComposerTrigger.find(in: "/pr", cursor: 3)!
        let insertion = AgentChatMenu.insertion(for: row)
        let result = trigger.applying(insertion, to: "/pr")
        XCTAssertEqual(result.text, body)
        XCTAssertEqual(result.cursor, (body as NSString).length)
    }

    func testKeyboardSelectionWraps() {
        XCTAssertEqual(AgentChatMenu.move(0, by: -1, count: 3), 2)
        XCTAssertEqual(AgentChatMenu.move(2, by: 1, count: 3), 0)
        XCTAssertEqual(AgentChatMenu.move(0, by: 1, count: 0), 0)
    }

    func testArgumentHintShowsAfterAChosenCommandOnly() {
        let withHint = [command("review", kind: "command", hint: "<pr>")]
        XCTAssertEqual(AgentChatSendRule.argumentHint(text: "/review ", commands: withHint), "<pr>")
        XCTAssertNil(AgentChatSendRule.argumentHint(text: "/review 12", commands: withHint))
        XCTAssertNil(AgentChatSendRule.argumentHint(text: "/other ", commands: withHint))
    }
}

final class AgentChatComposerRuleTests: XCTestCase {
    func testTriggersSlashAtStartAndAtAfterWhitespace() {
        XCTAssertEqual(ChatComposerTrigger.find(in: "/rev", cursor: 4)?.kind, .command)
        XCTAssertEqual(ChatComposerTrigger.find(in: "x /rev", cursor: 6)?.kind, .skill)
        XCTAssertEqual(ChatComposerTrigger.find(in: "see @src", cursor: 8)?.kind, .mention)
        XCTAssertNil(ChatComposerTrigger.find(in: "a@b", cursor: 3))
    }

    func testMentionsSerialiseOnlyChosenPathsStillInTheText() {
        let text = "Look at @src/main.rs and @docs/a.md, not @gone.rs"
        XCTAssertEqual(
            AgentChatMentions.resolve(text: text, chosen: ["src/main.rs", "gone", "src/main.rs", "docs/a.md"]),
            [ConversationMention(path: "src/main.rs"), ConversationMention(path: "docs/a.md")])
        XCTAssertEqual(AgentChatMentions.resolve(text: "@a.rs", chosen: ["a.rs"]), [ConversationMention(path: "a.rs")])
        XCTAssertEqual(AgentChatMentions.resolve(text: "@a.rsx", chosen: ["a.rs"]), [])
        XCTAssertEqual(AgentChatMentions.ranges(in: "x @a.rs @a.rs", chosen: ["a.rs"]), [NSRange(location: 2, length: 5), NSRange(location: 8, length: 5)])
    }

    func testGivenOneMentionWithSpacesShouldSendOnlyItsFullPath() {
        let text = "Read @release notes.md next."
        let chosen = ["release", "release notes.md"]
        XCTAssertEqual(AgentChatMentions.resolve(text: text, chosen: chosen), [.init(path: "release notes.md")])
        XCTAssertEqual(AgentChatMentions.ranges(in: text, chosen: chosen), [NSRange(location: 5, length: 17)])
    }

    func testCapabilityGating() {
        let none = AgentChatComposerGating(snapshot: snapshot())
        XCTAssertEqual([none.attachments, none.modeChip, none.modelChip, none.sendNow, none.stop], [false, false, false, false, false])
        let modes = #"{"modes":[{"id":"default","label":"Ask first"}],"models":[{"id":"o","label":"Opus"}]}"#
        let noCaps = AgentChatComposerGating(snapshot: snapshot(session: modes))
        XCTAssertFalse(noCaps.modeChip, "modes without set_mode are not a chip")
        let all = AgentChatComposerGating(
            snapshot: snapshot(
                capabilities: #"{"attachments":true,"set_mode":true,"set_model":true,"steer":true,"interrupt":true}"#,
                session: modes, turn: #"{"id":"t","status":"running"}"#))
        XCTAssertEqual([all.attachments, all.modeChip, all.modelChip, all.sendNow, all.stop], [true, true, true, true, true])
        let capsNoLists = AgentChatComposerGating(snapshot: snapshot(capabilities: #"{"set_mode":true,"set_model":true}"#))
        XCTAssertFalse(capsNoLists.modeChip)
        XCTAssertFalse(capsNoLists.modelChip)
    }

    func testSendBecomesStopOnlyWhileRunningAndEmpty() {
        let running = AgentChatComposerGating(
            snapshot: snapshot(capabilities: #"{"interrupt":true}"#, turn: #"{"id":"t","status":"running"}"#))
        XCTAssertEqual(running.trailingButton(hasContent: false), .stop)
        XCTAssertEqual(running.trailingButton(hasContent: true), .send)
        let idle = AgentChatComposerGating(snapshot: snapshot(capabilities: #"{"interrupt":true}"#))
        XCTAssertEqual(idle.trailingButton(hasContent: false), .send)
    }

    func testSendRequiresEverySelectedAttachmentToBeReady() {
        XCTAssertFalse(AgentChatSendRule.canSend(text: " ", attachmentCount: 0, hasUnreadyAttachments: false))
        XCTAssertTrue(AgentChatSendRule.canSend(text: "hi", attachmentCount: 0, hasUnreadyAttachments: false))
        XCTAssertTrue(AgentChatSendRule.canSend(text: "", attachmentCount: 1, hasUnreadyAttachments: false))
        XCTAssertFalse(AgentChatSendRule.canSend(text: "hi", attachmentCount: 1, hasUnreadyAttachments: true))
    }

    func testChipLabelsShowTheConfirmedValue() {
        let options = snapshot(session: #"{"modes":[{"id":"default","label":"Ask first"},{"id":"plan","label":"Plan"}]}"#).session.modes
        XCTAssertEqual(AgentChatComposerGating.label(current: "plan", options: options), "Plan")
        XCTAssertEqual(AgentChatComposerGating.label(current: "custom", options: options), "custom")
        XCTAssertNil(AgentChatComposerGating.label(current: nil, options: options))
    }

    func testGivenListedModelsWithoutAConfirmedModelShouldShowTheModelMenu() {
        let s = snapshot(
            capabilities: #"{"set_model":true}"#,
            session: #"{"models":[{"id":"opus","label":"Opus"},{"id":"sonnet","label":"Sonnet"}]}"#)
        XCTAssertTrue(AgentChatComposerGating(snapshot: s).modelChip)
        XCTAssertNil(s.session.currentModel)
        XCTAssertEqual(AgentChatComposerGating.modelLabel(current: s.session.currentModel, options: s.session.models), "Model")
        XCTAssertEqual(AgentChatComposerGating.modelLabel(current: "sonnet", options: s.session.models), "Sonnet")
    }

    func testImageMimeTypes() {
        XCTAssertEqual(AgentChatSendRule.mime(forFileName: "shot.PNG"), "image/png")
        XCTAssertEqual(AgentChatSendRule.mime(forFileName: "a.jpeg"), "image/jpeg")
    }
}

final class ChatComposerFocusTests: XCTestCase {
    func testGivenAnAlreadyFocusedPaneShouldLeaveFocusWithTheCustomAnswer() {
        XCTAssertTrue(ChatComposerFocus.shouldRequest(previousPaneFocus: false, paneFocused: true))
        XCTAssertFalse(ChatComposerFocus.shouldRequest(previousPaneFocus: true, paneFocused: true))
        XCTAssertFalse(ChatComposerFocus.shouldRequest(previousPaneFocus: true, paneFocused: false))
    }

    func testGivenAComposerStillOffScreenShouldKeepAskingUntilItTakesKeyboardFocus() {
        // A composer that just appeared asks before SwiftUI has put its text view in a window.
        var focus = ChatComposerFocus()
        XCTAssertTrue(focus.paneFocusChanged(to: true), "The composer appears in a focused pane")
        XCTAssertTrue(focus.paneFocusChanged(to: true), "Its text view is not in a window yet")

        focus.keyboardFocusTaken()
        XCTAssertFalse(focus.paneFocusChanged(to: true), "It holds keyboard focus")
    }

    func testGivenAFocusedPaneThatRerendersShouldLeaveTheKeyboardToACustomAnswer() {
        var focus = ChatComposerFocus()
        XCTAssertTrue(focus.paneFocusChanged(to: true))
        focus.keyboardFocusTaken()

        // An approval card's answer has the keyboard while the pane keeps updating.
        XCTAssertFalse(focus.paneFocusChanged(to: true))
        XCTAssertFalse(focus.paneFocusChanged(to: true))
    }

    func testGivenThePaneLosingFocusBeforeTheComposerTakesItShouldDropTheRequest() {
        var focus = ChatComposerFocus()
        XCTAssertTrue(focus.paneFocusChanged(to: true))

        XCTAssertFalse(focus.paneFocusChanged(to: false), "Another pane took focus first")
        XCTAssertFalse(focus.paneFocusChanged(to: false))
        XCTAssertTrue(focus.paneFocusChanged(to: true), "The pane gains focus again")
    }
}

#if os(macOS)
@MainActor
final class ChatComposerCoveredTests: XCTestCase {
    func testGivenSettingsInFrontShouldWaitForItToCloseBeforeTakingTheKeyboard() async {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 80), styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        let textView = NSTextView(frame: NSRect(x: 0, y: 0, width: 200, height: 40))
        window.contentView?.addSubview(textView)
        let composer = ChatComposerTextView(text: .constant(""), isFocused: true, isCovered: true, onSend: {})
        let coordinator = composer.makeCoordinator()
        coordinator.textView = textView

        // Its pane is shown and focused behind Settings.
        coordinator.updatePaneFocus()
        await nextMainTurn()
        coordinator.focus()
        XCTAssertFalse(window.firstResponder === textView, "Settings keeps the keyboard")

        coordinator.parent.isCovered = false
        coordinator.updatePaneFocus()
        await nextMainTurn()
        XCTAssertTrue(window.firstResponder === textView, "Settings closed, so the pane gets what it asked for")
    }

    /// Lets what the composer put on the main queue run.
    private func nextMainTurn() async {
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
    }
}
#endif

final class AgentChatFileDropTests: XCTestCase {
    func testViewerPathRequiresTheReceivingHost() throws {
        let file = ChatComposerFilePath(absolutePath: "/work/résumé notes.txt", host: "machine:test")
        let received = try JSONDecoder().decode(ChatComposerFilePath.self, from: JSONEncoder().encode(file))
        XCTAssertEqual(try received.path(on: "machine:test"), "/work/résumé notes.txt")
        XCTAssertThrowsError(try received.path(on: "local"))
    }

    @MainActor
    func testLoadsFileURLProvider() async throws {
        let url = URL(fileURLWithPath: "/tmp/example file.txt")
        let provider = NSItemProvider(object: url as NSURL)
        guard case .file(let resolved) = try await ChatComposerFileDrop.resolve(.provider(provider)) else {
            return XCTFail("Expected a file URL")
        }
        XCTAssertEqual(resolved.path, url.path)
    }

    @MainActor
    func testLoadsViewerProvider() async throws {
        let file = ChatComposerFilePath(absolutePath: "/tmp/example file.txt", host: "local")
        guard case .path(let resolved) = try await ChatComposerFileDrop.resolve(.provider(file.itemProvider())) else {
            return XCTFail("Expected a viewer path")
        }
        XCTAssertEqual(try resolved.path(on: "local"), file.absolutePath)
    }

    func testInsertionPreservesSpacesAndQuotes() {
        XCTAssertEqual(
            ChatComposerFileDrop.insertion(["/work/a b.txt", "/work/don't.txt"]),
            " '/work/a b.txt' '/work/don'\\''t.txt' ")
    }
}

// MARK: - CLI parity, round 1: composer (CP01)

final class AgentChatComposerParityTests: XCTestCase {
    private let efforts = #"[{"id":"low","label":"Low"},{"id":"high","label":"High"},{"id":"xhigh","label":"Extra high"}]"#

    func testGivenSetEffortAndLevelsShouldShowTheEffortChip() {
        let session = #"{"efforts":\#(efforts),"current_effort":"xhigh"}"#
        XCTAssertTrue(AgentChatComposerGating(snapshot: snapshot(capabilities: #"{"set_effort":true}"#, session: session)).effortChip)
        XCTAssertFalse(AgentChatComposerGating(snapshot: snapshot(session: session)).effortChip, "no capability")
        XCTAssertFalse(
            AgentChatComposerGating(snapshot: snapshot(capabilities: #"{"set_effort":true}"#, session: #"{"efforts":[]}"#)).effortChip,
            "a model without effort levels hides the chip")
        let s = snapshot(session: session)
        XCTAssertEqual(AgentChatComposerGating.effortLabel(current: s.session.currentEffort, options: s.session.efforts), "Extra high")
        XCTAssertEqual(AgentChatComposerGating.effortLabel(current: nil, options: s.session.efforts), "Effort")
    }

    func testGivenAModelChangeShouldAnnounceWhatHappenedToTheEffort() {
        let models = #"[{"id":"opus55","label":"Opus 5.5"},{"id":"opus46","label":"Opus 4.6"},{"id":"haiku45","label":"Haiku 4.5"}]"#
        func session(_ model: String, _ efforts: String, _ current: String?) -> ConversationSessionInfo {
            snapshot(session: """
                {"models":\(models),"current_model":"\(model)","efforts":\(efforts),
                 "current_effort":\(current.map { "\"\($0)\"" } ?? "null")}
                """).session
        }
        let before = session("opus55", efforts, "xhigh")
        XCTAssertEqual(
            AgentChatEffortAnnouncement.afterModelChange(
                from: before, to: session("opus46", efforts, "high"), canSetEffort: true),
            "Model: Opus 4.6. Effort: High")
        XCTAssertEqual(
            AgentChatEffortAnnouncement.afterModelChange(from: before, to: session("haiku45", "[]", nil), canSetEffort: true),
            "Model: Haiku 4.5. Effort unavailable")
        XCTAssertNil(
            AgentChatEffortAnnouncement.afterModelChange(
                from: before, to: session("opus46", efforts, "xhigh"), canSetEffort: true),
            "the effort did not move")
        XCTAssertNil(
            AgentChatEffortAnnouncement.afterModelChange(from: before, to: before, canSetEffort: true), "no model change")
        XCTAssertNil(
            AgentChatEffortAnnouncement.afterModelChange(
                from: before, to: session("haiku45", "[]", nil), canSetEffort: false),
            "no effort chip to talk about")
    }

    func testShiftTabStepsThroughTheAgentsOrderAndWraps() {
        let cycle = ["default", "acceptEdits", "plan"]
        XCTAssertEqual(AgentChatModeCycle.next(current: "default", cycle: cycle), "acceptEdits")
        XCTAssertEqual(AgentChatModeCycle.next(current: "plan", cycle: cycle), "default")
        XCTAssertEqual(AgentChatModeCycle.next(current: "bypassPermissions", cycle: cycle), "default", "outside the order")
        XCTAssertEqual(AgentChatModeCycle.next(current: nil, cycle: cycle), "default")
        XCTAssertNil(AgentChatModeCycle.next(current: "default", cycle: []), "no order: nothing special")
        XCTAssertNil(AgentChatModeCycle.next(current: "plan", cycle: ["plan"]), "nowhere else to go")
        XCTAssertEqual(AgentChatModeCycle.announcement("Plan"), "Mode: Plan")
    }

    /// KEY-A on iPhone and iPad: Shift+Tab reaches the composer only from a hardware keyboard,
    /// through the `UIKeyCommand`s the text view registers from this list.
    func testAHardwareKeyboardsShiftTabIsClaimedOnlyWhenItStepsTheMode() {
        typealias Keys = ChatComposerHardwareKeys
        let shiftTab = Keys.Press(.tab, .shift)
        let steps = Keys.claimed(composing: false, completionOpen: false, handlesEscape: false, handlesModeCycle: true)
        XCTAssertTrue(steps.contains(shiftTab))
        XCTAssertEqual(
            ChatComposerKeyHandling.action(for: .tab, modifiers: [.shift], hasMarkedText: false, completionOpen: false),
            .cycleMode, "the claimed press steps the mode")
        let noOrder = Keys.claimed(composing: false, completionOpen: false, handlesEscape: false, handlesModeCycle: false)
        XCTAssertFalse(noOrder.contains(shiftTab), "no mode order: Shift+Tab moves focus as the system does")
        XCTAssertTrue(noOrder.contains(Keys.Press(.tab, [.shift, .control])), "Control+Shift+Tab always leaves")
        let menu = Keys.claimed(composing: false, completionOpen: true, handlesEscape: false, handlesModeCycle: false)
        XCTAssertTrue(menu.contains(shiftTab), "held while a menu is open, so it does nothing")
        XCTAssertTrue([Keys.Press(.tab), Keys.Press(.upArrow), Keys.Press(.downArrow), Keys.Press(.escape)].allSatisfy(menu.contains))
        XCTAssertFalse(noOrder.contains(Keys.Press(.escape)))
        XCTAssertTrue(Keys.claimed(composing: false, completionOpen: false, handlesEscape: true, handlesModeCycle: false)
            .contains(Keys.Press(.escape)))
        XCTAssertEqual(Keys.claimed(composing: true, completionOpen: true, handlesEscape: true, handlesModeCycle: true), [],
            "an input method composing keeps every key")
        XCTAssertEqual(Keys.fallbackText(Keys.Press(.returnKey, .shift)), "\n")
        XCTAssertEqual(Keys.fallbackText(Keys.Press(.tab)), "\t")
        XCTAssertNil(Keys.fallbackText(shiftTab), "an unhandled Shift+Tab types nothing")
    }

    /// Decision 3 (as Windows): no client-side refusal. Every change is sent; only one the agent
    /// took is announced, and Codex's refusal during its turn is the chat's error.
    func testEveryModeChangeIsSentAndOnlyAnAcceptedOneIsAnnounced() async {
        let session = decode(ConversationSessionInfo.self, """
            {"current_mode":"default","modes":[{"id":"default","label":"Default"},{"id":"plan","label":"Plan"}],
             "mode_cycle":["default","plan"]}
            """)
        var sent: [String] = []
        let accepted = await AgentChatCommands.changeMode("plan", session: session) { sent.append($0); return true }
        XCTAssertEqual(accepted, "Mode: Plan")
        let refused = await AgentChatCommands.changeMode("default", session: session) { sent.append($0); return false }
        XCTAssertNil(refused, "a refusal is not announced; the chip shakes and the error says why")
        XCTAssertEqual(sent, ["plan", "default"], "sent even while Codex's turn runs")
        XCTAssertEqual(session.modes.map(\.label), ["Default", "Plan"], "the picker offers Plan at any time")
    }

    func testOptionsRowsFollowTheSettingKinds() {
        let s = snapshot(session: """
            {"settings":[
              {"id":"output_style","label":"Output style","kind":"choice","current":"concise","choices":[
                {"id":"default","label":"Default"},{"id":"proactive","label":"Proactive"},{"id":"concise","label":"Concise"},
                {"id":"explanatory","label":"Explanatory"},{"id":"learning","label":"Learning"}]},
              {"id":"fast_mode","label":"Fast mode","kind":"toggle","current":"true","description":"Unavailable on this plan"},
              {"id":"sandbox","label":"Sandbox","kind":"choice","current":"workspace-write","choices":[
                {"id":"read-only","label":"Read only"},{"id":"workspace-write","label":"Workspace write"},
                {"id":"danger-full-access","label":"Full access"}]},
              {"id":"empty","label":"Empty","kind":"choice","choices":[]},
              {"id":"future","label":"Future","kind":"slider"}]}
            """)
        let rows = AgentChatOptionRow.rows(s.session.settings)
        XCTAssertEqual(rows.map(\.id), ["output_style", "fast_mode", "sandbox"], "empty choices and unknown kinds are left out")
        XCTAssertEqual(rows.map(\.control), [.menu, .toggle, .segmented])
        XCTAssertEqual(rows.map(\.valueLabel), ["Concise", "On", "Workspace write"])
        XCTAssertEqual(rows[1].description, "Unavailable on this plan")
        XCTAssertTrue(rows[1].isOn)
        XCTAssertEqual(AgentChatOptionRow.toggleValue(false), "false")
        XCTAssertEqual(rows[1].announcement(value: "false"), "Fast mode: Off")
        XCTAssertEqual(rows[2].announcement(value: "read-only"), "Sandbox: Read only")
        XCTAssertTrue(AgentChatComposerGating(snapshot: s).optionsChip)
        XCTAssertFalse(AgentChatComposerGating(snapshot: snapshot()).optionsChip, "no settings: no ⚙ chip")
    }
}

// MARK: - CLI parity, round 1: header, status, limits, usage, ⋯ menu (CP02)

final class AgentChatHeaderParityTests: XCTestCase {
    private let utc = TimeZone(identifier: "UTC")!
    private let us = Locale(identifier: "en_US")
    /// Thursday 2026-12-03 12:00:00 UTC.
    private let noon: Int64 = 1_796_299_200_000

    /// Times use a narrow no-break space before AM/PM.
    private func clean(_ text: String?) -> String? { text?.replacingOccurrences(of: "\u{202F}", with: " ") }

    private func activity(_ json: String) -> ConversationActivity { decode(ConversationActivity.self, json) }
    private let running = ConversationTurn(id: "t", status: "running", startedAtMs: 1_000_000)

    func testGivenATransientActivityShouldShowItInThePill() {
        let now: Int64 = 1_010_000
        let retrying = AgentChatStatus.derive(
            turn: running, pendingRequests: 0,
            activity: activity(#"{"kind":"retrying","message":"","attempt":2,"max_attempts":5,"since_ms":1002000}"#), nowMs: now)
        XCTAssertEqual(retrying, .retrying(attempt: 2, maxAttempts: 5, seconds: 8))
        XCTAssertEqual(retrying.label, "Retrying 2/5 · 0:08")
        XCTAssertEqual(retrying.accessibilityLabel, "Status: Retrying, attempt 2 of 5")
        XCTAssertEqual(retrying.tone, .amber)

        let overloaded = AgentChatStatus.derive(
            turn: running, pendingRequests: 0,
            activity: activity(#"{"kind":"overloaded","message":"","next_retry_at_ms":1017500,"since_ms":1000000}"#), nowMs: now)
        XCTAssertEqual(overloaded.label, "Overloaded · retry in 8s")
        XCTAssertEqual(overloaded.accessibilityLabel, "Status: Overloaded, retrying")
        XCTAssertTrue(overloaded.ticks)

        let compacting = AgentChatStatus.derive(
            turn: running, pendingRequests: 0,
            activity: activity(#"{"kind":"compacting","message":"","since_ms":989000}"#), nowMs: now)
        XCTAssertEqual(compacting.label, "Compacting · 0:21")
        XCTAssertEqual(compacting.tone, .accent)
        XCTAssertEqual(compacting.accessibilityLabel, "Status: Compacting")

        XCTAssertEqual(AgentChatStatus.rateLimited(retryIn: nil).label, "Rate limited")
        XCTAssertEqual(AgentChatStatus.retrying(attempt: nil, maxAttempts: nil, seconds: 3).label, "Retrying · 0:03")
        XCTAssertEqual(AgentChatStatus.error.tone, .failed)
        XCTAssertFalse(AgentChatStatus.overloaded(retryIn: nil).ticks)
    }

    func testAnOpenRequestOrAnUnknownActivityKeepsThePillAsTheTurnSays() {
        let retry = activity(#"{"kind":"retrying","message":"","since_ms":0}"#)
        XCTAssertEqual(AgentChatStatus.derive(turn: running, pendingRequests: 1, activity: retry, nowMs: 1_000_000), .waiting)
        let other = activity(#"{"kind":"other","message":"Thinking hard","since_ms":0}"#)
        XCTAssertEqual(
            AgentChatStatus.derive(turn: running, pendingRequests: 0, activity: other, nowMs: 1_048_000), .working(seconds: 48))
        XCTAssertEqual(AgentChatStatus.ready.accessibilityLabel, "Status: Ready")
        XCTAssertEqual(AgentChatStatus.working(seconds: 4).accessibilityLabel, "Status: Working")
        XCTAssertEqual(AgentChatStatus.failed.accessibilityLabel, "Status: Failed")
    }

    func testLimitChipAppearsOnceAnyWindowWarns() {
        let windows = decode([ConversationRateLimitWindow].self, """
            [{"id":"five_hour","label":"5-hour","status":"warning","utilization":0.86,"resets_at_ms":\(noon + 4 * 3_600_000)},
             {"id":"weekly","label":"Weekly","status":"ok","utilization":0.41,"resets_at_ms":\(noon + 3 * 86_400_000 - 3 * 3_600_000)}]
            """)
        let limits = AgentChatLimits(windows: windows, nowMs: noon, locale: us, timeZone: utc)
        XCTAssertTrue(limits.hasChip)
        XCTAssertEqual(limits.chipText, "Limit 86%")
        XCTAssertEqual(limits.chipAccessibilityLabel, "Usage limit 86 percent used. Show limits")
        XCTAssertEqual(limits.windows.map(\.percent), [86, 41])
        XCTAssertEqual(limits.windows.map(\.warns), [true, false])
        XCTAssertEqual(clean(limits.windows[0].resets), "Resets 4:00 PM")
        XCTAssertEqual(clean(limits.windows[1].resets), "Resets Sun 9:00 AM")

        let derived = decode([ConversationRateLimitWindow].self,
            #"[{"id":"primary","label":"5-hour","status":"ok","utilization":0.91}]"#)
        XCTAssertEqual(AgentChatLimits(windows: derived, nowMs: noon).chipText, "Limit 91%", "warning derived from use")
        let calm = decode([ConversationRateLimitWindow].self, #"[{"id":"weekly","label":"Weekly","status":"ok","utilization":0.2}]"#)
        XCTAssertFalse(AgentChatLimits(windows: calm, nowMs: noon).hasChip)
        let limitedNoUse = decode([ConversationRateLimitWindow].self, #"[{"id":"weekly","label":"Weekly","status":"limited"}]"#)
        XCTAssertEqual(AgentChatLimits(windows: limitedNoUse, nowMs: noon).chipText, "Limit")
    }

    func testCodexWarnsAtEightyPercentOfEitherWindow() {
        let windows = decode([ConversationRateLimitWindow].self, """
            [{"id":"primary","label":"5-hour","status":"ok","utilization":0.5},
             {"id":"secondary","label":"Weekly","status":"ok","utilization":0.8}]
            """)
        let limits = AgentChatLimits(windows: windows, nowMs: noon)
        XCTAssertEqual(limits.chipText, "Limit 80%")
        XCTAssertEqual(limits.windows.map(\.warns), [false, true])
        let below = decode([ConversationRateLimitWindow].self,
            #"[{"id":"primary","label":"5-hour","status":"ok","utilization":0.79}]"#)
        XCTAssertFalse(AgentChatLimits(windows: below, nowMs: noon).hasChip)
    }

    func testOpenCodeMcpRowsOfferSignInAndReconnect() {
        let s = snapshot(
            driver: "opencode", capabilities: #"{"mcp_actions":true}"#,
            session: #"{"mcp_servers":[{"name":"docs","status":"needs_auth"},{"name":"jira","status":"failed"}]}"#)
        let rows = AgentChatUsageSummary(snapshot: s, nowMs: noon).mcpServers
        XCTAssertEqual(rows.map(\.actionLabel), ["Sign in", "Reconnect"])
        XCTAssertEqual(rows.map(\.conversationAction), [.mcpAuthenticate(server: "docs"), .mcpReconnect(server: "jira")])
    }

    func testResetAndDurationFormats() {
        XCTAssertEqual(
            clean(AgentChatFormat.resets(atMs: noon + 8 * 86_400_000, nowMs: noon, locale: us, timeZone: utc)),
            "Resets Dec 11, 12:00 PM")
        XCTAssertNil(AgentChatFormat.resets(atMs: noon - 1, nowMs: noon), "passed")
        XCTAssertEqual(AgentChatFormat.duration(sinceMs: noon - 12 * 60_000, nowMs: noon), "12 min")
    }

    func testUsagePopoverAddsReasoningLimitsAndMcpRowsWithActions() {
        let s = snapshot(
            capabilities: #"{"mcp_actions":true,"context_breakdown":true}"#,
            session: """
                {"usage":{"total":{"input_tokens":91400,"cache_read_tokens":58000,"output_tokens":7900,"reasoning_tokens":4200}},
                 "rate_limits":[{"id":"primary","label":"5-hour","status":"warning","utilization":0.91}],
                 "mcp_servers":[{"name":"pagespace","status":"connected"},{"name":"github","status":"needs_auth"},
                                {"name":"sentry","status":"failed"},{"name":"linear","status":"pending"}]}
                """)
        let usage = AgentChatUsageSummary(snapshot: s, nowMs: noon)
        XCTAssertEqual(usage.tokenRows.map(\.label), ["Input", "Cached", "Output", "Reasoning"])
        XCTAssertEqual(usage.tokenRows.last?.value, "4.2k")
        XCTAssertEqual(usage.limits.windows.map(\.label), ["5-hour"])
        XCTAssertTrue(usage.canBreakDownContext)
        XCTAssertEqual(usage.mcpServers.map(\.statusText), ["Connected", "Needs sign-in", "Failed", "Connecting…"])
        XCTAssertEqual(usage.mcpServers.map(\.actionLabel), [nil, "Sign in", "Reconnect", nil])
        XCTAssertEqual(usage.mcpServers[1].actionAccessibilityLabel, "Sign in to github")
        XCTAssertEqual(usage.mcpServers[2].actionAccessibilityLabel, "Reconnect sentry")
        XCTAssertEqual(usage.mcpServers[1].conversationAction, .mcpAuthenticate(server: "github"))
        XCTAssertEqual(usage.mcpServers[2].conversationAction, .mcpReconnect(server: "sentry"))

        let summaryOnly = AgentChatUsageSummary(snapshot: snapshot(session: #"{"mcp_servers":[{"name":"a","status":"failed"}]}"#))
        XCTAssertTrue(summaryOnly.mcpServers.isEmpty, "without mcp_actions the summary row stays")
        XCTAssertFalse(summaryOnly.canBreakDownContext)
    }

    func testContextBreakdownScalesToTheWindowAndCountsFreeSpace() throws {
        let result = decode(ConversationActionResult.self, """
            {"type":"context_breakdown","total":76000,"window":200000,"categories":[
              {"name":"System prompt","tokens":3100},{"name":"Messages","tokens":72900},{"name":"Empty","tokens":0}]}
            """)
        let breakdown = try XCTUnwrap(AgentChatContextBreakdown(result))
        XCTAssertEqual(breakdown.categories.map(\.name), ["System prompt", "Messages"])
        XCTAssertEqual(breakdown.categories[1].fraction, 0.3645, accuracy: 0.0001)
        XCTAssertEqual(breakdown.free, 124_000)
        XCTAssertEqual(breakdown.accessibilityLabel, "Context: System prompt 3.1k, Messages 72.9k, free 124k")
        XCTAssertNil(AgentChatContextBreakdown(.ok))
    }

    func testShellsChipCountsRunningShellsOnly() {
        let s = snapshot(
            capabilities: #"{"background_tasks":true}"#,
            session: """
                {"background_tasks":[
                  {"id":"b1","kind":"shell","description":"Watch tests","status":"running","command":"cargo watch","started_at_ms":\(noon - 12 * 60_000)},
                  {"id":"b2","kind":"shell","description":"Dev server","status":"running"},
                  {"id":"b3","kind":"shell","description":"Done","status":"completed","command":"ls"},
                  {"id":"b4","kind":"agent","description":"Explore","status":"running"}]}
                """)
        let shells = AgentChatShells(snapshot: s, nowMs: noon)
        XCTAssertEqual(shells.rows.map(\.title), ["cargo watch", "Dev server"])
        XCTAssertEqual(shells.rows.map(\.status), ["Running · 12 min", "Running"])
        XCTAssertEqual(shells.chipText, "2 shells")
        XCTAssertEqual(shells.chipAccessibilityLabel, "2 background shells running")
        XCTAssertTrue(shells.canStop)
        XCTAssertNil(AgentChatShells(snapshot: snapshot(), nowMs: noon).chipText, "hidden at zero")
    }

    func testMoreMenuItemsFollowCapabilitiesAndAccess() {
        let all = decode(ConversationCapabilities.self, """
            {"list_sessions":true,"fork":true,"rename":true,"review_targets":true,"stats":true,"saved_permissions":true}
            """)
        XCTAssertEqual(
            AgentChatMoreItem.items(capabilities: all, canAct: true, canOpenAgent: true, canReview: true).map(\.title),
            ["Sessions…", "Fork this chat", "Rename…", "Review…", "Stats", "Saved permissions"])
        XCTAssertEqual(
            AgentChatMoreItem.items(capabilities: all, canAct: false, canOpenAgent: true, canReview: true),
            [.sessions, .stats, .savedPermissions], "View only keeps what reads")
        XCTAssertEqual(
            AgentChatMoreItem.items(capabilities: all, canAct: true, canOpenAgent: false, canReview: false),
            [.sessions, .rename, .stats, .savedPermissions], "Fork needs a host that opens the chat; Review… the picker")
        XCTAssertTrue(
            AgentChatMoreItem.items(capabilities: ConversationCapabilities(), canAct: true, canOpenAgent: true, canReview: true)
                .isEmpty)
    }

    func testSessionAgesAreCoarse() {
        func age(_ ago: Int64) -> String? { AgentChatFormat.age(ms: noon - ago, nowMs: noon, locale: us, timeZone: utc) }
        XCTAssertEqual(age(20_000), "now")
        XCTAssertEqual(age(40 * 60_000), "40 min ago")
        XCTAssertEqual(age(2 * 3_600_000), "2 h ago")
        XCTAssertEqual(age(23 * 3_600_000), "23 h ago", "elapsed hours, as Windows, not calendar days")
        XCTAssertEqual(age(24 * 3_600_000), "Yesterday")
        XCTAssertEqual(age(47 * 3_600_000), "Yesterday")
        XCTAssertEqual(age(48 * 3_600_000), "2 days ago")
        XCTAssertEqual(age(3 * 86_400_000), "3 days ago")
        XCTAssertEqual(age(9 * 86_400_000), "Nov 24")
        XCTAssertNil(AgentChatFormat.age(ms: nil, nowMs: noon))
    }

    func testSessionRowsAreNewestFirstWithThisChatCurrent() {
        let sessions = decode([ConversationNativeSession].self, """
            [{"id":"old","cwd":"/w","label":"Windows quiet scrollbars","updated_at_ms":\(noon - 3 * 86_400_000)},
             {"id":"cur","cwd":"/w","label":"Fix stale daemon","updated_at_ms":\(noon - 20_000)},
             {"id":"blank","cwd":"/w","label":"  "},
             {"id":"first","cwd":"/w","label":"Look at the build\\nIt fails on CI","created_at_ms":\(noon - 40 * 60_000)},
             {"id":"bare"}]
            """)
        let rows = AgentChatSessionRow.rows(sessions, currentId: "cur", nowMs: noon, locale: us, timeZone: utc)
        XCTAssertEqual(rows.map(\.id), ["cur", "first", "old", "blank", "bare"], "untimed keep the agent's order, after")
        XCTAssertEqual(
            rows.map(\.title), ["Fix stale daemon", "Look at the build", "Windows quiet scrollbars", "Untitled", "Untitled"])
        XCTAssertEqual(rows.map(\.age), ["now", "40 min ago", "3 days ago", nil, nil])
        XCTAssertEqual(rows.map(\.isCurrent), [true, false, false, false, false])
        XCTAssertEqual(rows[1].openLabel, "Open Look at the build, 40 min ago")
        XCTAssertEqual(rows[3].openLabel, "Open Untitled")
        XCTAssertFalse(AgentChatSessionRow.rows(sessions, currentId: nil, nowMs: noon).contains(where: \.isCurrent))
    }

    func testStatsSummaryShowsOnlyWhatTheAgentReported() {
        let stats = decode(ConversationStats.self, """
            {"period":"last 30 days","sessions":42,"messages":3110,
             "tokens":{"input_tokens":18400000,"output_tokens":1200000,"reasoning_tokens":402000,
                       "cache_read_tokens":61000000,"cache_write_tokens":3100000},
             "cost":{"amount":48.12,"currency":"USD"},
             "models":[{"model":"claude-sonnet","tokens":{"input_tokens":1000,"output_tokens":500}}],
             "tools":[{"name":"bash","calls":5812,"failures":96},{"name":"read","calls":3}]}
            """)
        let summary = AgentChatStatsSummary(stats, project: "purepoint")
        XCTAssertEqual(summary.title, "Stats · purepoint · last 30 days")
        XCTAssertEqual(summary.counts.map(\.label), ["Sessions", "Messages"])
        XCTAssertEqual(summary.counts.map(\.value), ["42", "3,110"])
        XCTAssertEqual(summary.tokens.map(\.label), ["Input", "Output", "Reasoning", "Cache read · write", "Cost"])
        XCTAssertEqual(summary.tokens.map(\.value), ["18.4M", "1.2M", "402k", "61M · 3.1M", "$48.12"])
        XCTAssertEqual(summary.models.map(\.value), ["1.5k"])
        XCTAssertEqual(summary.tools.map(\.value), ["5,812 · 96 failed", "3"])
        XCTAssertEqual(AgentChatStatsSummary(decode(ConversationStats.self, "{}"), project: nil).title, "Stats")
    }
}

// MARK: - CLI parity, round 2: MCP questions (CP03)

final class AgentChatMcpQuestionTests: XCTestCase {
    private func request(_ json: String) -> ConversationRequest { decode(ConversationRequest.self, json) }

    private let form = """
        {"id":"e1","kind":"question","title":"Pick a project","detail":"PageSpace needs a project to read.",
         "status":"pending","server":"pagespace","options":[],
         "questions":[{"id":"project","header":"Project","question":"Project","options":[{"label":"Docs"},{"label":"Web"}],
                       "multi_select":false,"allow_custom":false},
                      {"id":"note","header":"Note","question":"Note","options":[],"multi_select":false,"allow_custom":true}]}
        """

    private let signIn = """
        {"id":"e2","kind":"question","title":"Sign in to continue","detail":"","status":"pending","server":"docs",
         "url":"https://docs.example.com/login","questions":[],
         "options":[{"id":"accept","label":"Done","kind":"allow_once"},{"id":"decline","label":"Decline","kind":"deny"},
                    {"id":"cancel","label":"Cancel","kind":"cancel"}]}
        """

    func testAnMcpFormIsACardNamedByItsMessageWithTheServersFields() throws {
        let r = request(form)
        let mcp = try XCTUnwrap(AgentChatMcpQuestion(r))
        XCTAssertEqual(mcp.kind, .form)
        XCTAssertEqual(mcp.server, "pagespace")
        XCTAssertEqual(mcp.title, "Pick a project")
        XCTAssertEqual(mcp.message, "PageSpace needs a project to read.")
        let model = AgentChatApproval(request: r)
        XCTAssertEqual(model.title, "Pick a project")
        guard case .mcpForm(let question, let fields) = model.body else { return XCTFail("\(model.body)") }
        XCTAssertEqual(question, mcp)
        XCTAssertEqual(fields.map(\.id), ["project", "note"])
        XCTAssertEqual(AgentChatMcpQuestion.fieldLabel(fields[1]), "Note")
        XCTAssertEqual(AgentChatMcpQuestion.declineOptionId, "decline")
        XCTAssertEqual(AgentChatMcpQuestion.cancelOptionId, "cancel")
        XCTAssertNil(AgentChatMcpQuestion(request(form.replacingOccurrences(of: #""server":"pagespace","#, with: ""))),
            "an agent's own question keeps the question card")
    }

    func testAPageToOpenIsASignInCardWithTheAgentsDoneDeclineAndCancel() throws {
        let r = request(signIn)
        let model = AgentChatApproval(request: r)
        guard case .signIn(let mcp, let url) = model.body else { return XCTFail("\(model.body)") }
        XCTAssertEqual(mcp.kind, .url)
        XCTAssertEqual(url?.absoluteString, "https://docs.example.com/login")
        XCTAssertEqual(AgentChatMcpQuestion.domain(url), "docs.example.com")
        XCTAssertEqual(model.buttons.map(\.label), ["Done", "Decline", "Cancel"])
        XCTAssertEqual(model.buttons.map(\.optionId), ["accept", "decline", "cancel"])
        let codex = request("""
            {"id":"e3","kind":"tool","title":"docs asks you to open a link","detail":"Sign in","status":"pending",
             "server":"docs","url":"https://docs.example.com/login",
             "options":[{"id":"accept","label":"Done","kind":"allow_once"},{"id":"decline","label":"Decline","kind":"deny"}]}
            """)
        XCTAssertEqual(AgentChatMcpQuestion(codex)?.kind, .url, "Codex sends a page to open as a tool request")
        XCTAssertNil(AgentChatMcpQuestion(request(signIn.replacingOccurrences(of: "https://", with: "javascript:")))?.url)
    }

    func testQuestionLinesComeBackAfterAReload() {
        // A snapshot as the daemon sends it on reconnect: no client state, only the transcript.
        let reloaded = snapshot(driver: "codex", items: """
            [{"id":"u1","turn_id":"t1","status":"completed","type":"user_message","text":"Set it up"},
             {"id":"m1","turn_id":"t1","status":"completed","type":"assistant_message","text":"Asking pagespace."},
             {"id":"question:e1","turn_id":"t1","status":"completed","type":"question","title":"Pick a project",
              "server":"pagespace","outcome":"answered","summary":"Docs"},
             {"id":"question:e2","turn_id":"t1","status":"completed","type":"question","title":"Sign in",
              "server":"docs","page":true,"outcome":"cancelled"},
             {"id":"question:e3","turn_id":"t1","status":"completed","type":"question","title":"Which?",
              "outcome":"declined"}]
            """)
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(reloaded.items).last else {
            return XCTFail("no agent section")
        }
        let lines = blocks.compactMap { block -> String? in
            guard case .questionOutcome(let item) = block else { return nil }
            return AgentChatAnsweredLine.text(item)
        }
        XCTAssertEqual(lines, ["Sent to pagespace · Docs", "Sign-in cancelled · docs", "Declined the question"])
        XCTAssertTrue(reloaded.requests.isEmpty, "nothing pending: the lines need no client record")
    }

    func testReviewingComesBackAfterAReload() {
        let running = snapshot(driver: "codex", turn: #"{"id":"t2","status":"running","started_at_ms":1000}"#, items: """
            [{"id":"u2","turn_id":"t2","status":"completed","type":"user_message","text":"/review",
              "review":{"type":"commit","sha":"fb71e83d218b","title":"Change add"}},
             {"id":"n1","turn_id":"t2","status":"completed","type":"notice","level":"info","text":"commit fb71e83: Change add"}]
            """)
        XCTAssertTrue(AgentChatReviewResult.isReviewing(items: running.items, turn: running.turn))
        XCTAssertEqual(
            AgentChatStatus.derive(turn: running.turn, pendingRequests: 0, nowMs: 49_000,
                                   reviewing: AgentChatReviewResult.isReviewing(items: running.items, turn: running.turn)),
            .reviewing(seconds: 48))
        XCTAssertEqual(AgentChatReviewResult.runningReviewId(items: running.items, turn: running.turn), "u2")
        guard case .agent(_, let blocks) = AgentChatTranscriptBuilder.entries(running.items).last,
              case .reviewStart(let line, "u2") = blocks.first else { return XCTFail() }
        XCTAssertEqual(blocks.count, 1, "Codex's notice is not drawn")
        XCTAssertEqual(AgentChatReviewResult.startLine(line), "Reviewing commit fb71e83: Change add")
        let finished = snapshot(driver: "codex", turn: #"{"id":"t2","status":"completed","started_at_ms":1000}"#,
                                items: "[\(#"{"id":"u2","status":"completed","type":"user_message","text":"/review","review":{"type":"uncommitted"}}"#)]")
        XCTAssertNil(AgentChatReviewResult.runningReviewId(items: finished.items, turn: finished.turn))
    }

    func testAQuestionsOutcomeIsAQuietLine() {
        func line(_ fields: String) -> String? {
            let item = decode(ConversationItem.self, """
                {"id":"question:e1","turn_id":"t1","status":"completed","type":"question",\(fields)}
                """)
            return AgentChatAnsweredLine.text(item)
        }
        XCTAssertEqual(
            line(#""title":"Pick a project","server":"pagespace","outcome":"answered","summary":"Docs, fast""#),
            "Sent to pagespace · Docs, fast")
        XCTAssertEqual(line(#""title":"Pick","server":"pagespace","outcome":"answered""#), "Sent to pagespace")
        XCTAssertEqual(line(#""title":"Pick","server":"pagespace","outcome":"declined""#), "Declined pagespace’s request")
        XCTAssertEqual(line(#""title":"Pick","server":"pagespace","outcome":"cancelled""#), "Cancelled pagespace’s request")
        XCTAssertEqual(line(#""title":"Which?","outcome":"answered","summary":"Left""#), "Answered · Left")
        XCTAssertEqual(line(#""title":"Which?","outcome":"declined""#), "Declined the question")
        XCTAssertEqual(line(#""title":"Which?","outcome":"cancelled""#), "Cancelled the question")
        XCTAssertEqual(line(#""title":"Sign in","server":"docs","page":true,"outcome":"answered""#), "Signed in to docs")
        XCTAssertEqual(line(#""title":"Sign in","server":"docs","page":true,"outcome":"cancelled""#), "Sign-in cancelled · docs")
        XCTAssertEqual(line(#""title":"Sign in","server":"docs","page":true,"outcome":"declined""#), "Declined docs’s request")
        XCTAssertNil(AgentChatAnsweredLine.text(ConversationItem(
            id: "x", turnId: nil, status: .completed, body: .assistantMessage(text: "hi"))))
    }
}

// MARK: - What each panel and button sends (gap round)

/// A `perform` that records what it was asked and answers with `reply`.
@MainActor
private final class ActionRecorder {
    var sent: [ConversationAction] = []
    var reply: ConversationActionResult?

    init(reply: ConversationActionResult? = .ok) { self.reply = reply }

    func perform(_ action: ConversationAction) async -> ConversationActionResult? {
        sent.append(action)
        return reply
    }
}

@MainActor
final class AgentChatCommandTests: XCTestCase {
    func testRenameSendsTheTrimmedNameAndNothingWhenBlank() async {
        let agent = ActionRecorder()
        let renamed = await AgentChatCommands.rename("  Fix the parser \n", perform: agent.perform)
        XCTAssertEqual(renamed, "Fix the parser")
        XCTAssertEqual(agent.sent, [.rename(title: "Fix the parser")])
        let blank = await AgentChatCommands.rename("   ", perform: agent.perform)
        XCTAssertNil(blank)
        XCTAssertEqual(agent.sent.count, 1, "a blank name sends nothing")
        let refused = ActionRecorder(reply: nil)
        let failed = await AgentChatCommands.rename("x", perform: refused.perform)
        XCTAssertNil(failed, "a refusal keeps the panel open")
    }

    func testStatsAsksTheAgentAndSummarizesItsAnswer() async {
        let agent = ActionRecorder(reply: .stats(decode(ConversationStats.self, #"{"period":"last 30 days","sessions":4}"#)))
        let summary = await AgentChatCommands.stats(project: "purepoint", perform: agent.perform)
        XCTAssertEqual(agent.sent, [ConversationAction.stats])
        XCTAssertEqual(summary?.title, "Stats · purepoint · last 30 days")
        XCTAssertEqual(summary?.counts.first?.value, "4")
        let unanswered = await AgentChatCommands.stats(project: nil, perform: ActionRecorder(reply: .ok).perform)
        XCTAssertNil(unanswered)
    }

    func testSavedPermissionsListThenRevokeOne() async {
        let rule = decode(ConversationSavedPermission.self, #"{"id":"r1","permission":"bash","pattern":"git *","action":"allow"}"#)
        let agent = ActionRecorder(reply: .savedPermissions([rule]))
        let rules = await AgentChatCommands.savedPermissions(perform: agent.perform)
        XCTAssertEqual(rules, [rule])
        agent.reply = .ok
        let revoked = await AgentChatCommands.revoke(rule, perform: agent.perform)
        XCTAssertTrue(revoked)
        XCTAssertEqual(agent.sent, [ConversationAction.savedPermissions, .revokePermission(id: "r1")])
        let refusedList = await AgentChatCommands.savedPermissions(perform: ActionRecorder(reply: nil).perform)
        XCTAssertNil(refusedList, "Unavailable")
    }

    func testStopSendsStopTaskForTheShell() async {
        let agent = ActionRecorder()
        let stopped = await AgentChatCommands.stop(taskId: "bash-7", perform: agent.perform)
        XCTAssertTrue(stopped)
        XCTAssertEqual(agent.sent, [.stopTask(taskId: "bash-7")])
        let refused = await AgentChatCommands.stop(taskId: "bash-7", perform: ActionRecorder(reply: nil).perform)
        XCTAssertFalse(refused)
    }

    func testSignInOpensThePageTheAgentReturnsAndReconnectOpensNothing() async {
        let signIn = AgentChatMcpRow(decode(ConversationMcpServer.self, #"{"name":"linear","status":"needs_auth"}"#))
        let agent = ActionRecorder(reply: .authUrl("https://linear.app/oauth?state=1"))
        let page = await AgentChatCommands.mcp(signIn, perform: agent.perform)
        XCTAssertEqual(page, .open(URL(string: "https://linear.app/oauth?state=1")!))
        XCTAssertEqual(agent.sent, [.mcpAuthenticate(server: "linear")])
        let reconnect = AgentChatMcpRow(decode(ConversationMcpServer.self, #"{"name":"github","status":"failed"}"#))
        let ok = ActionRecorder()
        let reconnected = await AgentChatCommands.mcp(reconnect, perform: ok.perform)
        XCTAssertEqual(reconnected, .sent)
        XCTAssertEqual(ok.sent, [.mcpReconnect(server: "github")])
        let unsafe = await AgentChatCommands.mcp(signIn, perform: ActionRecorder(reply: .authUrl("javascript:alert(1)")).perform)
        XCTAssertEqual(unsafe, .sent, "only web pages open")
        let refused = await AgentChatCommands.mcp(signIn, perform: ActionRecorder(reply: nil).perform)
        XCTAssertEqual(refused, .failed)
    }

    func testOpenAndForkHandTheNewChatToTheHost() async {
        let agent = ActionRecorder(reply: .spawned(agentId: "ag-new"))
        let opened = await AgentChatCommands.spawn(.openSession(sessionId: "s1"), perform: agent.perform)
        XCTAssertEqual(opened, "ag-new")
        let forked = await AgentChatCommands.spawn(.fork(atItemId: nil), perform: agent.perform)
        XCTAssertEqual(forked, "ag-new")
        XCTAssertEqual(agent.sent, [.openSession(sessionId: "s1"), .fork(atItemId: nil)])
        let refused = await AgentChatCommands.spawn(.fork(atItemId: nil), perform: ActionRecorder(reply: .ok).perform)
        XCTAssertNil(refused, "no new chat, nothing opens")
    }

    func testSessionsReadsTheAgentsListOrSaysUnavailable() async {
        let agent = ActionRecorder(reply: .sessions(decode([ConversationNativeSession].self, #"[{"id":"s1","label":"Old"},{"id":"s2","label":"Here"}]"#)))
        let rows = await AgentChatCommands.sessions(currentId: "s2", perform: agent.perform)
        XCTAssertEqual(agent.sent, [ConversationAction.listSessions])
        XCTAssertEqual(rows?.map(\.isCurrent), [false, true])
        let failed = await AgentChatCommands.sessions(currentId: nil, perform: ActionRecorder(reply: nil).perform)
        XCTAssertNil(failed)
    }

    func testStartReviewSendsThePickersTarget() async {
        var picker = AgentChatReviewPicker(source: AgentChatReviewSource(recordedBase: "main"))
        let agent = ActionRecorder()
        let started = await AgentChatCommands.review(picker, running: false, perform: agent.perform)
        XCTAssertTrue(started)
        picker.kind = .custom
        picker.instructions = "Look at errors"
        _ = await AgentChatCommands.review(picker, running: false, perform: agent.perform)
        XCTAssertEqual(agent.sent, [.review(.baseBranch("main")), .review(.custom(instructions: "Look at errors"))])
        let waiting = await AgentChatCommands.review(picker, running: true, perform: agent.perform)
        XCTAssertFalse(waiting)
        XCTAssertEqual(agent.sent.count, 2, "nothing is sent while a turn runs")
    }

    func testImplementPlanSendsThePlansItem() async {
        let agent = ActionRecorder()
        let sent = await AgentChatCommands.implementPlan(itemId: "plan-3", perform: agent.perform)
        XCTAssertTrue(sent)
        XCTAssertEqual(agent.sent, [.implementPlan(itemId: "plan-3")])
    }

    // MARK: Fork from here (SES-B)

    private let forkItems = """
        [{"id":"u1","status":"completed","type":"user_message","text":"First"},
         {"id":"a1","status":"completed","type":"assistant_message","text":"Done"},
         {"id":"u2","status":"completed","type":"user_message","text":"Try it with a cache"}]
        """

    func testForkFromHereIsOfferedOnLaterMessagesForClaudeAndCodexOnly() {
        for driver in ["claude", "codex"] {
            let s = snapshot(driver: driver, capabilities: #"{"fork":true}"#, items: forkItems)
            let fork = AgentChatForkFromHere(item: s.items[2], items: s.items, snapshot: s)
            XCTAssertEqual(fork?.action, .fork(atItemId: "u2"), driver)
            XCTAssertEqual(fork?.text, "Try it with a cache")
            XCTAssertNil(AgentChatForkFromHere(item: s.items[0], items: s.items, snapshot: s), "nothing before the first message")
            XCTAssertNil(AgentChatForkFromHere(item: s.items[1], items: s.items, snapshot: s), "user messages only")
        }
        let acp = snapshot(driver: "acp", capabilities: #"{"fork":true}"#, items: forkItems)
        XCTAssertNil(AgentChatForkFromHere(item: acp.items[2], items: acp.items, snapshot: acp), "ACP forks whole sessions only")
        let noFork = snapshot(driver: "claude", items: forkItems)
        XCTAssertNil(AgentChatForkFromHere(item: noFork.items[2], items: noFork.items, snapshot: noFork))
        XCTAssertEqual(AgentChatForkFromHere.label, "Fork from here")
        XCTAssertEqual(AgentChatForkFromHere.tooltip, "Fork a new chat from this message")
    }

    func testTheFirstShownMessageForksWhenEarlierHistoryWasLeftOut() {
        let s = decode(
            ConversationSnapshot.self,
            """
            {"agent_id":"a1","revision":1,"thread":{"driver":"codex"},"capabilities":{"fork":true},"turn":null,
             "items":\(forkItems),"requests":[],"session":{},"omitted_items":40}
            """)
        XCTAssertEqual(AgentChatForkFromHere(item: s.items[0], items: s.items, snapshot: s)?.action, .fork(atItemId: "u1"))
    }

    func testForkFromHereForksAtTheMessageAndHandsItToTheNewChat() async {
        let s = snapshot(driver: "claude", capabilities: #"{"fork":true}"#, items: forkItems)
        let fork = AgentChatForkFromHere(item: s.items[2], items: s.items, snapshot: s)!
        let agent = ActionRecorder(reply: .spawned(agentId: "ag-new"))
        let opened = await AgentChatCommands.forkFromHere(fork, perform: agent.perform)
        XCTAssertEqual(opened, "ag-new", "the host opens this agent as a new tab")
        XCTAssertEqual(agent.sent, [.fork(atItemId: "u2")])
        await MainActor.run {
            XCTAssertNil(AgentChatDraftHandoff.receive(agentId: "ag-other", draft: ""))
            XCTAssertEqual(AgentChatDraftHandoff.receive(agentId: "ag-new", draft: " "), "Try it with a cache")
            XCTAssertNil(AgentChatDraftHandoff.receive(agentId: "ag-new", draft: ""), "handed once")
            AgentChatDraftHandoff.hand("Kept", to: "ag-typed")
            XCTAssertNil(AgentChatDraftHandoff.receive(agentId: "ag-typed", draft: "my words"), "a typed draft stays")
            XCTAssertEqual(AgentChatForkFromHere.announcement, "Forked into a new tab. The message is in its message box")
        }
        let refused = await AgentChatCommands.forkFromHere(fork, perform: ActionRecorder(reply: nil).perform)
        XCTAssertNil(refused, "a refusal opens nothing; the chat's error says why")
    }
}

// MARK: - Effort and Options send the change (EFF-E, CL-F, CL-G, CX-E, CX-F)

/// Records what the shared screen asks of the conversation.
@MainActor
private final class RecordingControls: AgentConversationControls {
    var snapshot: ConversationSnapshot?
    var error: String?
    var steeringFeedback: String?
    var draft = ""
    var answering: Set<String> = []
    var canAct = true
    var calls: [String] = []
    var acceptsMode = true

    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        calls.append("send \(text)")
        return true
    }
    func queueNextTurn(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool { true }
    func steer(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String
    ) async -> Bool { true }
    func interrupt() {}
    func respond(to request: ConversationRequest, decision: ConversationDecision) {}
    func setModel(_ model: String) { calls.append("model \(model)") }
    func setMode(_ mode: String) async -> Bool {
        calls.append("mode \(mode)")
        if !acceptsMode { error = "Codex can't change mode during a turn." }
        return acceptsMode
    }
    func setEffort(_ effort: String) { calls.append("effort \(effort)") }
    func setSetting(_ settingId: String, value: String) { calls.append("setting \(settingId)=\(value)") }
    func perform(_ action: ConversationAction) async -> ConversationActionResult? { nil }
    func sendNow(queuedId: String) {}
    func unqueue(queuedId: String) {}
    func compact() {}
    func retry() {}
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment { throw CancellationError() }
    func listFiles() async -> [ConversationFileEntry] { [] }
    func listSavedPrompts() async -> [ConversationSavedPrompt] { [] }
    func reviewSource() async -> AgentChatReviewSource? {
        calls.append("review sources")
        return AgentChatReviewSource(recordedBase: "main")
    }
}

@MainActor
final class AgentChatSettingSendTests: XCTestCase {
    private let settings = snapshot(driver: "codex", session: """
        {"efforts":[{"id":"low","label":"Low"},{"id":"high","label":"High"}],"current_effort":"low",
         "settings":[
          {"id":"output_style","label":"Output style","kind":"choice","current":"default","choices":[
            {"id":"default","label":"Default"},{"id":"proactive","label":"Proactive"},{"id":"concise","label":"Concise"},
            {"id":"explanatory","label":"Explanatory"},{"id":"learning","label":"Learning"}]},
          {"id":"fast_mode","label":"Fast mode","kind":"toggle","current":"false"},
          {"id":"sandbox","label":"Sandbox","kind":"choice","current":"workspace-write","choices":[
            {"id":"read-only","label":"Read only"},{"id":"workspace-write","label":"Workspace write"},
            {"id":"danger-full-access","label":"Full access"}]},
          {"id":"service_tier","label":"Speed","kind":"choice","current":"default","choices":[
            {"id":"default","label":"Standard"},{"id":"priority","label":"Fast"}]}]}
        """)

    func testChoosingAnEffortSendsItThroughTheConversation() {
        let controls = RecordingControls()
        let actions = AgentChatActions(controls: controls)
        let said = AgentChatCommands.setEffort("high", efforts: settings.session.efforts, set: actions.setEffort!)
        XCTAssertEqual(controls.calls, ["effort high"], "conversation_set_effort on macOS and iPhone")
        XCTAssertEqual(said, "Effort: High")
    }

    func testEachOptionsRowSendsItsSetting() {
        let controls = RecordingControls()
        let set = AgentChatActions(controls: controls).setSetting!
        let rows = Dictionary(uniqueKeysWithValues: AgentChatOptionRow.rows(settings.session.settings).map { ($0.id, $0) })
        XCTAssertEqual(AgentChatCommands.setSetting(rows["output_style"]!, value: "explanatory", set: set), "Output style: Explanatory")
        XCTAssertEqual(
            AgentChatCommands.setSetting(rows["fast_mode"]!, value: AgentChatOptionRow.toggleValue(true), set: set),
            "Fast mode: On")
        XCTAssertEqual(AgentChatCommands.setSetting(rows["sandbox"]!, value: "danger-full-access", set: set), "Sandbox: Full access")
        XCTAssertEqual(AgentChatCommands.setSetting(rows["service_tier"]!, value: "priority", set: set), "Speed: Fast",
            "Codex's own tier ID (kit codex.rs: Standard is `default`, Fast is `priority`)")
        XCTAssertNil(AgentChatCommands.setSetting(rows["service_tier"]!, value: "default", set: set), "already Standard")
        XCTAssertEqual(rows["service_tier"]!.choices.map(\.label), ["Standard", "Fast"])
        XCTAssertEqual(controls.calls, [
            "setting output_style=explanatory", "setting fast_mode=true", "setting sandbox=danger-full-access",
            "setting service_tier=priority",
        ])
    }

    func testReviewListsWhatTheConversationsHostReports() async {
        let controls = RecordingControls()
        let source = await AgentChatActions(controls: controls).reviewSource?()
        XCTAssertEqual(source?.recordedBase, "main")
        XCTAssertEqual(controls.calls, ["review sources"], "git on the Mac, conversation_review_sources on iPhone")
    }

    func testAModeChangeReachesTheConversationAndItsRefusalIsTheError() async {
        let controls = RecordingControls()
        controls.acceptsMode = false
        let session = decode(ConversationSessionInfo.self, #"{"modes":[{"id":"plan","label":"Plan"}]}"#)
        let said = await AgentChatCommands.changeMode(
            "plan", session: session, setMode: AgentChatActions(controls: controls).setMode!)
        XCTAssertNil(said)
        XCTAssertEqual(controls.calls, ["mode plan"])
        XCTAssertEqual(controls.error, "Codex can't change mode during a turn.")
    }
}

// MARK: - Final re-audit (CL-B, CX-D, CX-I, SES-C)

@MainActor
final class AgentChatFinalAuditTests: XCTestCase {
    /// CL-B: opening Usage asks for the breakdown and shows what came back; nothing is asked
    /// when the agent offers none.
    func testOpeningUsageAsksForTheContextBreakdown() async throws {
        let offered = AgentChatUsageSummary(snapshot: snapshot(capabilities: #"{"context_breakdown":true}"#))
        let agent = ActionRecorder(reply: decode(ConversationActionResult.self, """
            {"type":"context_breakdown","total":76000,"window":200000,"categories":[
              {"name":"System prompt","tokens":3100},{"name":"Messages","tokens":72900}]}
            """))
        let breakdown = await AgentChatCommands.contextBreakdown(offered, perform: agent.perform)
        XCTAssertEqual(agent.sent, [ConversationAction.contextBreakdown])
        XCTAssertEqual(breakdown?.categories.map(\.name), ["System prompt", "Messages"])
        XCTAssertEqual(breakdown?.free, 124_000)
        let notOffered = ActionRecorder()
        let none = await AgentChatCommands.contextBreakdown(
            AgentChatUsageSummary(snapshot: snapshot()), perform: notOffered.perform)
        XCTAssertNil(none)
        XCTAssertEqual(notOffered.sent, [], "no context_breakdown without the capability")
    }

    /// CX-D: Review… asks the daemon (`conversation_review_sources`) first and uses the host's own
    /// list only when the daemon cannot say. Mac/iPad pass git as the fallback, iPhone none.
    func testReviewAsksTheDaemonFirstAndFallsBackOnlyWhenItCannotSay() async throws {
        let reply = decode(AgentChatReviewSourcesReply.self, """
            {"type":"conversation_review_sources","agent_id":"ag-1","sources":{"uncommitted":{"files":1,"added":2,"removed":0},
             "base_branch":"main","branches":["main"],"commits":[]}}
            """)
        var asked: [String] = []
        let fromDaemon = await AgentChatCommands.reviewSource(
            nowMs: 0,
            daemon: { asked.append("daemon"); return reply },
            fallback: { asked.append("git"); return AgentChatReviewSource(recordedBase: "git-base") })
        XCTAssertEqual(fromDaemon?.recordedBase, "main")
        XCTAssertEqual(asked, ["daemon"], "git is not read when the daemon answers")
        asked = []
        let older = await AgentChatCommands.reviewSource(
            nowMs: 0,
            daemon: { asked.append("daemon"); return nil },
            fallback: { asked.append("git"); return AgentChatReviewSource(recordedBase: "git-base") })
        XCTAssertEqual(older?.recordedBase, "git-base")
        XCTAssertEqual(asked, ["daemon", "git"])
        let phone = await AgentChatCommands.reviewSource(nowMs: 0, daemon: { nil }, fallback: { nil })
        XCTAssertNil(phone, "the iPhone then offers Uncommitted changes and Custom instructions")
    }

    /// CX-I: Codex refuses a terminal command naming its equivalent; the chat shows that text
    /// above the message box and the draft stays.
    func testARefusedCodexCommandShowsTheEquivalentAboveTheMessageBox() async {
        let controls = RefusingControls(
            refusal: "/permissions is a Codex terminal command. Choose what Codex may do with the mode picker and the sandbox setting.")
        let actions = AgentChatActions(controls: controls)
        let composer = AgentChatComposerDraft()
        var draft = "/permissions"
        let sent = await composer.submit(
            text: Binding(get: { draft }, set: { draft = $0 }), includesAttachments: false, send: actions.send)
        XCTAssertFalse(sent)
        XCTAssertEqual(controls.sent, ["/permissions"])
        XCTAssertEqual(draft, "/permissions")
        XCTAssertEqual(
            AgentChatComposerErrors.lines(error: controls.error, dropErrors: []),
            ["/permissions is a Codex terminal command. Choose what Codex may do with the mode picker and the sandbox setting."])
        XCTAssertEqual(AgentChatComposerErrors.lines(error: "  ", dropErrors: []), [], "nothing shown without an error")
    }

    /// SES-C: the iPhone long-press menu on a user message: "Message actions" with Copy, then
    /// "Rewind to before this message" with the agent's options, then Fork from here.
    func testTheIPhoneLongPressMenuHoldsCopyTheRewindOptionsAndFork() throws {
        let s = snapshot(driver: "codex", capabilities: #"{"rewind":true,"fork":true}"#, session: """
            {"rewind_options":[{"id":"conversation","label":"Rewind conversation",
              "description":"Removes this message and everything after it from Codex's history. Files are not restored.",
              "restores_files":false,"rewinds_conversation":true}]}
            """, items: """
            [{"id":"u1","status":"completed","type":"user_message","text":"First","rewind":["conversation"]},
             {"id":"u2","status":"completed","type":"user_message","text":"Second","rewind":["conversation"]}]
            """)
        let item = s.items[1]
        let menu = AgentChatMessageMenu(
            touch: true, rewind: AgentChatRewindMenu(item: item, snapshot: s, agentName: "Codex"),
            fork: AgentChatForkFromHere(item: item, items: s.items, snapshot: s))
        XCTAssertEqual(menu.sections.map(\.title), ["Message actions", "Rewind to before this message", nil])
        XCTAssertEqual(menu.sections.map { $0.items.map(\.label) }, [["Copy"], ["Rewind conversation"], ["Fork from here"]])
        let first = AgentChatMessageMenu(
            touch: true, rewind: AgentChatRewindMenu(item: s.items[0], snapshot: s, agentName: "Codex"),
            fork: AgentChatForkFromHere(item: s.items[0], items: s.items, snapshot: s))
        XCTAssertEqual(first.sections.flatMap { $0.items.map(\.label) }, ["Copy", "Rewind conversation"], "no fork on the first")
        let assistant = AgentChatMessageMenu(touch: true, rewind: nil, fork: nil)
        XCTAssertEqual(assistant.sections, [.init(title: "Message actions", items: [.copy])])
        XCTAssertNil(AgentChatMessageMenu(touch: false, rewind: nil, fork: nil).sections[0].title, "the Mac lists Copy alone")
        XCTAssertEqual(AgentChatMessageActionsCopy.userBubbleLabel("Second"), "Your message: Second. Actions available")
    }
}

/// A conversation whose agent refuses every message with `refusal`, as the hosts report it.
@MainActor
private final class RefusingControls: AgentConversationControls {
    let refusal: String
    init(refusal: String) { self.refusal = refusal }
    var snapshot: ConversationSnapshot?
    var error: String?
    var steeringFeedback: String?
    var draft = ""
    var answering: Set<String> = []
    var canAct = true
    var sent: [String] = []

    func send(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool {
        sent.append(text)
        error = refusal
        return false
    }
    func queueNextTurn(text: String, attachments: [ConversationAttachment], mentions: [ConversationMention]) async -> Bool { false }
    func steer(
        text: String, attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String
    ) async -> Bool { false }
    func interrupt() {}
    func respond(to request: ConversationRequest, decision: ConversationDecision) {}
    func setModel(_ model: String) {}
    func setMode(_ mode: String) async -> Bool { false }
    func setEffort(_ effort: String) {}
    func setSetting(_ settingId: String, value: String) {}
    func perform(_ action: ConversationAction) async -> ConversationActionResult? { nil }
    func sendNow(queuedId: String) {}
    func unqueue(queuedId: String) {}
    func compact() {}
    func retry() {}
    func upload(name: String, mime: String, data: Data) async throws -> ConversationAttachment { throw CancellationError() }
    func listFiles() async -> [ConversationFileEntry] { [] }
    func listSavedPrompts() async -> [ConversationSavedPrompt] { [] }
}

@MainActor
final class AgentChatScreenDraftIsolationTests: XCTestCase {
    /// A `@Binding` is a dynamic property: SwiftUI refreshes its value on every update of the view
    /// that holds it, so the screen would read the host's observable draft and re-evaluate its whole
    /// body, transcript included, on each keystroke. Only the composer box may read the draft.
    func testGivenTheScreenContentShouldHoldTheDraftWithoutReadingItOnUpdate() {
        let screen = AgentChatScreenContent(
            snapshot: nil, draft: .constant(""),
            actions: AgentChatActions(send: { _, _, _ in true }, interrupt: {}, respond: { _, _ in }),
            agentName: "Agent"
        ) { EmptyView() }

        let draft = Mirror(reflecting: screen).children.first { $0.label == "draft" || $0.label == "_draft" }

        XCTAssertEqual(draft?.label, "draft")
        XCTAssertFalse(draft?.value is any DynamicProperty)
    }

    func testGivenDraftHandleFromClosuresShouldNotInvokeGetterDuringScreenConstruction() {
        var reads = 0
        let handle = AgentChatDraftHandle(
            get: {
                reads += 1
                return "hello"
            },
            set: { _ in }
        )
        _ = AgentChatScreenContent(
            snapshot: nil, draftHandle: handle,
            actions: AgentChatActions(send: { _, _, _ in true }, interrupt: {}, respond: { _, _ in }),
            agentName: "Agent"
        ) { EmptyView() }

        XCTAssertEqual(reads, 0, "constructing AgentChatScreenContent must not read the observable draft")
    }
}

final class ChatComposerMentionStyleDiffTests: XCTestCase {
    func testGivenNoMentionsBeforeOrAfterShouldProduceNoStorageMutations() {
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: [], current: [], textLength: 500, editedRange: NSRange(location: 499, length: 1))
        XCTAssertTrue(diff.isEmpty)
    }

    func testGivenTypingFarFromExistingMentionsShouldProduceNoStorageMutations() {
        let mentions = [NSRange(location: 0, length: 12), NSRange(location: 14, length: 10)]
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: mentions, current: mentions, textLength: 1500, editedRange: NSRange(location: 1499, length: 1))
        XCTAssertTrue(diff.isEmpty)
    }

    func testGivenTypingDirectlyAfterAMentionShouldClearOnlyThatMentionAndTheNewChar() {
        let old = [NSRange(location: 0, length: 12)]
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: old, current: [], textLength: 13, editedRange: NSRange(location: 12, length: 1))
        XCTAssertEqual(diff.clear, [NSRange(location: 0, length: 12), NSRange(location: 12, length: 1)])
        XCTAssertTrue(diff.apply.isEmpty)
    }

    func testGivenInsertionBeforeAMentionShouldUpdateOnlyTheMovedMentionRanges() {
        let old = [NSRange(location: 5, length: 12)]
        let moved = [NSRange(location: 6, length: 12)]
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: old, current: moved, textLength: 1500, editedRange: NSRange(location: 0, length: 1))
        XCTAssertEqual(diff.clear, [NSRange(location: 5, length: 12)])
        XCTAssertEqual(diff.apply, [NSRange(location: 6, length: 12)])
    }

    func testGivenNewlyAddedMentionShouldApplyOnlyTheNewRange() {
        let first = NSRange(location: 0, length: 8)
        let second = NSRange(location: 20, length: 10)
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: [first], current: [first, second], textLength: 50, editedRange: second)
        XCTAssertEqual(diff.apply, [second])
    }

    func testGivenWholeTextReplacementWithUnchangedMentionRangeShouldReapplyMention() {
        // Accepting a slash/skill completion replaces the entire draft while keeping an
        // earlier @mention at the same range; clearing the whole range must re-apply it.
        let mention = NSRange(location: 4, length: 12)
        let whole = NSRange(location: 0, length: 24)
        let diff = ChatComposerMentionStyleDiff.compute(
            previous: [mention], current: [mention], textLength: 24, editedRange: whole)
        XCTAssertEqual(diff.clear, [whole])
        XCTAssertEqual(diff.apply, [mention])
    }
}

final class AgentChatComposerChipsStateTests: XCTestCase {
    func testGivenUnrelatedSessionCommandOrUsageChangesShouldKeepChipsEqual() throws {
        var caps = ConversationCapabilities()
        caps.setModel = true
        caps.setMode = true
        caps.setEffort = true
        var sessionA = ConversationSessionInfo()
        sessionA.models = [ConversationOption(id: "opus", label: "Opus", description: nil)]
        sessionA.currentModel = "opus"
        sessionA.modes = [ConversationOption(id: "plan", label: "Plan", description: nil)]
        sessionA.currentMode = "plan"
        sessionA.efforts = [ConversationOption(id: "high", label: "High", description: nil)]
        sessionA.currentEffort = "high"

        var sessionB = sessionA
        let cmdJSON = #"{"name":"foo","description":"bar","kind":"command"}"#
        sessionB.commands = [try JSONDecoder().decode(ConversationCommand.self, from: Data(cmdJSON.utf8))]
        sessionB.title = "Different Title"

        let thread = ConversationThread(driver: "claude", nativeSessionId: nil, model: "opus", agentVersion: nil)
        var gating = AgentChatComposerGating(snapshot: nil)
        gating.modeChip = true
        gating.modelChip = true
        gating.effortChip = true

        let stateA = AgentChatComposerChips.State(
            gating: gating, session: sessionA, thread: thread,
            modeFlash: false, modeShake: 0, hasSetMode: true, hasSetModel: true, hasSetEffort: true, hasSetSetting: true)
        let stateB = AgentChatComposerChips.State(
            gating: gating, session: sessionB, thread: thread,
            modeFlash: false, modeShake: 0, hasSetMode: true, hasSetModel: true, hasSetEffort: true, hasSetSetting: true)

        XCTAssertEqual(stateA, stateB)

        var sessionC = sessionA
        sessionC.currentEffort = "low"
        let stateC = AgentChatComposerChips.State(
            gating: gating, session: sessionC, thread: thread,
            modeFlash: false, modeShake: 0, hasSetMode: true, hasSetModel: true, hasSetEffort: true, hasSetSetting: true)
        XCTAssertNotEqual(stateA, stateC)
    }
}

// MARK: - Header that never wraps, the context line and compaction

final class AgentChatHeaderTierTests: XCTestCase {
    func testGivenPaneWidthsShouldPickEachTierAtItsBreakpoint() {
        XCTAssertEqual(AgentChatHeaderTier.of(width: 900), .full)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 600), .full)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 599.5), .compact)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 440), .compact)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 439), .tight)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 320), .tight)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 319), .minimal)
        XCTAssertEqual(AgentChatHeaderTier.of(width: 0), .minimal)
    }

    func testGivenEachTierTheStatusShouldDropItsWordBeforeItsTimer() {
        let working = AgentChatStatus.working(seconds: 72)
        XCTAssertEqual(working.label(tier: .full), "Working · 1:12")
        XCTAssertEqual(working.label(tier: .compact), "1:12")
        XCTAssertNil(working.label(tier: .tight), "the dot alone")
        XCTAssertEqual(AgentChatStatus.ready.label(tier: .full), "Ready")
        XCTAssertNil(AgentChatStatus.ready.label(tier: .compact))
        XCTAssertNil(AgentChatStatus.waiting.label(tier: .compact))
        XCTAssertEqual(AgentChatStatus.retrying(attempt: 2, maxAttempts: 5, seconds: 8).label(tier: .compact), "0:08")
    }

    func testGivenACompactionTheStatusShouldKeepItsWordToTheTightWidth() {
        let compacting = AgentChatStatus.compacting(seconds: 21)
        XCTAssertEqual(compacting.label(tier: .full), "Compacting · 0:21")
        XCTAssertEqual(compacting.label(tier: .compact), "Compacting · 0:21")
        XCTAssertEqual(compacting.label(tier: .tight), "Compacting")
        XCTAssertNil(compacting.label(tier: .minimal), "the spinner alone")
    }

    func testGivenEachTierTheLimitChipShouldShortenToItsIcon() {
        let limits = AgentChatLimits(
            windows: [ConversationRateLimitWindow(id: "five_hour", label: "5-hour", status: "warning", utilization: 0.87)],
            nowMs: 0)
        XCTAssertEqual(limits.chipText(tier: .full), "Limit 87%")
        XCTAssertEqual(limits.chipText(tier: .compact), "87%")
        XCTAssertEqual(limits.chipText(tier: .tight), "87%")
        XCTAssertNil(limits.chipText(tier: .minimal))
    }

    func testGivenTheTightWidthShouldMoveUsagePlanAndShellsIntoTheMoreMenu() {
        let usage = decode(ConversationUsage.self, #"{"context_used":70000,"context_window":200000}"#)
        let context = AgentChatContextUsage(usage: usage)
        let plan = AgentChatPlanProgress(items: [
            decode(ConversationItem.self, #"{"id":"p","status":"completed","type":"plan","entries":[{"text":"a","status":"completed"},{"text":"b","status":"pending"}]}"#)
        ])
        let shells = AgentChatShells(
            snapshot: snapshot(session: #"{"background_tasks":[{"id":"t1","kind":"shell","status":"running","description":"sleep","command":"sleep 9"}]}"#),
            nowMs: 0)

        let tight = AgentChatHeaderOverflow(tier: .tight, context: context, cost: "$47.96", plan: plan, shells: shells)
        XCTAssertEqual(tight.items.map(\.kind), [.usage, .plan, .shells])
        XCTAssertEqual(tight.items.map(\.detail), ["35% · $47.96", "1 of 2", "1"])
        XCTAssertEqual(tight.items[0].accessibilityLabel, "Usage…, 35% · $47.96")
        XCTAssertEqual(
            AgentChatHeaderOverflow(tier: .minimal, context: nil, cost: nil, plan: nil, shells: nil).items.map(\.detail),
            [nil], "Usage… stays, with nothing to add")
        XCTAssertTrue(AgentChatHeaderOverflow(tier: .compact, context: context, cost: "$1", plan: plan, shells: shells).items.isEmpty)
        XCTAssertTrue(AgentChatHeaderOverflow(tier: .full, context: context, cost: "$1", plan: plan, shells: shells).items.isEmpty)
        XCTAssertEqual(plan?.shortChipText, "1/2")
        XCTAssertEqual(shells.shortChipText, "1")
    }
}

final class AgentChatContextLineTests: XCTestCase {
    private func line(used: Int, window: Int? = 200_000, compactAt: Int? = 167_000, compacting: Bool = false)
        -> AgentChatContextLine?
    {
        var usage = ConversationUsage()
        usage.reportedContextUsed = used
        usage.contextWindow = window
        usage.compactAt = compactAt
        return AgentChatContextLine(usage: usage, compacting: compacting)
    }

    func testGivenLowMidAndNearCompactionUsageShouldFillAndColourAgainstTheMark() throws {
        let low = try XCTUnwrap(line(used: 24_000))
        XCTAssertEqual(low.fraction, 0.12, accuracy: 0.0001)
        XCTAssertEqual(try XCTUnwrap(low.mark), 0.835, accuracy: 0.0001)
        XCTAssertEqual(low.tone, .room)

        XCTAssertEqual(line(used: 110_000)?.tone, .room, "66% of the way to the mark")
        XCTAssertEqual(line(used: 125_250)?.tone, .near, "75% of the way")
        XCTAssertEqual(line(used: 158_000)?.tone, .near)
        XCTAssertEqual(line(used: 158_650)?.tone, .critical, "95% of the way")
        XCTAssertEqual(line(used: 199_000)?.tone, .critical)
        XCTAssertEqual(line(used: 400_000)?.fraction, 1, "never past the end")
    }

    func testGivenNoReportedCompactionPointShouldShowNoMarkAndANeutralFill() {
        let codex = line(used: 160_000, window: 258_400, compactAt: nil)
        XCTAssertNil(codex?.mark, "never estimated")
        XCTAssertEqual(codex?.tone, .neutral)
        XCTAssertEqual(codex?.helpText, "160k of 258k")
        XCTAssertNil(line(used: 10, compactAt: 300_000)?.mark, "a point past the window is ignored")
    }

    func testGivenNoWindowShouldKeepThePlainBorder() {
        XCTAssertNil(line(used: 50_000, window: nil))
        XCTAssertNil(line(used: 50_000, window: 0))
        XCTAssertNil(AgentChatContextLine(usage: nil))
    }

    func testGivenACompactionShouldTurnTheFillToTheAccent() {
        XCTAssertEqual(line(used: 165_000, compacting: true)?.tone, .compacting)
    }

    func testGivenAMarkShouldSayHowFarItIsInTheHelpAndToVoiceOver() throws {
        let mid = try XCTUnwrap(line(used: 110_000))
        XCTAssertEqual(mid.helpText, "110k of 200k · compacts at 167k (57k left)")
        XCTAssertEqual(mid.accessibilityLabel, "Context used: 55 percent of 200k tokens. Compacts at 167k.")
        XCTAssertEqual(line(used: 170_000)?.helpText, "170k of 200k · compacts at 167k (0 left)")
        var usage = ConversationUsage()
        usage.reportedContextUsed = 110_000
        usage.contextWindow = 200_000
        usage.compactAt = 167_000
        XCTAssertEqual(AgentChatContextUsage(usage: usage)?.caption, "context used · compacts at 167k")
        usage.compactAt = nil
        XCTAssertEqual(AgentChatContextUsage(usage: usage)?.caption, "context used")
    }

    func testGivenTheDaemonsUsageShouldDecodeTheCompactionPoint() {
        let usage = decode(ConversationUsage.self, #"{"context_used":40000,"context_window":1000000,"compact_at":967000}"#)
        XCTAssertEqual(usage.compactAt, 967_000)
        XCTAssertNil(decode(ConversationUsage.self, #"{"context_used":1}"#).compactAt)
    }
}

final class AgentChatCompactionTextTests: XCTestCase {
    func testGivenTheAgentsStatsShouldSayWhatTheCompactionDid() {
        let item = decode(
            ConversationItem.self,
            #"{"id":"c","status":"completed","type":"compaction","summary":"s","stats":{"trigger":"auto","tokens_before":165200,"tokens_after":13600,"duration_ms":24000}}"#)
        guard case .compaction(let summary, let stats) = item.body else { return XCTFail("\(item.body)") }
        XCTAssertEqual(summary, "s")
        XCTAssertEqual(AgentChatCompactionText.divider(stats), "Compacted automatically · 165k → 13.6k tokens · 0:24")
        XCTAssertEqual(
            AgentChatCompactionText.dividerAccessibilityLabel(stats),
            "Compacted automatically, 165k to 13.6k tokens, 0:24")
        let manual = ConversationCompactionStats(trigger: "manual", tokensBefore: 38_596, tokensAfter: 13_557, durationMs: 5_339)
        XCTAssertEqual(AgentChatCompactionText.divider(manual), "Compacted · 38.6k → 13.6k tokens · 0:05")
    }

    func testGivenNoStatsShouldKeepTheDividersWords() {
        XCTAssertEqual(AgentChatCompactionText.divider(nil), "Earlier messages summarized")
        XCTAssertEqual(AgentChatCompactionText.divider(ConversationCompactionStats()), "Earlier messages summarized")
        let item = decode(ConversationItem.self, #"{"id":"c","status":"completed","type":"compaction"}"#)
        XCTAssertEqual(item.body, .compaction(summary: nil, stats: nil))
    }

    func testGivenACompactingActivityShouldShowTheLiveRowWithItsTime() {
        let compacting = decode(
            ConversationActivity.self, #"{"kind":"compacting","message":"Compacting the conversation…","since_ms":1000}"#)
        XCTAssertEqual(AgentChatCompactionText.compactingSince(compacting), 1000)
        let retrying = decode(ConversationActivity.self, #"{"kind":"retrying","message":"","since_ms":1000}"#)
        XCTAssertNil(AgentChatCompactionText.compactingSince(retrying))
        XCTAssertNil(AgentChatCompactionText.compactingSince(nil))
        XCTAssertEqual(AgentChatCompactionText.liveTitle(seconds: 21), "Compacting the conversation · 0:21")
        XCTAssertEqual(
            AgentChatCompactionText.liveDetail(agentName: "Claude", contextUsed: 165_000),
            "Claude is summarizing earlier messages (165k tokens) to free its context. It carries on when it's done.")
        XCTAssertEqual(
            AgentChatCompactionText.liveDetail(agentName: "Codex", contextUsed: nil),
            "Codex is summarizing earlier messages to free its context. It carries on when it's done.")
    }
}

#if os(macOS)
import AppKit

/// A narrow chat pane: the composer's chips must fit the width they are offered, not lay the whole
/// chat out wider than the pane (which the hosting view then centres and clips on both sides).
@MainActor
final class AgentChatComposerChipsNarrowLayoutTests: XCTestCase {
    private func chips() -> some View {
        var session = ConversationSessionInfo()
        session.modes = [ConversationOption(id: "bypassPermissions", label: "Bypass Permissions", description: nil)]
        session.currentMode = "bypassPermissions"
        session.models = [ConversationOption(id: "opus", label: "Opus 5.5 with a long model name", description: nil)]
        session.currentModel = "opus"
        session.efforts = [ConversationOption(id: "medium", label: "Medium", description: nil)]
        session.currentEffort = "medium"
        var gating = AgentChatComposerGating(snapshot: nil)
        gating.modeChip = true
        gating.modelChip = true
        gating.effortChip = true
        gating.optionsChip = true
        let state = AgentChatComposerChips.State(
            gating: gating, session: session,
            thread: ConversationThread(driver: "claude", nativeSessionId: nil, model: "opus", agentVersion: nil),
            modeFlash: false, modeShake: 0, hasSetMode: true, hasSetModel: true, hasSetEffort: true,
            hasSetSetting: true)
        return AgentChatComposerChips(
            state: state, onChooseMode: { _ in }, onChooseModel: { _ in }, onChooseEffort: { _ in },
            onSetSetting: { _, _ in })
            .equatable()
    }

    func testGivenANarrowPaneTheChipsShouldFitTheOfferedWidthOnOneRow() {
        let host = NSHostingController(rootView: chips())
        let natural = host.sizeThatFits(in: CGSize(width: CGFloat.infinity, height: .infinity))
        XCTAssertGreaterThan(natural.width, 260, "the labels need more than the narrow width")

        let narrow = host.sizeThatFits(in: CGSize(width: 260, height: CGFloat.infinity))
        XCTAssertLessThanOrEqual(narrow.width, 260, "the labels truncate instead of overflowing the pane")
        XCTAssertEqual(narrow.height, natural.height, accuracy: 0.5, "the chips stay on one row")
    }

    func testGivenRoomTheChipsShouldKeepTheirFullLabels() {
        let host = NSHostingController(rootView: chips())
        let natural = host.sizeThatFits(in: CGSize(width: CGFloat.infinity, height: .infinity))
        let roomy = host.sizeThatFits(in: CGSize(width: 2000, height: CGFloat.infinity))
        XCTAssertEqual(roomy.width, natural.width, accuracy: 0.5, "the chips do not stretch")
    }

    func testTheModeLabelGivesWayFirstAndTheModelLabelLast() {
        let order = AgentChatComposerChipKind.allCases.sorted { $0.layoutPriority < $1.layoutPriority }
        XCTAssertEqual(order, [.mode, .effort, .model])
    }
}

/// The context line is the header's bottom edge: no transcript shows above it, and a user bubble
/// scrolled up against the header must not hide its mark, which hangs below.
@MainActor
final class AgentChatContextLineLayeringTests: XCTestCase {
    private static let width = 200
    private static let headerHeight = 40

    /// The pane's pixels, 4 bytes (RGBA) each, with an opaque magenta transcript.
    private func pixels() throws -> [UInt8] {
        var usage = ConversationUsage()
        usage.reportedContextUsed = 110_000
        usage.contextWindow = 200_000
        usage.compactAt = 167_000
        let line = try XCTUnwrap(AgentChatContextLine(usage: usage))
        let height = 120
        let pane = AgentChatView(isEmpty: false) {
            Color.black.frame(height: CGFloat(Self.headerHeight))
                .overlay(alignment: .bottom) { AgentChatContextLineView(line: line) }
        } transcript: {
            Color(.sRGB, red: 1, green: 0, blue: 1)
        } composer: {
            EmptyView()
        }
        .frame(width: CGFloat(Self.width), height: CGFloat(height))
        let image = try XCTUnwrap(ImageRenderer(content: pane).cgImage)
        var bytes = [UInt8](repeating: 0, count: Self.width * height * 4)
        try bytes.withUnsafeMutableBytes { buffer in
            let context = try XCTUnwrap(CGContext(
                data: buffer.baseAddress, width: Self.width, height: height, bitsPerComponent: 8,
                bytesPerRow: Self.width * 4, space: XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB)),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
            context.draw(image, in: CGRect(x: 0, y: 0, width: Self.width, height: height))
        }
        return bytes
    }

    func testGivenAnOpaqueRowUnderTheHeaderShouldStillDrawTheContextLineAndItsMark() throws {
        let bytes = try pixels()
        func isTranscript(x: Int, belowHeader y: Int) -> Bool {
            let at = ((Self.headerHeight + y) * Self.width + x) * 4
            return bytes[at] > 200 && bytes[at + 1] < 60 && bytes[at + 2] > 200
        }
        for x in [50, 190] {  // under the fill (55% of the width) and the track past it
            for y in -Self.headerHeight..<0 {
                XCTAssertFalse(isTranscript(x: x, belowHeader: y), "transcript above the line, at \(x), \(y)")
            }
            XCTAssertTrue(isTranscript(x: x, belowHeader: 0), "the transcript starts right under the line")
        }
        func isHeader(x: Int, belowHeader y: Int) -> Bool {
            let at = ((Self.headerHeight + y) * Self.width + x) * 4
            return bytes[at..<at + 3].allSatisfy { $0 < 5 }
        }
        XCTAssertTrue(isHeader(x: 50, belowHeader: -3), "the line is 2 points tall")
        for y in [-2, -1] {
            XCTAssertFalse(isHeader(x: 50, belowHeader: y), "the fill")
            XCTAssertFalse(isHeader(x: 190, belowHeader: y), "the track past the fill")
        }
        // The mark is at 83.5% of the width and hangs below the line.
        XCTAssertFalse(isTranscript(x: 166, belowHeader: 1), "the compaction mark")
    }
}
#endif

/// A question that only the person can answer, as it is drawn: nothing of it is cut, and it can be allowed only once
/// its whole title has been in view.
@MainActor
final class AgentChatQuestionInViewTests: XCTestCase {
    private static let host = "accounts.example.com." + String(repeating: "abcdefghi.", count: 20) + "evil.net"
    private static let width: CGFloat = 300
    /// Lower than the card, and higher than its title.
    private static let low: CGFloat = 240

    private func request(_ title: String, detail: String = "Asked by: hand") throws -> ConversationRequest {
        let options = [["id": "once", "label": "Allow once", "kind": "allow_once"], ["id": "no", "label": "Don't allow", "kind": "deny"]]
        let json: [String: Any] = [
            "id": "person:rq-1", "kind": "tool", "title": title, "status": "pending", "detail": detail, "options": options,
        ]
        return try JSONDecoder().decode(ConversationRequest.self, from: JSONSerialization.data(withJSONObject: json))
    }

    /// A window that shows a view and can be drawn, in the dark colors.
    @MainActor
    private final class Screen {
        let size: CGSize
        #if os(macOS)
        private let window: NSWindow
        private let host: NSHostingView<AnyView>

        init(_ size: CGSize, _ view: some View) throws {
            self.size = size
            host = NSHostingView(rootView: AnyView(view))
            window = NSWindow(contentRect: CGRect(origin: .zero, size: size), styleMask: .borderless, backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.appearance = NSAppearance(named: .darkAqua)
            window.contentView = host
            window.orderFrontRegardless()
        }

        func show(_ view: some View) { host.rootView = AnyView(view) }
        func close() { window.close() }

        private func image() throws -> CGImage {
            host.layoutSubtreeIfNeeded()
            let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: bitmap)
            return try XCTUnwrap(bitmap.cgImage)
        }
        #else
        private let window: UIWindow
        private let host: UIHostingController<AnyView>

        init(_ size: CGSize, _ view: some View) throws {
            self.size = size
            host = UIHostingController(rootView: AnyView(view))
            window = UIWindow(windowScene: try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first))
            window.frame = CGRect(origin: .zero, size: size)
            window.overrideUserInterfaceStyle = .dark
            host.safeAreaRegions = []
            window.rootViewController = host
            window.isHidden = false
        }

        func show(_ view: some View) { host.rootView = AnyView(view) }
        func close() { window.isHidden = true }
        /// As the system tells it of a window that is behind another one of the app.
        func isInFront(_ isInFront: Bool) { window.traitOverrides.activeAppearance = isInFront ? .active : .inactive }

        private func image() throws -> CGImage {
            window.layoutIfNeeded()
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            let drawn = UIGraphicsImageRenderer(size: size, format: format).image { _ in
                window.drawHierarchy(in: CGRect(origin: .zero, size: size), afterScreenUpdates: true)
            }
            return try XCTUnwrap(drawn.cgImage)
        }
        #endif

        /// 4 bytes (RGBA) for each point.
        func pixels() throws -> [UInt8] {
            let image = try image(), width = Int(size.width), height = Int(size.height)
            var bytes = [UInt8](repeating: 0, count: width * height * 4)
            try bytes.withUnsafeMutableBytes { buffer in
                let context = try XCTUnwrap(CGContext(
                    data: buffer.baseAddress, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                    space: XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB)), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
                context.draw(image, in: CGRect(origin: .zero, size: size))
            }
            return bytes
        }

        func picture() throws -> XCTAttachment {
            let image = try image()
            #if os(macOS)
            let attachment = XCTAttachment(image: NSImage(cgImage: image, size: size))
            #else
            let attachment = XCTAttachment(image: UIImage(cgImage: image))
            #endif
            attachment.lifetime = .keepAlways
            return attachment
        }
    }

    /// Gives a view less height than it needs, as a low window does, and all the room that it then takes.
    private struct Low: Layout {
        func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
            subviews[0].sizeThatFits(ProposedViewSize(width: proposal.width, height: 120))
        }

        func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
            subviews[0].place(at: bounds.origin, proposal: ProposedViewSize(width: bounds.width, height: 120))
        }
    }

    /// Which characters of the long name aren't drawn. Each in turn is another one: if it is cut or stands behind "…",
    /// the picture stays the same.
    private func unseen<Drawn: View>(_ drawn: (String) throws -> Drawn) async throws -> [Int] {
        func view(_ host: String) throws -> some View {
            let title = try drawn("Let “Release notes” use \(host)?")
            return Low { title }
                .frame(width: Self.width, height: 600, alignment: .top)
        }
        let screen = try Screen(CGSize(width: Self.width, height: 600), view(Self.host))
        defer { screen.close() }
        try await Task.sleep(for: .milliseconds(300))
        let whole = try screen.pixels()
        XCTAssertEqual(try screen.pixels(), whole, "the same is drawn the same")
        add(try screen.picture())
        var unseen: [Int] = []
        for at in Self.host.indices {
            var other = Self.host
            other.replaceSubrange(at...at, with: Self.host[at] == "x" ? "o" : "x")
            screen.show(try view(other))
            await Task.yield()
            if try screen.pixels() == whole { unseen.append(Self.host.distance(from: Self.host.startIndex, to: at)) }
        }
        screen.show(try view(Self.host))
        await Task.yield()
        XCTAssertEqual(try screen.pixels(), whole, "and it was the character that made the difference")
        return unseen
    }

    func testGivenALongWebsiteEveryCharacterOfItShouldBeDrawn() async throws {
        let unseen = try await unseen { title in
            AgentChatRequestCard(request: try request(title), canAct: false, onDecide: { _ in })
        }
        XCTAssertEqual(unseen, [], "characters that aren’t drawn")
    }

    /// A title that may be cut, in the same place: the test above notices it.
    func testGivenATitleThatIsCutItShouldBeNoticed() async throws {
        let unseen = try await unseen { title in
            VStack(alignment: .leading, spacing: 12) {
                Text(title).font(AgentChatTheme.titleFont)
                Text("Asked by: hand").fixedSize()
                Color.gray.frame(height: 60)
            }
        }
        XCTAssertTrue(unseen.contains(Self.host.count - 1), "the end of the name, which says whose it is: \(unseen)")
    }

    fileprivate enum Spot: Hashable { case nowhere, end, title, firstLine }

    @Observable @MainActor
    fileprivate final class Chat {
        var request: ConversationRequest
        var plan: AgentChatPlanQuestion?
        var spot = Spot.nowhere
        var isInFront = true
        var isCovered = false
        init(_ request: ConversationRequest) { self.request = request }
    }

    /// The card in a chat that is lower than the card, with more above it.
    private struct Transcript: View {
        let chat: Chat

        var body: some View {
            ScrollViewReader { reader in
                ScrollView {
                    Color.clear.frame(height: 600)
                    AgentChatRequestCard(request: chat.request, fetchPlan: { [plan = chat.plan] _ in plan }, onDecide: { _ in })
                        .overlay(alignment: .top) {
                            // The card's edge, the first line of its title, and a little of the second.
                            Color.clear.frame(height: 40).allowsHitTesting(false).id(Spot.firstLine)
                        }
                        .id(Spot.title)
                }
                .defaultScrollAnchor(.bottom)
                .onChange(of: chat.spot) { _, spot in
                    switch spot {
                    case .nowhere: break
                    case .end: reader.scrollTo(Spot.title, anchor: .bottom)
                    case .title: reader.scrollTo(Spot.title, anchor: .top)
                    case .firstLine: reader.scrollTo(Spot.firstLine, anchor: .bottom)
                    }
                }
            }
            .frame(width: AgentChatQuestionInViewTests.width, height: AgentChatQuestionInViewTests.low)
            .environment(\.agentChatIsCovered, chat.isCovered)
            #if os(macOS)
            .environment(\.controlActiveState, chat.isInFront ? .key : .inactive)
            #else
            .environment(\.scenePhase, chat.isInFront ? .active : .inactive)
            #endif
        }
    }

    /// Only a button that can be pressed has the accent; the logo is out of view at the end of the card.
    private func canAllow(_ screen: Screen) throws -> Bool {
        // The app that hosts the tests has no daemon to prove itself to.
        AgentChatAppProof.shared.failure = nil
        let bytes = try screen.pixels()
        let accents = stride(from: 0, to: bytes.count, by: 4).count { bytes[$0] > 215 && (85...160).contains(bytes[$0 + 1]) && bytes[$0 + 2] < 90 }
        return accents > 500
    }

    private func becomes(_ allowed: Bool, _ screen: Screen, _ what: String) async throws {
        let end = ContinuousClock.now + .seconds(10)
        while try canAllow(screen) != allowed, ContinuousClock.now < end { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertEqual(try canAllow(screen), allowed, what)
    }

    /// Longer than a beginning in view takes to count.
    private func stays(_ allowed: Bool, _ screen: Screen, _ what: String) async throws {
        try await Task.sleep(for: .milliseconds(1500))
        XCTAssertEqual(try canAllow(screen), allowed, what)
    }

    /// Shows that part for longer than it takes to count, and then the end with the buttons.
    /// The chat has to be drawn already: a spot set before that scrolls nowhere.
    private func shows(_ spot: Spot, _ chat: Chat) async throws {
        chat.spot = spot
        try await Task.sleep(for: .milliseconds(1500))
        chat.spot = .end
    }

    private static func lines(_ first: Int) -> String {
        (first..<(first + 14)).map { "Line \($0)" }.joined(separator: "\n")
    }

    func testGivenTheTitleOutOfViewAllowShouldWaitForAllOfIt() async throws {
        let title = "Let “Release notes” use \(Self.host)?"
        let chat = Chat(try request(title, detail: Self.lines(1)))
        let screen = try Screen(CGSize(width: Self.width, height: Self.low), Transcript(chat: chat))
        defer { screen.close() }

        chat.spot = .end
        try await stays(false, screen, "it opened at its end")
        add(try screen.picture())

        chat.spot = .firstLine
        try await Task.sleep(for: .milliseconds(1500))
        add(try screen.picture())
        chat.spot = .end
        try await stays(false, screen, "only its first line was in view, and not whose website it is")

        chat.isInFront = false
        try await shows(.title, chat)
        try await stays(false, screen, "it was in view, but not in front")
        chat.isInFront = true
        try await stays(false, screen, "in front, at its end")

        chat.spot = .title
        try await Task.sleep(for: .milliseconds(1500))
        add(try screen.picture())
        chat.spot = .end
        try await becomes(true, screen, "its whole title was in view")
        add(try screen.picture())

        // The same question with other words is another one.
        chat.request = try request(title, detail: Self.lines(2))
        try await becomes(false, screen, "its words changed")
        try await stays(false, screen, "its new words")
    }

    /// The chat stays in place behind Settings and the Library.
    func testGivenTheChatCoveredItsTitleShouldNotCountAsSeen() async throws {
        let chat = Chat(try request("Let “Release notes” use \(Self.host)?", detail: Self.lines(1)))
        chat.isCovered = true
        let screen = try Screen(CGSize(width: Self.width, height: Self.low), Transcript(chat: chat))
        defer { screen.close() }

        chat.spot = .end
        try await stays(false, screen, "it opened at its end")
        try await shows(.title, chat)
        try await stays(false, screen, "its title was in view, but behind something")
        chat.isCovered = false
        try await stays(false, screen, "nothing is over it now, and it shows its end")
        try await shows(.title, chat)
        try await becomes(true, screen, "its title was in view with nothing over it")
    }

    #if !os(macOS)
    /// On an iPad the scene of a window behind another one of the app is active too.
    func testGivenTheWindowBehindAnotherItsTitleShouldNotCountAsSeen() async throws {
        let chat = Chat(try request("Let “Release notes” use \(Self.host)?", detail: Self.lines(1)))
        let screen = try Screen(CGSize(width: Self.width, height: Self.low), Transcript(chat: chat))
        defer { screen.close() }
        screen.isInFront(false)

        chat.spot = .end
        try await stays(false, screen, "it opened at its end")
        try await shows(.title, chat)
        try await stays(false, screen, "its title was in view, but in a window behind another")
        screen.isInFront(true)
        try await stays(false, screen, "in front now, and it shows its end")
        try await shows(.title, chat)
        try await becomes(true, screen, "its title was in view in the window in front")
    }
    #endif

    /// The end of its list is in view at once, and that alone doesn't do.
    func testGivenAPlanWithItsTitleOutOfViewAllowShouldWaitForThatToo() async throws {
        let options = [["id": "once", "label": "Allow once", "kind": "allow_once"], ["id": "no", "label": "Don't allow", "kind": "deny"]]
        let asked: [String: Any] = [
            "id": "person:plan:rq-1", "kind": "tool", "title": "Replace the page?", "status": "pending",
            "detail": Self.lines(1), "options": options,
        ]
        let json: [String: Any] = ["type": "conversation_plan", "plan": ["Replace the name"], "request": asked]
        let plan = try JSONDecoder().decode(AgentChatPlanQuestion.self, from: JSONSerialization.data(withJSONObject: json))
        let chat = Chat(plan.request)
        chat.plan = plan
        // Until the plan is here the card is low, and its title can be in view.
        chat.isInFront = false
        let screen = try Screen(CGSize(width: Self.width, height: Self.low), Transcript(chat: chat))
        defer { screen.close() }
        try await Task.sleep(for: .milliseconds(1000))
        chat.spot = .end
        try await Task.sleep(for: .milliseconds(500))
        chat.isInFront = true

        try await stays(false, screen, "the list's end is in view, and the title wasn't")
        add(try screen.picture())
        try await shows(.title, chat)
        try await becomes(true, screen, "the title was in view too")
    }

    func testAWholeLineAtEachEndOfTheTitleCounts() {
        func ends(_ minY: CGFloat, _ height: CGFloat = 200, of title: CGFloat = 60) -> AgentChatTitleSight.Ends {
            AgentChatTitleSight.ends(height: title, visible: CGRect(x: 0, y: minY, width: 300, height: height))
        }
        XCTAssertEqual(ends(0), .both)
        XCTAssertEqual(ends(-140), .both)
        XCTAssertEqual(ends(4), .last, "the first line is cut at its top")
        XCTAssertEqual(ends(-141), .first, "the last line is cut at the chat's lower edge")
        XCTAssertEqual(ends(-182), .first)
        XCTAssertEqual(ends(-190), [], "only its edge is in view")
        XCTAssertEqual(ends(42), .last)
        XCTAssertEqual(ends(50), [], "only the edge of its last line")
        XCTAssertEqual(ends(0, 100, of: 300), .first, "higher than the chat")
        XCTAssertEqual(ends(200, 100, of: 300), .last)
        XCTAssertEqual(ends(100, 100, of: 300), [])
        XCTAssertEqual(ends(0, of: 17), .both, "one line")
        XCTAssertEqual(AgentChatTitleSight.ends(height: 60, visible: nil), [], "nothing tells where it stands")

        var sight = AgentChatTitleSight()
        XCTAssertFalse(sight.isMissing(of: ["a"]), "not known yet")
        XCTAssertFalse(sight.wasSeen(of: ["a"]))
        sight.inView = []
        sight.saw(.first, of: ["a"])
        XCTAssertFalse(sight.wasSeen(of: ["a"]))
        XCTAssertTrue(sight.isMissing(of: ["a"]))
        sight.inView = .last
        XCTAssertFalse(sight.isMissing(of: ["a"]), "the rest is in view now")
        sight.saw(.last, of: ["a"])
        XCTAssertTrue(sight.wasSeen(of: ["a"]), "one after the other")
        XCTAssertFalse(sight.wasSeen(of: ["a", "b"]))
        sight.saw(.last, of: ["b"])
        XCTAssertFalse(sight.wasSeen(of: ["b"]), "nothing is kept from another question")
    }
}
