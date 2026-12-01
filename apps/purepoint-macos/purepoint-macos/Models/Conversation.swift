import Foundation

// A past session found in an agent's own history (Claude, Codex, OpenCode),
// listed in the conversation sidebar.

enum AgentSource: String, Sendable {
    case claude, codex, opencode
}

nonisolated struct Conversation: Identifiable, Hashable, Sendable {
    let sessionId: String
    let agentSource: AgentSource
    let title: String
    let previewSnippets: [String]
    let projectPath: String?
    let purePointProjectRoot: String?
    let gitBranch: String?
    let transcriptPath: String?
    let createdAt: Date?
    let modifiedAt: Date
    let messageCount: Int?

    var id: String { "\(agentSource.rawValue):\(sessionId)" }

    var projectName: String {
        let referencePath = purePointProjectRoot ?? projectPath ?? NSHomeDirectory()
        return URL(fileURLWithPath: referencePath).lastPathComponent
    }

    var workspaceName: String {
        guard let projectPath else { return "~" }
        return URL(fileURLWithPath: projectPath).lastPathComponent
    }

    func withSnippets(_ snippets: [String]) -> Conversation {
        Conversation(
            sessionId: sessionId,
            agentSource: agentSource,
            title: title,
            previewSnippets: snippets,
            projectPath: projectPath,
            purePointProjectRoot: purePointProjectRoot,
            gitBranch: gitBranch,
            transcriptPath: transcriptPath,
            createdAt: createdAt,
            modifiedAt: modifiedAt,
            messageCount: messageCount
        )
    }
}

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
    /// False from the moment a message is submitted until the agent shows it
    /// has taken it. Until then the turn is starting, not working.
    var acknowledged = true
    /// Why a failed turn failed: `usage_limit`, `auth` or `other`.
    var failure: String?
    /// When a usage limit resets, if the agent said.
    var retryAtMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case id, status, error, acknowledged, failure
        case retryAtMs = "retry_at_ms"
    }

    init(
        id: String, status: String, error: String? = nil, acknowledged: Bool = true, failure: String? = nil,
        retryAtMs: Int64? = nil
    ) {
        self.id = id
        self.status = status
        self.error = error
        self.acknowledged = acknowledged
        self.failure = failure
        self.retryAtMs = retryAtMs
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        status = try c.decode(String.self, forKey: .status)
        error = try c.decodeIfPresent(String.self, forKey: .error)
        acknowledged = (try? c.decodeIfPresent(Bool.self, forKey: .acknowledged)) ?? true
        failure = try? c.decodeIfPresent(String.self, forKey: .failure)
        retryAtMs = try? c.decodeIfPresent(Int64.self, forKey: .retryAtMs)
    }

    /// Sent, and the agent has not shown it took the message yet.
    var isStarting: Bool { status == "running" && !acknowledged }

    /// What to tell the person about a failed turn, in words that say what to
    /// do next. Nil when the turn did not fail.
    func failureText(agentName: String, now: Date = Date()) -> String? {
        guard status == "failed" else { return nil }
        let detail = error ?? "The turn failed."
        switch failure {
        case "usage_limit":
            guard let retryAtMs, Double(retryAtMs) / 1000 > now.timeIntervalSince1970 else {
                return "\(agentName) has reached its usage limit. \(detail)"
            }
            let when = Date(timeIntervalSince1970: Double(retryAtMs) / 1000)
                .formatted(.dateTime.weekday(.abbreviated).hour().minute())
            return "\(agentName) has reached its usage limit. It resets \(when). \(detail)"
        case "auth":
            return "\(agentName) is not signed in. Sign in from a terminal, then send the message again. \(detail)"
        default:
            return detail
        }
    }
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
    /// Older items not in `items`: the daemon was asked for only the newest.
    var omittedItems: Int

    private enum CodingKeys: String, CodingKey {
        case revision, thread, capabilities, turn, items, requests
        case agentId = "agent_id"
        case omittedItems = "omitted_items"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        agentId = try c.decode(String.self, forKey: .agentId)
        revision = try c.decode(Int.self, forKey: .revision)
        thread = try c.decode(ConversationThread.self, forKey: .thread)
        capabilities = try c.decode(ConversationCapabilities.self, forKey: .capabilities)
        turn = try c.decodeIfPresent(ConversationTurn.self, forKey: .turn)
        items = try c.decode([ConversationItem].self, forKey: .items)
        requests = try c.decode([ConversationRequest].self, forKey: .requests)
        omittedItems = (try? c.decodeIfPresent(Int.self, forKey: .omittedItems)) ?? 0
    }

    var isRunning: Bool { turn?.status == "running" }
    var isStarting: Bool { turn?.isStarting ?? false }
}

/// One change to a conversation.
nonisolated enum ConversationEvent: Decodable, Sendable {
    case thread(ConversationThread)
    case turnStarted(turnId: String)
    case turnAcknowledged(turnId: String)
    case turnEnded(turnId: String, status: String, error: String?, failure: String?, retryAtMs: Int64?)
    case capabilities(ConversationCapabilities)
    case item(ConversationItem)
    case textDelta(itemId: String, text: String)
    case request(ConversationRequest)
    case unknown

    private enum CodingKeys: String, CodingKey {
        case type, thread, item, request, status, error, text, failure, capabilities
        case turnId = "turn_id"
        case itemId = "item_id"
        case retryAtMs = "retry_at_ms"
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
                error: try c.decodeIfPresent(String.self, forKey: .error),
                failure: try? c.decodeIfPresent(String.self, forKey: .failure),
                retryAtMs: try? c.decodeIfPresent(Int64.self, forKey: .retryAtMs))
        case "turn_acknowledged":
            self = .turnAcknowledged(turnId: try c.decode(String.self, forKey: .turnId))
        case "capabilities":
            self = .capabilities(try c.decode(ConversationCapabilities.self, forKey: .capabilities))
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
            if turn?.id == turnId, turn?.status == "running" { return }
            turn = ConversationTurn(id: turnId, status: "running", acknowledged: false)
        case .turnAcknowledged(let turnId):
            guard turn?.id == turnId, turn?.status == "running" else { return }
            turn?.acknowledged = true
        case .capabilities(let capabilities):
            self.capabilities = capabilities
        case .turnEnded(let turnId, let status, let error, let failure, let retryAtMs):
            guard turn?.id == turnId, turn?.status == "running" else { return }
            turn?.status = status
            turn?.error = error
            turn?.failure = failure
            turn?.retryAtMs = retryAtMs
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
            let index = requests.firstIndex { $0.id == request.id }
            switch (index, request.status == "pending") {
            case (let index?, true): requests[index] = request
            case (nil, true): requests.append(request)
            case (let index?, false): requests.remove(at: index)
            case (nil, false): break
            }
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

/// What a quick, passive look at one agent's program found (`agent_health`).
nonisolated struct AgentHealth: Decodable, Equatable, Identifiable, Sendable {
    /// The agent's key in the config.
    let agent: String
    let installed: Bool
    let version: String?
    /// Nil when the agent offers no quick way to tell.
    let signedIn: Bool?
    /// `supported`, `unsupported`, `unknown` or `none`.
    let chat: String
    /// The version chats were tested with, when the installed one is older.
    let testedVersion: String?

    var id: String { agent }

    private enum CodingKeys: String, CodingKey {
        case agent, installed, version, chat
        case signedIn = "signed_in"
        case testedVersion = "tested_version"
    }

    init(
        agent: String, installed: Bool, version: String? = nil, signedIn: Bool? = nil, chat: String,
        testedVersion: String? = nil
    ) {
        self.agent = agent
        self.installed = installed
        self.version = version
        self.signedIn = signedIn
        self.chat = chat
        self.testedVersion = testedVersion
    }

    /// One line on whether this agent can be used as a chat on this machine.
    var summary: String {
        guard installed else { return "Not installed" }
        var parts = [version.map { "Version \($0)" } ?? "Installed"]
        if signedIn == true { parts.append("signed in") }
        if signedIn == false { parts.append("not signed in") }
        switch chat {
        case "supported": parts.append("opens as a chat")
        case "unsupported": parts.append("too old to open as a chat, so it opens in a terminal")
        case "unknown": parts.append("chat support not checked")
        default: parts.append("opens in a terminal")
        }
        if chat == "supported", let testedVersion {
            parts.append("older than \(testedVersion), the version chats were tested with")
        }
        return parts.joined(separator: " · ")
    }
}
