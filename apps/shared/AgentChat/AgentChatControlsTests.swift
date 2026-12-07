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
    capabilities: String = "{}", session: String = "{}", turn: String? = nil, items: String = "[]",
    requests: String = "[]"
) -> ConversationSnapshot {
    decode(
        ConversationSnapshot.self,
        """
        {"agent_id":"a1","revision":1,"thread":{"driver":"claude","model":"claude-opus"},
         "capabilities":\(capabilities),"turn":\(turn ?? "null"),"items":\(items),"requests":\(requests),
         "session":\(session)}
        """)
}

private func request(kind: String, title: String = "Bash", detail: String = "", options: String, itemId: String? = nil)
    -> ConversationRequest
{
    decode(
        ConversationRequest.self,
        """
        {"id":"r1","kind":"\(kind)","title":"\(title)","detail":\(String(reflecting: detail)),"status":"pending",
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

    func testRadioReplacesAndCheckboxToggles() {
        let radio = decode(ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"},{"label":"B"}]}"#)
        let check = decode(
            ConversationQuestion.self, #"{"id":"q","question":"?","options":[{"label":"A"}],"multi_select":true}"#)
        XCTAssertEqual(AgentChatApproval.toggle("B", in: radio, current: ["A"]), ["B"])
        XCTAssertEqual(AgentChatApproval.toggle("A", in: check, current: ["A"]), [])
        XCTAssertEqual(AgentChatApproval.toggle("B", in: check, current: ["A"]), ["A", "B"])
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
}
