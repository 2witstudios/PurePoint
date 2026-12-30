import Foundation
import Observation
import SwiftUI

// Approval, question and plan cards as pure values (CHAT-3.4): which card a request is, its
// title, and its buttons labelled from the agent's option kinds.

nonisolated extension ConversationRequest {
    /// Only the person can answer it: PurePoint asks it itself, for a tool the agent called
    /// (`pu_core::conversation::PERSON_ONLY`). Its answers are shown as they are.
    var isPersonOnly: Bool { id.hasPrefix("person:") }

    /// It only stands in for a question with a whole plan, which is asked for on its own
    /// (`pu_core::conversation::PERSON_PLAN`): an app that doesn't know plans can't show the
    /// question without its plan.
    var bringsPlan: Bool { id.hasPrefix("person:plan:") }

    /// It only stands in for a question that a phone or tablet shows and signs the yes to
    /// (`pu_core::conversation::PERSON_SIGNED`). Its one answer here is no.
    var needsSignature: Bool { id.hasPrefix("person:signed:") }
}

/// Whether this app may answer what only the person can. On a Mac it proves to the daemon that it is
/// PurePoint, and finds out at its start whether that works. Until it does, every such answer is no,
/// so the card says why instead of offering any. One for the app: a transcript's rows get no
/// environment of the chat's.
@MainActor
@Observable
final class AgentChatAppProof {
    static let shared = AgentChatAppProof()

    /// Why the daemon doesn't take this app's word; nil while it does, and where no proof is asked for.
    var failure: String?
    /// How many checks are under way: a new daemon gets one of its own.
    private var checks = 0
    var isChecking: Bool { checks > 0 }
    /// Asks the daemon, and sets `failure`. Set by the Mac app.
    @ObservationIgnored var check: (@MainActor () async -> Void)?

    func tryAgain() async {
        guard let check else { return }
        checks += 1
        await check()
        checks -= 1
    }

    nonisolated static func told(_ failure: String) -> String {
        "This Mac can’t tell that it’s PurePoint that answers, so the answer is no: \(failure). "
            + "Answer on your paired phone, or quit PurePoint and open it again."
    }
}

/// The phones and machines that couldn't answer a question in a chat on this computer, for the person
/// to confirm where the question stands (HAND-5.12). The Mac app fills it.
@MainActor
@Observable
final class AgentChatConfirming {
    struct Offer: Equatable, Identifiable {
        let id: String
        let name: String
        /// "Phone or tablet" or "Machine".
        let kind: String
        /// What agents did so that it is in, a sentence for each.
        let notes: [String]
        /// What confirming it lets it do, and when not to.
        let means: String
    }

    var offers: [Offer] = []
    private(set) var isWorking = false
    private(set) var failure: String?
    /// By ID; nil when it is confirmed, else why not.
    @ObservationIgnored var confirm: ((String) async -> String?)?

    /// The same for one that isn't theirs: it isn't offered again.
    @ObservationIgnored var notMine: ((String) async -> String?)?

    func confirm(_ offer: Offer) async { await say(confirm, of: offer) }

    func notMine(_ offer: Offer) async { await say(notMine, of: offer) }

    private func say(_ told: ((String) async -> String?)?, of offer: Offer) async {
        guard let told, !isWorking else { return }
        isWorking = true
        failure = await told(offer.id)
        isWorking = false
    }

    nonisolated static func says(_ offer: Offer) -> String {
        "“\(Roles.plainText(offer.name))” can’t answer this for you until you confirm it here."
    }
}

nonisolated extension AgentChatPlanQuestion {
    /// The number of lines is told before the person has scrolled to the last.
    var heading: String { "What it will do, in the tool's words (\(plan.count))" }

    /// What the line `number` stands for, whole; nil where the line is all there is.
    func whole(_ number: Int) -> String? { texts?.first { $0.line == number }?.text }

    static let maxListHeight: CGFloat = 320

    static func listHeight(content: CGFloat) -> CGFloat { min(content, maxListHeight) }

    enum Scroll: Equatable { case edge(Edge), by(CGFloat) }

    /// What a key does to the list while it has the focus: else its end, and the yes with it, is out
    /// of reach without a pointer. `height`: of the part that is seen.
    static func scroll(by key: KeyEquivalent, height: CGFloat) -> Scroll? {
        switch key {
        case .downArrow: .by(40)
        case .upArrow: .by(-40)
        case .pageDown, .space: .by(max(40, height - 40))
        case .pageUp: .by(min(-40, 40 - height))
        case .home: .edge(.top)
        case .end: .edge(.bottom)
        default: nil
        }
    }

    /// Whether the end of the list is in view, with the list's frame in its scroll view.
    static func showsEnd(of list: CGRect) -> Bool {
        list.height > 0 && list.maxY <= listHeight(content: list.height) + 1
    }
}

nonisolated struct AgentChatApproval: Equatable, Sendable {
    nonisolated enum Role: Equatable, Sendable {
        /// The one filled, accent button.
        case primary
        /// An outlined button.
        case secondary
        /// "Deny" (or "Keep planning"): always present, plain. PurePoint's own question can have
        /// two: "Don't allow" and "Never".
        case deny
    }

    nonisolated struct Button: Equatable, Sendable, Identifiable {
        let optionId: String
        let label: String
        let role: Role
        var id: String { optionId }
    }

    nonisolated enum Body: Equatable, Sendable {
        /// "Run this command?" and the command.
        case command(String)
        /// "Edit", the path, its counts and a preview.
        case edit(path: String, added: Int, removed: Int, lines: [AgentChatApprovalDiffLine])
        /// The agent's questions, answered with "Answer".
        case questions([ConversationQuestion])
        /// "Plan" and its numbered steps.
        case plan([String])
        /// "{Tool}?" and the agent's description.
        case other(detail: String)
        /// An MCP server's form (elicitation): its fields, then Send, Decline and Cancel.
        case mcpForm(AgentChatMcpQuestion, [ConversationQuestion])
        /// An MCP server's page to open: "Open sign-in page", then "Waiting for sign-in…", with the
        /// agent's own Done, Decline and Cancel.
        case signIn(AgentChatMcpQuestion, url: URL?)
    }

    let title: String
    let body: Body
    let buttons: [Button]
    /// Why the agent asks, shown under the heading in the warning colour: such as Claude's safety
    /// check asking even in bypass permissions. Nil when the agent gives none.
    let reason: String?

    init(request: ConversationRequest, items: [ConversationItem] = []) {
        if let mcp = AgentChatMcpQuestion(request) {
            self.init(mcp: mcp, request: request)
        } else {
            self.init(approval: request, items: items)
        }
    }

    private init(mcp: AgentChatMcpQuestion, request: ConversationRequest) {
        reason = nil
        title = mcp.title
        switch mcp.kind {
        case .form:
            body = .mcpForm(mcp, request.questions)
            buttons = []
        case .url:
            body = .signIn(mcp, url: mcp.url)
            buttons = request.options.map { option in
                Button(
                    optionId: option.id, label: option.label,
                    role: option.isAllow ? .primary : option.kind == "cancel" ? .deny : .secondary)
            }
        }
    }

    private init(approval request: ConversationRequest, items: [ConversationItem]) {
        // A question card is the agent's own question: no permission reason to give.
        self.reason = request.kind == "question" ? nil : Self.reason(request.reason)
        switch request.kind {
        case "question":
            let questions = request.questions
            title = questions.count == 1 ? questions[0].question : request.title
            body = .questions(questions)
            buttons = []
            return
        case "command":
            title = "Run this command?"
            body = .command(request.detail.isEmpty ? request.title : request.detail)
        case "file_change":
            let change = Self.fileChange(for: request, in: items)
            let path = change?.path ?? request.title
            let lines = change.map(AgentChatApprovalDiffLine.lines(for:)) ?? AgentChatApprovalDiffLine.lines(diff: request.detail)
            title = "Edit"
            body = .edit(
                path: path, added: lines.filter { $0.kind == .added }.count,
                removed: lines.filter { $0.kind == .removed }.count, lines: lines)
        case "plan":
            title = "Plan"
            body = .plan(Self.planSteps(request.detail))
        default:
            title = request.title.hasSuffix("?") ? request.title : request.title + "?"
            body = .other(detail: request.detail)
        }
        buttons =
            request.isPersonOnly
            ? Self.ownButtons(for: request.options)
            : Self.buttons(for: request.options, kind: request.kind)
    }

    /// The agent's reason for asking, from the request's own field; blank means none. The title
    /// is never parsed for one.
    static func reason(_ reason: String?) -> String? {
        let trimmed = reason?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? nil : trimmed
    }

    // MARK: - Buttons

    /// One primary (the allow-once option, else the first allow), the other allows outlined in
    /// the agent's order, and the first deny/cancel as Deny at the end.
    static func buttons(for options: [ConversationRequestOption], kind: String) -> [Button] {
        let primaryId = (options.first { $0.kind == "allow_once" } ?? options.first { $0.isAllow })?.id
        let denyId = (options.first { $0.kind == "deny" } ?? options.first { $0.kind == "cancel" })?.id
        var result: [Button] = []
        for option in options where option.id != denyId {
            if option.kind == "deny" || option.kind == "cancel" { continue }
            let role: Role = option.id == primaryId ? .primary : .secondary
            result.append(Button(optionId: option.id, label: label(for: option, requestKind: kind), role: role))
        }
        if let denyId, let option = options.first(where: { $0.id == denyId }) {
            result.append(Button(optionId: option.id, label: kind == "plan" ? "Keep planning" : "Deny", role: .deny))
        }
        return result
    }

    /// Every answer PurePoint offers to its own question, in its own words: the allows, the first
    /// of them primary, then each way to say no ("Don't allow" for now, "Never" for good).
    static func ownButtons(for options: [ConversationRequestOption]) -> [Button] {
        let allows = options.filter(\.isAllow)
        return allows.enumerated().map { index, option in
            Button(optionId: option.id, label: option.label, role: index == 0 ? .primary : .secondary)
        } + options.filter { !$0.isAllow }.map { Button(optionId: $0.id, label: $0.label, role: .deny) }
    }

    /// Those of the buttons of PurePoint's own question that count from a device the person hasn't
    /// confirmed there yet: "Don't allow". "Never" makes a rule, which waits for that as a yes does.
    static func refusing(_ buttons: [Button]) -> [Button] { buttons.filter { $0.optionId == "no" } }

    static func label(for option: ConversationRequestOption, requestKind: String) -> String {
        switch (option.kind, requestKind) {
        case ("allow_session", "file_change"): return "Apply all edits this session"
        case ("allow_always", _): return isSpecific(option.label) ? option.label : "Always allow"
        case ("allow_session", _): return isSpecific(option.label) ? option.label : "Allow this session"
        case ("allow_once", _):
            switch requestKind {
            case "file_change": return "Apply"
            case "plan": return "Start building"
            default: return isSpecific(option.label) ? option.label : "Allow"
            }
        default: return option.label
        }
    }

    /// Generic option words the card replaces with its own short labels; anything else (such as
    /// "Always allow cargo test") is the agent's specific label and is kept.
    private static let genericLabels: Set<String> = [
        "allow", "allow once", "yes", "ok", "approve", "accept", "proceed", "continue", "run",
        "always allow", "allow always", "always", "yes, always", "yes, allow always",
        "allow for session", "allow for this session", "allow this session", "yes, for this session",
        "yes, and don't ask again", "yes, and don’t ask again", "don't ask again",
    ]

    static func isSpecific(_ label: String) -> Bool {
        let normalized = label.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return !normalized.isEmpty && !genericLabels.contains(normalized)
    }

    // MARK: - Bodies

    static func fileChange(for request: ConversationRequest, in items: [ConversationItem]) -> ConversationFileChange? {
        guard let itemId = request.itemId, let item = items.last(where: { $0.id == itemId }),
            case .fileChange(let changes) = item.body
        else { return nil }
        return changes.first
    }

    /// Plan steps from the agent's text: one per non-empty line, list markers dropped.
    static func planSteps(_ detail: String) -> [String] {
        detail.split(whereSeparator: \.isNewline).compactMap { raw in
            var line = raw.trimmingCharacters(in: .whitespaces)
            if let match = line.range(of: #"^(\d+[.)]|[-*•])\s+"#, options: .regularExpression) {
                line.removeSubrange(match)
            }
            return line.isEmpty ? nil : line
        }
    }

    // MARK: - Questions

    /// The answers to send, one per question id. Nil until every question has an answer.
    static func answers(
        for questions: [ConversationQuestion], picked: [String: Set<String>], typed: [String: String]
    ) -> [String: [String]]? {
        guard !questions.isEmpty else { return nil }
        var result: [String: [String]] = [:]
        for question in questions {
            let values = answer(for: question, picked: picked[question.id, default: []], typed: typed[question.id, default: ""])
            guard !values.isEmpty else { return nil }
            result[question.id] = values
        }
        return result
    }

    /// One question's answer: chosen labels in the agent's order; typed text replaces a single
    /// choice and joins multiple ones, where the agent takes a custom answer (or offers no
    /// options). Empty until the question is answered.
    static func answer(for question: ConversationQuestion, picked: Set<String>, typed: String) -> [String] {
        let values = question.options.map(\.label).filter { picked.contains($0) }
        let custom = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !custom.isEmpty, question.allowCustom || question.options.isEmpty else { return values }
        return question.multiSelect ? values + [custom] : [custom]
    }

    /// A question card's progress bar per question.
    nonisolated enum Step: Equatable, Sendable { case current, answered, open }

    static func steps(
        for questions: [ConversationQuestion], page: Int, picked: [String: Set<String>], typed: [String: String]
    ) -> [Step] {
        questions.enumerated().map { index, question in
            if index == page { return .current }
            let values = answer(for: question, picked: picked[question.id, default: []], typed: typed[question.id, default: ""])
            return values.isEmpty ? .open : .answered
        }
    }

    /// "2 of 3" on a card with several questions; a single question shows no counter.
    static func counter(page: Int, count: Int) -> String? {
        count > 1 ? "\(page + 1) of \(count)" : nil
    }

    /// A single-choice pick moves on to the next page, except on the last page.
    static func advancesOnPick(_ question: ConversationQuestion, page: Int, count: Int) -> Bool {
        !question.multiSelect && page < count - 1
    }

    /// The option a number key (1–9) picks, or nil for any other key or one past the list.
    static func shortcut(_ key: Character, optionCount: Int) -> Int? {
        guard let digit = key.wholeNumberValue, key.isASCII, (1...9).contains(digit), digit <= optionCount else { return nil }
        return digit - 1
    }

    /// A row's number key ("1"–"9"); rows past the ninth have none.
    static func keyLabel(_ index: Int) -> String? {
        index < 9 ? "\(index + 1)" : nil
    }

    /// A key on a question card: 1–9 picks, Return goes on, Escape goes back. Keys with Command,
    /// Control or Option belong to the app; while "Something else…" has focus only Return counts;
    /// a card that is sending takes none.
    static func keyAction(
        _ key: AgentChatQuestionKey, modified: Bool, typing: Bool, enabled: Bool, canGoOn: Bool, page: Int,
        optionCount: Int
    ) -> AgentChatQuestionKeyAction? {
        guard enabled, !modified else { return nil }
        switch key {
        case .enter: return canGoOn ? .goOn : nil
        case _ where typing: return nil
        case .escape: return page > 0 ? .back : nil
        case .character(let character): return shortcut(character, optionCount: optionCount).map { .pick($0) }
        }
    }

    /// Picking a row: radio rows replace the choice, checkbox rows toggle.
    static func toggle(_ label: String, in question: ConversationQuestion, current: Set<String>) -> Set<String> {
        if question.multiSelect {
            var next = current
            if next.contains(label) { next.remove(label) } else { next.insert(label) }
            return next
        }
        return [label]
    }

    /// The free-text field under a question: a lone unlabelled-choice question uses its own
    /// label as the prompt, others offer "Something else…". A secret question (a password or
    /// key) masks what is typed.
    struct TypedAnswer: Equatable {
        let placeholder: String
        let accessibilityLabel: String
        let masked: Bool

        init(placeholder: String, accessibilityLabel: String, masked: Bool) {
            self.placeholder = placeholder
            self.accessibilityLabel = accessibilityLabel
            self.masked = masked
        }

        init(_ question: ConversationQuestion, label: String?) {
            let ownLabel = question.options.isEmpty ? label : nil
            placeholder = ownLabel ?? "Something else…"
            accessibilityLabel = ownLabel ?? "Something else"
            masked = question.secret
        }
    }
}

/// A key pressed on a question card.
nonisolated enum AgentChatQuestionKey: Equatable, Sendable {
    case character(Character)
    case enter
    case escape
}

/// What a key does on a question card.
nonisolated enum AgentChatQuestionKeyAction: Equatable, Sendable {
    case pick(Int)
    case goOn
    case back
}

/// Which page a question card shows, and a pending move on after a single-choice pick. Times are
/// seconds on any steady clock (the view uses the system uptime).
nonisolated struct AgentChatQuestionPager: Equatable, Sendable {
    /// How long a single-choice pick shows before the next page slides in.
    static let advanceDelay: Duration = .milliseconds(200)
    /// Taps this soon after a pick moved the card on are a double-click's second, not a pick.
    static let settle: TimeInterval = 0.22

    let count: Int
    private(set) var page = 0
    private(set) var forward = true
    /// The page a single-choice pick will move on to once the delay passes.
    private(set) var pending: Int?
    private(set) var advancedAt: TimeInterval = -.infinity

    init(count: Int) { self.count = count }

    /// To another page; any pending move on is dropped.
    mutating func go(to target: Int) {
        pending = nil
        guard (0..<count).contains(target), target != page else { return }
        forward = target > page
        page = target
        advancedAt = -.infinity
    }

    /// A pick: a single-choice question before the last page moves on after the delay.
    mutating func picked(_ question: ConversationQuestion) {
        pending = AgentChatApproval.advancesOnPick(question, page: page, count: count) ? page + 1 : nil
    }

    /// The person carried on (typed, or went elsewhere): stay on this page.
    mutating func cancelAdvance() { pending = nil }

    /// The delay passed: move on, if the move is still pending.
    mutating func advance(at now: TimeInterval) -> Bool {
        guard let target = pending, target == page + 1 else { return false }
        go(to: target)
        advancedAt = now
        return true
    }

    func acceptsTap(at now: TimeInterval) -> Bool { now - advancedAt >= Self.settle }
}

/// One line of an edit approval's preview.
nonisolated struct AgentChatApprovalDiffLine: Equatable, Sendable {
    nonisolated enum Kind: Equatable, Sendable { case added, removed, context }

    let kind: Kind
    /// The new line number for added and context lines, the old one for removed; nil without hunks.
    let number: Int?
    let text: String

    static func lines(for change: ConversationFileChange) -> [AgentChatApprovalDiffLine] {
        guard !change.hunks.isEmpty else { return lines(diff: change.diff) }
        var result: [AgentChatApprovalDiffLine] = []
        for hunk in change.hunks {
            var old = hunk.oldStart, new = hunk.newStart
            for line in hunk.lines {
                let text = String(line.dropFirst())
                switch line.first {
                case "+":
                    result.append(.init(kind: .added, number: new, text: text))
                    new += 1
                case "-":
                    result.append(.init(kind: .removed, number: old, text: text))
                    old += 1
                case " ":
                    result.append(.init(kind: .context, number: new, text: text))
                    old += 1
                    new += 1
                default:
                    continue
                }
            }
        }
        return result
    }

    /// Unified diffs carry line offsets in their hunk headers. Bare edit previews have no numbers.
    static func lines(diff: String) -> [AgentChatApprovalDiffLine] {
        var old: Int?
        var new: Int?
        return diff.split(whereSeparator: \.isNewline).compactMap { line in
            if line.hasPrefix("@@ ") {
                let coordinates = line.split(separator: " ").dropFirst().prefix(2)
                let offsets = coordinates.map { Int($0.dropFirst().prefix { $0 != "," }) }
                old = offsets.first ?? nil
                new = offsets.last ?? nil
                return nil
            }
            if line.hasPrefix("diff --git ") {
                old = nil
                new = nil
                return nil
            }
            if old == nil, new == nil, line.hasPrefix("+++ ") || line.hasPrefix("--- ") { return nil }
            let text = String(line.dropFirst())
            switch line.first {
            case "+":
                defer { new = new.map { $0 + 1 } }
                return .init(kind: .added, number: new, text: text)
            case "-":
                defer { old = old.map { $0 + 1 } }
                return .init(kind: .removed, number: old, text: text)
            case " ":
                defer {
                    old = old.map { $0 + 1 }
                    new = new.map { $0 + 1 }
                }
                return .init(kind: .context, number: new, text: text)
            default: return nil
            }
        }
    }
}

// MARK: - MCP questions

/// An MCP server's question (elicitation): a form from the server's schema, or a page to open
/// (URL mode). Claude sends a page to open as a question and Codex as a tool request; a form is
/// always a question. Nil for every other request, including an agent's own questions.
nonisolated struct AgentChatMcpQuestion: Equatable, Sendable {
    nonisolated enum Kind: Equatable, Sendable { case form, url }

    /// The option IDs Claude and Codex take for a form's Decline and Cancel.
    static let declineOptionId = "decline"
    static let cancelOptionId = "cancel"

    let kind: Kind
    let server: String
    /// The card's name: the server's title, else its message.
    let title: String
    /// The server's message under the title, when it gave a title too.
    let message: String?
    /// The page to open, http(s) only.
    let url: URL?

    init?(_ request: ConversationRequest) {
        guard let server = request.server?.trimmingCharacters(in: .whitespacesAndNewlines), !server.isEmpty else {
            return nil
        }
        let link = request.url.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) } ?? ""
        guard !link.isEmpty || request.kind == "question" else { return nil }
        kind = link.isEmpty ? .form : .url
        self.server = server
        title = request.title
        let detail = request.detail.trimmingCharacters(in: .whitespacesAndNewlines)
        message = detail.isEmpty ? nil : detail
        url = URL(string: link).flatMap { $0.scheme == "https" || $0.scheme == "http" ? $0 : nil }
    }

    /// A field's label: its header, else its question.
    static func fieldLabel(_ question: ConversationQuestion) -> String {
        question.header.isEmpty ? question.question : question.header
    }

    /// "docs.example.com" for the sign-in card.
    static func domain(_ url: URL?) -> String? {
        guard let host = url?.host else { return nil }
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

/// The quiet line a question leaves in the transcript once answered (round 2 decision 11);
/// nil for approvals.
/// The quiet line a question leaves once it stops pending (the daemon's `question` item): "Sent to
/// pagespace · Docs", "Answered · Left", "Declined pagespace’s request", "Signed in to docs".
/// Approvals leave none.
nonisolated enum AgentChatAnsweredLine {
    static func text(_ item: ConversationItem) -> String? {
        guard case .question(_, let reported, let page, let outcome, let answers) = item.body else { return nil }
        let summary = answers.trimmingCharacters(in: .whitespacesAndNewlines)
        func with(_ lead: String, _ detail: String) -> String { detail.isEmpty ? lead : "\(lead) · \(detail)" }
        let server = reported.flatMap { $0.isEmpty ? nil : $0 }
        switch outcome {
        case "declined":
            return server.map { "Declined \($0)’s request" } ?? "Declined the question"
        case "cancelled":
            if page, let server { return "Sign-in cancelled · \(server)" }
            return server.map { "Cancelled \($0)’s request" } ?? "Cancelled the question"
        default:
            if page, let server { return "Signed in to \(server)" }
            return with(server.map { "Sent to \($0)" } ?? "Answered", summary)
        }
    }
}
