import Foundation

// The canonical conversation model for chat agents, matching
// crates/pu-core/src/conversation/mod.rs. Every agent the daemon drives over a
// structured protocol (Claude Code, Codex, any ACP agent) arrives in this shape.

nonisolated enum ConversationItemStatus: String, Sendable {
    case running, completed, failed, cancelled
}

nonisolated struct ConversationFileChange: Decodable, Equatable, Sendable {
    let path: String
    /// `add`, `modify` or `delete`.
    let kind: String
    /// Lines prefixed `+`, `-` or a space.
    let diff: String
}

nonisolated struct ConversationPlanEntry: Decodable, Equatable, Sendable {
    let text: String
    /// `pending`, `in_progress` or `completed`.
    let status: String
}

nonisolated enum ConversationItemBody: Equatable, Sendable {
    case userMessage(text: String)
    case assistantMessage(text: String)
    case reasoning(text: String)
    case command(command: String, output: String, exitCode: Int?)
    case fileChange(changes: [ConversationFileChange])
    case tool(name: String, category: String, title: String, input: String, output: String)
    case plan(entries: [ConversationPlanEntry])
    case notice(level: String, text: String)
    /// An item type this build does not know; shown as nothing.
    case unknown
}

/// One entry in a conversation. The daemon sends items whole; the same `id`
/// replaces the earlier copy.
nonisolated struct ConversationItem: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let turnId: String?
    var status: ConversationItemStatus
    var body: ConversationItemBody

    private enum CodingKeys: String, CodingKey {
        case id, status, type, text, command, output, changes, name, category, title, input, entries, level
        case turnId = "turn_id"
        case exitCode = "exit_code"
    }

    init(id: String, turnId: String?, status: ConversationItemStatus, body: ConversationItemBody) {
        self.id = id
        self.turnId = turnId
        self.status = status
        self.body = body
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        turnId = try c.decodeIfPresent(String.self, forKey: .turnId)
        status = ConversationItemStatus(rawValue: try c.decode(String.self, forKey: .status)) ?? .completed
        func string(_ key: CodingKeys) -> String {
            (try? c.decodeIfPresent(String.self, forKey: key)) ?? ""
        }
        switch try c.decode(String.self, forKey: .type) {
        case "user_message": body = .userMessage(text: string(.text))
        case "assistant_message": body = .assistantMessage(text: string(.text))
        case "reasoning": body = .reasoning(text: string(.text))
        case "command":
            body = .command(
                command: string(.command), output: string(.output),
                exitCode: try? c.decodeIfPresent(Int.self, forKey: .exitCode))
        case "file_change":
            body = .fileChange(changes: (try? c.decode([ConversationFileChange].self, forKey: .changes)) ?? [])
        case "tool":
            body = .tool(
                name: string(.name), category: string(.category), title: string(.title),
                input: string(.input), output: string(.output))
        case "plan":
            body = .plan(entries: (try? c.decode([ConversationPlanEntry].self, forKey: .entries)) ?? [])
        case "notice": body = .notice(level: string(.level), text: string(.text))
        default: body = .unknown
        }
    }
}

nonisolated struct ConversationRequestOption: Decodable, Equatable, Identifiable, Sendable {
    /// The agent's own option ID; sent back unchanged.
    let id: String
    let label: String
    /// `allow_once`, `allow_session`, `allow_always`, `deny`, `cancel` or `other`.
    let kind: String

    var isAllow: Bool { kind.hasPrefix("allow") }
}

nonisolated struct ConversationQuestionOption: Decodable, Equatable, Sendable {
    let label: String
    let description: String

    private enum CodingKeys: String, CodingKey { case label, description }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decode(String.self, forKey: .label)
        description = (try? c.decodeIfPresent(String.self, forKey: .description)) ?? ""
    }
}

nonisolated struct ConversationQuestion: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let header: String
    let question: String
    let options: [ConversationQuestionOption]
    let multiSelect: Bool
    let allowCustom: Bool

    private enum CodingKeys: String, CodingKey {
        case id, header, question, options
        case multiSelect = "multi_select"
        case allowCustom = "allow_custom"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        header = (try? c.decodeIfPresent(String.self, forKey: .header)) ?? ""
        question = try c.decode(String.self, forKey: .question)
        options = (try? c.decodeIfPresent([ConversationQuestionOption].self, forKey: .options)) ?? []
        multiSelect = (try? c.decodeIfPresent(Bool.self, forKey: .multiSelect)) ?? false
        allowCustom = (try? c.decodeIfPresent(Bool.self, forKey: .allowCustom)) ?? false
    }
}

/// Something the agent is waiting on a person for: an approval or a question.
nonisolated struct ConversationRequest: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let turnId: String?
    let itemId: String?
    /// `command`, `file_change`, `tool`, `question` or `plan`.
    let kind: String
    let title: String
    let detail: String
    let options: [ConversationRequestOption]
    let questions: [ConversationQuestion]
    /// `pending`, `resolved` or `cancelled`.
    let status: String

    private enum CodingKeys: String, CodingKey {
        case id, kind, title, detail, options, questions, status
        case turnId = "turn_id"
        case itemId = "item_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        turnId = try c.decodeIfPresent(String.self, forKey: .turnId)
        itemId = try c.decodeIfPresent(String.self, forKey: .itemId)
        kind = try c.decode(String.self, forKey: .kind)
        title = try c.decode(String.self, forKey: .title)
        detail = (try? c.decodeIfPresent(String.self, forKey: .detail)) ?? ""
        options = (try? c.decodeIfPresent([ConversationRequestOption].self, forKey: .options)) ?? []
        questions = (try? c.decodeIfPresent([ConversationQuestion].self, forKey: .questions)) ?? []
        status = try c.decode(String.self, forKey: .status)
    }
}

nonisolated struct ConversationTurn: Decodable, Equatable, Sendable {
    let id: String
    /// `running`, `completed`, `failed` or `interrupted`.
    var status: String
    var error: String?

    private enum CodingKeys: String, CodingKey { case id, status, error }
}

nonisolated struct ConversationThread: Decodable, Equatable, Sendable {
    /// `claude`, `codex` or `acp`.
    let driver: String
    let nativeSessionId: String?
    let model: String?

    private enum CodingKeys: String, CodingKey {
        case driver, model
        case nativeSessionId = "native_session_id"
    }
}

/// What this agent supports. Show only what is true here.
nonisolated struct ConversationCapabilities: Decodable, Equatable, Sendable {
    var streaming = false
    var interrupt = false
    var approvals = false
    var questions = false
    var resume = false

    private enum CodingKeys: String, CodingKey { case streaming, interrupt, approvals, questions, resume }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        streaming = (try? c.decodeIfPresent(Bool.self, forKey: .streaming)) ?? false
        interrupt = (try? c.decodeIfPresent(Bool.self, forKey: .interrupt)) ?? false
        approvals = (try? c.decodeIfPresent(Bool.self, forKey: .approvals)) ?? false
        questions = (try? c.decodeIfPresent(Bool.self, forKey: .questions)) ?? false
        resume = (try? c.decodeIfPresent(Bool.self, forKey: .resume)) ?? false
    }
}

nonisolated struct ConversationSnapshot: Decodable, Equatable, Sendable {
    let agentId: String
    /// Increases by one with every change.
    var revision: Int
    var thread: ConversationThread
    var capabilities: ConversationCapabilities
    var turn: ConversationTurn?
    var items: [ConversationItem]
    var requests: [ConversationRequest]

    private enum CodingKeys: String, CodingKey {
        case revision, thread, capabilities, turn, items, requests
        case agentId = "agent_id"
    }

    var isRunning: Bool { turn?.status == "running" }
}

/// One change to a conversation.
nonisolated enum ConversationEvent: Decodable, Sendable {
    case thread(ConversationThread)
    case turnStarted(turnId: String)
    case turnEnded(turnId: String, status: String, error: String?)
    case item(ConversationItem)
    case textDelta(itemId: String, text: String)
    case request(ConversationRequest)
    case unknown

    private enum CodingKeys: String, CodingKey {
        case type, thread, item, request, status, error, text
        case turnId = "turn_id"
        case itemId = "item_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "thread": self = .thread(try c.decode(ConversationThread.self, forKey: .thread))
        case "turn_started": self = .turnStarted(turnId: try c.decode(String.self, forKey: .turnId))
        case "turn_ended":
            self = .turnEnded(
                turnId: try c.decode(String.self, forKey: .turnId),
                status: try c.decode(String.self, forKey: .status),
                error: try c.decodeIfPresent(String.self, forKey: .error))
        case "item": self = .item(try c.decode(ConversationItem.self, forKey: .item))
        case "text_delta":
            self = .textDelta(
                itemId: try c.decode(String.self, forKey: .itemId), text: try c.decode(String.self, forKey: .text))
        case "request": self = .request(try c.decode(ConversationRequest.self, forKey: .request))
        default: self = .unknown
        }
    }
}

extension ConversationSnapshot {
    /// Apply one event. The same fold as the daemon's reducer
    /// (crates/pu-core/src/conversation/reduce.rs), so a client that applies
    /// every update holds the daemon's state.
    nonisolated mutating func apply(_ event: ConversationEvent) {
        switch event {
        case .thread(let thread):
            self.thread = thread
        case .turnStarted(let turnId):
            turn = ConversationTurn(id: turnId, status: "running", error: nil)
        case .turnEnded(let turnId, let status, let error):
            guard turn?.id == turnId, turn?.status == "running" else { return }
            turn?.status = status
            turn?.error = error
            let closed: ConversationItemStatus = status == "completed" ? .completed : .cancelled
            for index in items.indices where items[index].status == .running {
                items[index].status = closed
            }
            requests.removeAll()
        case .item(let item):
            if let index = items.lastIndex(where: { $0.id == item.id }) {
                items[index] = item
            } else {
                items.append(item)
            }
        case .textDelta(let itemId, let text):
            guard let index = items.lastIndex(where: { $0.id == itemId }) else { return }
            switch items[index].body {
            case .userMessage(let old): items[index].body = .userMessage(text: old + text)
            case .assistantMessage(let old): items[index].body = .assistantMessage(text: old + text)
            case .reasoning(let old): items[index].body = .reasoning(text: old + text)
            case .notice(let level, let old): items[index].body = .notice(level: level, text: old + text)
            case .command(let command, let output, let exitCode):
                items[index].body = .command(command: command, output: output + text, exitCode: exitCode)
            case .tool(let name, let category, let title, let input, let output):
                items[index].body = .tool(
                    name: name, category: category, title: title, input: input, output: output + text)
            case .fileChange, .plan, .unknown:
                break
            }
        case .request(let request):
            requests.removeAll { $0.id == request.id }
            if request.status == "pending" { requests.append(request) }
        case .unknown:
            break
        }
    }
}

/// A person's answer to a `ConversationRequest`.
nonisolated struct ConversationDecision: Encodable, Sendable {
    /// One of the request's option IDs.
    var optionId: String?
    /// Question ID to chosen labels, or typed text.
    var answers: [String: [String]] = [:]
    /// Free text, such as the reason for a denial.
    var text: String?

    private enum CodingKeys: String, CodingKey {
        case answers, text
        case optionId = "option_id"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(optionId, forKey: .optionId)
        if !answers.isEmpty { try c.encode(answers, forKey: .answers) }
        try c.encodeIfPresent(text, forKey: .text)
    }
}
