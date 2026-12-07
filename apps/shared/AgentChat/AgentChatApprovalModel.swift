import Foundation
import Observation

// Approval, question and plan cards as pure values (CHAT-3.4): which card a request is, its
// title, and its buttons labelled from the agent's option kinds.

nonisolated struct AgentChatApproval: Equatable, Sendable {
    nonisolated enum Role: Equatable, Sendable {
        /// The one filled, accent button.
        case primary
        /// An outlined button.
        case secondary
        /// "Deny" (or "Keep planning"): always present, plain.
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

    init(request: ConversationRequest, items: [ConversationItem] = []) {
        if let mcp = AgentChatMcpQuestion(request) {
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
            return
        }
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
        buttons = Self.buttons(for: request.options, kind: request.kind)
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

    /// The answers to send: chosen labels in the agent's order; typed text replaces a single
    /// choice and joins multiple ones. Nil until every question has an answer.
    static func answers(
        for questions: [ConversationQuestion], picked: [String: Set<String>], typed: [String: String]
    ) -> [String: [String]]? {
        guard !questions.isEmpty else { return nil }
        var result: [String: [String]] = [:]
        for question in questions {
            let chosen = picked[question.id, default: []]
            var values = question.options.map(\.label).filter { chosen.contains($0) }
            let custom = typed[question.id, default: ""].trimmingCharacters(in: .whitespacesAndNewlines)
            if !custom.isEmpty, question.allowCustom || question.options.isEmpty {
                values = question.multiSelect ? values + [custom] : [custom]
            }
            guard !values.isEmpty else { return nil }
            result[question.id] = values
        }
        return result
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
nonisolated enum AgentChatAnsweredLine {
    static func text(request: ConversationRequest, decision: ConversationDecision) -> String? {
        let mcp = AgentChatMcpQuestion(request)
        guard request.kind == "question" || mcp != nil else { return nil }
        if let mcp {
            switch decision.optionId {
            case AgentChatMcpQuestion.declineOptionId: return "Declined \(mcp.server)’s request"
            case AgentChatMcpQuestion.cancelOptionId:
                return mcp.kind == .url ? "Sign-in cancelled · \(mcp.server)" : "Cancelled \(mcp.server)’s request"
            default:
                if mcp.kind == .url { return "Signed in to \(mcp.server)" }
            }
        }
        let questionOrder = request.questions.map(\.id)
        let keys = decision.answers.keys.sorted { a, b in
            (questionOrder.firstIndex(of: a) ?? .max, a) < (questionOrder.firstIndex(of: b) ?? .max, b)
        }
        let answers = keys.flatMap { decision.answers[$0] ?? [] }
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
            .joined(separator: ", ")
        let lead = mcp.map { "Sent to \($0.server)" } ?? "Answered"
        return answers.isEmpty ? lead : "\(lead) · \(answers)"
    }
}

/// The quiet lines answered questions leave, each after the transcript entry that was newest when
/// it was answered. A line shows once its request is no longer pending, so an answer that never
/// reached the agent leaves none. Kept for the app's lifetime; the daemon keeps no such line.
@MainActor @Observable
final class AgentChatAnsweredLines {
    static let shared = AgentChatAnsweredLines()

    private struct Line {
        let requestId: String
        let anchor: String
        let text: String
    }

    private var entries: [Line] = []

    func record(requestId: String, anchor: String, text: String) {
        entries.removeAll { $0.requestId == requestId }
        entries.append(Line(requestId: requestId, anchor: anchor, text: text))
    }

    func lines(after anchor: String, pending: Set<String>) -> [String] {
        entries.filter { $0.anchor == anchor && !pending.contains($0.requestId) }.map(\.text)
    }
}
