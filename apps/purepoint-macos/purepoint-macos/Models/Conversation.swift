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
        return (referencePath as NSString).lastPathComponent
    }

    var workspaceName: String {
        guard let projectPath else { return "~" }
        return (projectPath as NSString).lastPathComponent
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
    /// The same change with line numbers, when the agent gave them.
    var hunks: [ConversationHunk] = []
    /// What the agent's language servers reported for the file after the change.
    var diagnostics: [ConversationDiagnostic] = []

    private enum CodingKeys: String, CodingKey { case path, kind, diff, hunks, diagnostics }

    init(
        path: String, kind: String, diff: String, hunks: [ConversationHunk] = [],
        diagnostics: [ConversationDiagnostic] = []
    ) {
        self.path = path
        self.kind = kind
        self.diff = diff
        self.hunks = hunks
        self.diagnostics = diagnostics
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decode(String.self, forKey: .path)
        kind = try c.decode(String.self, forKey: .kind)
        diff = try c.decode(String.self, forKey: .diff)
        hunks = (try? c.decodeIfPresent([ConversationHunk].self, forKey: .hunks)) ?? []
        diagnostics = (try? c.decodeIfPresent([ConversationDiagnostic].self, forKey: .diagnostics)) ?? []
    }
}

/// One problem a language server found in a file. Lines and columns start at 1.
nonisolated struct ConversationDiagnostic: Decodable, Equatable, Sendable {
    /// `error`, `warning`, `info` or `hint`.
    let severity: String
    let message: String
    var line: Int?
    var column: Int?
    var source: String?
}

/// One contiguous part of a file change, as a `@@ -oldStart,oldLines
/// +newStart,newLines @@` header says. Lines are prefixed `+`, `-` or a
/// space; line numbers start at 1.
nonisolated struct ConversationHunk: Decodable, Equatable, Sendable {
    let oldStart: Int
    let oldLines: Int
    let newStart: Int
    let newLines: Int
    let lines: [String]

    private enum CodingKeys: String, CodingKey {
        case lines
        case oldStart = "old_start"
        case oldLines = "old_lines"
        case newStart = "new_start"
        case newLines = "new_lines"
    }
}

/// One page a web search found.
nonisolated struct ConversationWebResult: Decodable, Equatable, Sendable {
    let title: String
    let url: String
    /// A short excerpt of the page, when the agent gave one.
    var snippet: String? = nil
}

/// Live progress of a subagent while it works.
nonisolated struct ConversationSubagentProgress: Decodable, Equatable, Sendable {
    var tokens: Int64?
    var toolUses: Int?
    var lastTool: String?
    var summary: String?

    private enum CodingKeys: String, CodingKey {
        case tokens, summary
        case toolUses = "tool_uses"
        case lastTool = "last_tool"
    }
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
    case webSearch(query: String, results: [ConversationWebResult])
    /// The agent summarized the conversation so far to free its context; `stats` says what started
    /// it and what it freed, when the agent reports it.
    case compaction(summary: String?, stats: ConversationCompactionStats? = nil)
    /// Work handed to another agent; its items name this one as their parent.
    /// Live progress and duration are on the item (`subagentProgress`, `durationMs`).
    case subagent(title: String, agent: String?)
    /// A hook the agent ran around one of its events. `outcome` is
    /// `success`, `error`, `cancelled` or `other`.
    case hook(event: String, name: String, output: String, exitCode: Int?, outcome: String?)
    /// A tool call the agent's permission rules refused without asking.
    case permissionDenied(tool: String, reason: String?, inputSummary: String?)
    /// Every file the turn changed so far; replaced as the turn goes on.
    case turnDiff(changes: [ConversationFileChange])
    /// An image the agent generated; its bytes come from `conversation_attachment_read` at index 0.
    case generatedImage(path: String?, prompt: String?, revisedPrompt: String?)
    /// A plan the agent proposes; approving it is the `implement_plan` action.
    case planProposal(text: String)
    /// How a question (an MCP form, or a page to open when `page`) ended,
    /// left in the transcript once it stopped pending. `outcome` is
    /// `answered`, `declined` or `cancelled`; `summary` is the answers,
    /// comma-separated, or empty. The item's ID is `question:` + the request's.
    case question(title: String, server: String?, page: Bool, outcome: String, summary: String)
    /// An item type this build does not know; shown as nothing.
    case unknown
}

/// One entry in a conversation. The daemon sends items whole; the same `id`
/// replaces the earlier copy.
nonisolated struct ConversationSender: Decodable, Equatable, Sendable {
    let source: String
    let id: String?
    let name: String?
    let worktreeId: String?
    /// The mesh member a `mesh_peer` message came from, filled by the receiving daemon from the
    /// caller's verified identity (P3 ruling 11). Absent on a message from this computer.
    var machine: String? = nil

    private enum CodingKeys: String, CodingKey {
        case source, id, name, machine
        case worktreeId = "worktree_id"
    }

    init(source: String, id: String? = nil, name: String? = nil, worktreeId: String? = nil, machine: String? = nil) {
        self.source = source
        self.id = id
        self.name = name
        self.worktreeId = worktreeId
        self.machine = machine
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        source = try c.decode(String.self, forKey: .source)
        id = try? c.decodeIfPresent(String.self, forKey: .id)
        name = try? c.decodeIfPresent(String.self, forKey: .name)
        worktreeId = try? c.decodeIfPresent(String.self, forKey: .worktreeId)
        machine = try? c.decodeIfPresent(String.self, forKey: .machine)
    }

    var label: String? { label(meshMemberNames: [:]) }

    /// A user message's caption, nil for the user's own. A message from another mesh computer
    /// reads "from <computer>": its roster name when known, else the member ID its daemon
    /// verified; the caller's claimed id and name are not shown (docs/reference/fixtures/sender-labels).
    func label(meshMemberNames: [String: String]) -> String? {
        switch source {
        case "mesh_peer":
            guard let machine, !machine.isEmpty else { return "from another computer" }
            let name = meshMemberNames[machine] ?? ""
            return "from " + (name.isEmpty ? machine : name)
        case "managed_agent": return name ?? id
        case "unresolved_agent": return "Unresolved agent"
        case "cli": return "CLI"
        case "trigger": return "Trigger"
        default: return nil
        }
    }
}

nonisolated struct ConversationDelivery: Decodable, Equatable, Sendable {
    let requestId: String
    let messageId: String
    let turnId: String?
    let acceptedTurnId: String?
    let steerOutcome: String?
    let nativeInboxAccepted: Bool?
    let state: String
    let error: String?
    let stopReason: String?

    private enum CodingKeys: String, CodingKey {
        case state, error
        case requestId = "request_id"
        case messageId = "message_id"
        case turnId = "turn_id"
        case acceptedTurnId = "accepted_turn_id"
        case steerOutcome = "steer_outcome"
        case nativeInboxAccepted = "native_inbox_accepted"
        case stopReason = "stop_reason"
    }

    var effectiveTurnId: String? { acceptedTurnId ?? turnId }

    var steeringLabel: String? {
        if nativeInboxAccepted == true { return "Accepted by native inbox" }
        switch steerOutcome {
        case "pending": return "Awaiting steering acknowledgement"
        case "interrupted_and_sent_next": return "Interrupted and sent next"
        case "queued_for_next_turn": return "Queued for next turn"
        case "uncertain": return "Steering outcome uncertain"
        default: return nil
        }
    }

    func steeringStatus(in snapshot: ConversationSnapshot?) -> String? {
        let latest = snapshot?.deliveries[requestId] ?? self
        if latest.steerOutcome == "pending", steerOutcome != "pending" {
            return steeringLabel ?? label
        }
        return latest.steeringLabel ?? latest.label
    }

    var label: String? {
        if stopReason == "max_tokens" { return "Token limit reached" }
        if stopReason == "max_turn_requests" { return "Request limit reached" }
        switch state {
        case "starting": return "Awaiting agent acceptance"
        case "uncertain": return "Delivery or outcome uncertain"
        case "failed": return "Turn failed"
        case "interrupted": return "Turn stopped"
        case "withdrawn": return "Withdrawn"
        default: return steeringLabel
        }
    }
}

nonisolated struct ConversationItem: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let turnId: String?
    var status: ConversationItemStatus
    /// The subagent item this one was done under, if any.
    var parentItemId: String?
    /// When the item was first seen (milliseconds since 1970).
    var startedAtMs: Int64?
    /// When it stopped running.
    var endedAtMs: Int64?
    var body: ConversationItemBody
    var attachments: [ConversationAttachment]
    var mentions: [ConversationMention]
    var sender: ConversationSender?
    /// A reasoning item holds the agent's summary of its reasoning, not the raw text.
    var reasoningSummary = false
    /// The rewind option IDs that can rewind to this user message.
    var rewind: [String] = []
    /// What this user message asked to have reviewed (Codex `/review`); its
    /// turn is that review. `nil` for an ordinary message.
    var review: ConversationReviewTarget?
    /// A subagent's live progress.
    var subagentProgress: ConversationSubagentProgress?
    /// How long a subagent ran, when the agent said.
    var durationMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case id, status, type, text, command, output, changes, name, category, title, input, entries, level
        case query, results, summary, agent, attachments, mentions, sender, rewind, progress, event, outcome
        case tool, reason, path, prompt, server, page, review, stats
        case turnId = "turn_id"
        case exitCode = "exit_code"
        case parentItemId = "parent_item_id"
        case startedAtMs = "started_at_ms"
        case endedAtMs = "ended_at_ms"
        case durationMs = "duration_ms"
        case inputSummary = "input_summary"
        case revisedPrompt = "revised_prompt"
    }

    init(
        id: String, turnId: String?, status: ConversationItemStatus, parentItemId: String? = nil,
        startedAtMs: Int64? = nil, endedAtMs: Int64? = nil, body: ConversationItemBody,
        attachments: [ConversationAttachment] = [], mentions: [ConversationMention] = [], sender: ConversationSender? = nil
    ) {
        self.id = id
        self.turnId = turnId
        self.status = status
        self.parentItemId = parentItemId
        self.startedAtMs = startedAtMs
        self.endedAtMs = endedAtMs
        self.body = body
        self.attachments = attachments
        self.mentions = mentions
        self.sender = sender
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        turnId = try c.decodeIfPresent(String.self, forKey: .turnId)
        status = ConversationItemStatus(rawValue: try c.decode(String.self, forKey: .status)) ?? .completed
        parentItemId = try? c.decodeIfPresent(String.self, forKey: .parentItemId)
        startedAtMs = try? c.decodeIfPresent(Int64.self, forKey: .startedAtMs)
        endedAtMs = try? c.decodeIfPresent(Int64.self, forKey: .endedAtMs)
        attachments = (try? c.decode([ConversationAttachment].self, forKey: .attachments)) ?? []
        mentions = (try? c.decode([ConversationMention].self, forKey: .mentions)) ?? []
        sender = try? c.decodeIfPresent(ConversationSender.self, forKey: .sender)
        func string(_ key: CodingKeys) -> String {
            (try? c.decodeIfPresent(String.self, forKey: key)) ?? ""
        }
        switch try c.decode(String.self, forKey: .type) {
        case "user_message":
            body = .userMessage(text: string(.text))
            rewind = (try? c.decodeIfPresent([String].self, forKey: .rewind)) ?? []
            review = try? c.decodeIfPresent(ConversationReviewTarget.self, forKey: .review)
        case "assistant_message": body = .assistantMessage(text: string(.text))
        case "reasoning":
            body = .reasoning(text: string(.text))
            reasoningSummary = (try? c.decodeIfPresent(Bool.self, forKey: .summary)) ?? false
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
        case "web_search":
            body = .webSearch(
                query: string(.query),
                results: (try? c.decodeIfPresent([ConversationWebResult].self, forKey: .results)) ?? [])
        case "compaction":
            body = .compaction(
                summary: try? c.decodeIfPresent(String.self, forKey: .summary),
                stats: try? c.decodeIfPresent(ConversationCompactionStats.self, forKey: .stats))
        case "subagent":
            body = .subagent(title: string(.title), agent: try? c.decodeIfPresent(String.self, forKey: .agent))
            subagentProgress = try? c.decodeIfPresent(ConversationSubagentProgress.self, forKey: .progress)
            durationMs = try? c.decodeIfPresent(Int64.self, forKey: .durationMs)
        case "hook":
            body = .hook(
                event: string(.event), name: string(.name), output: string(.output),
                exitCode: try? c.decodeIfPresent(Int.self, forKey: .exitCode),
                outcome: try? c.decodeIfPresent(String.self, forKey: .outcome))
        case "permission_denied":
            body = .permissionDenied(
                tool: string(.tool), reason: try? c.decodeIfPresent(String.self, forKey: .reason),
                inputSummary: try? c.decodeIfPresent(String.self, forKey: .inputSummary))
        case "turn_diff":
            body = .turnDiff(changes: (try? c.decode([ConversationFileChange].self, forKey: .changes)) ?? [])
        case "generated_image":
            body = .generatedImage(
                path: try? c.decodeIfPresent(String.self, forKey: .path),
                prompt: try? c.decodeIfPresent(String.self, forKey: .prompt),
                revisedPrompt: try? c.decodeIfPresent(String.self, forKey: .revisedPrompt))
        case "plan_proposal": body = .planProposal(text: string(.text))
        case "question":
            body = .question(
                title: string(.title), server: try? c.decodeIfPresent(String.self, forKey: .server),
                page: (try? c.decodeIfPresent(Bool.self, forKey: .page)) ?? false,
                outcome: string(.outcome), summary: string(.summary))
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
    /// The answer is a secret (a password or key): mask the input.
    let secret: Bool

    private enum CodingKeys: String, CodingKey {
        case id, header, question, options, secret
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
        secret = (try? c.decodeIfPresent(Bool.self, forKey: .secret)) ?? false
    }
}

/// Something the agent is waiting on a person for: an approval or a question.
nonisolated struct ConversationRequest: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let turnId: String?
    let itemId: String?
    /// `command`, `file_change`, `tool`, `question` or `plan`.
    let kind: String
    /// What is asked, such as "Run a command".
    let title: String
    let detail: String
    /// Why the agent asks, when it says: Claude's reason (a safety check says
    /// so) or Codex's. Show it with the title; never parse it out of the title.
    var reason: String?
    let options: [ConversationRequestOption]
    let questions: [ConversationQuestion]
    /// `pending`, `resolved` or `cancelled`.
    let status: String
    /// The MCP server asking, for an MCP elicitation.
    var server: String?
    /// A page to open to answer (an MCP URL elicitation).
    var url: String?

    private enum CodingKeys: String, CodingKey {
        case id, kind, title, detail, reason, options, questions, status, server, url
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
        reason = try? c.decodeIfPresent(String.self, forKey: .reason)
        options = (try? c.decodeIfPresent([ConversationRequestOption].self, forKey: .options)) ?? []
        questions = (try? c.decodeIfPresent([ConversationQuestion].self, forKey: .questions)) ?? []
        status = try c.decode(String.self, forKey: .status)
        server = try? c.decodeIfPresent(String.self, forKey: .server)
        url = try? c.decodeIfPresent(String.self, forKey: .url)
    }
}

nonisolated struct ConversationTurn: Decodable, Equatable, Sendable {
    let id: String
    /// `running`, `completed`, `failed` or `interrupted`.
    var status: String
    var error: String?
    var stopReason: String?
    /// False from the moment a message is submitted until the agent shows it
    /// has taken it. Until then the turn is starting, not working.
    var acknowledged = true
    /// Why a failed turn failed: `usage_limit`, `auth` or `other`.
    var failure: String?
    /// When a usage limit resets, if the agent said.
    var retryAtMs: Int64?
    /// When the turn started (milliseconds since 1970).
    var startedAtMs: Int64 = 0
    /// When it ended.
    var endedAtMs: Int64?
    /// What the turn used, when the agent said at its end.
    var usage: ConversationUsage?

    private enum CodingKeys: String, CodingKey {
        case id, status, error, acknowledged, failure, usage
        case stopReason = "stop_reason"
        case retryAtMs = "retry_at_ms"
        case startedAtMs = "started_at_ms"
        case endedAtMs = "ended_at_ms"
    }

    init(
        id: String, status: String, error: String? = nil, acknowledged: Bool = true, failure: String? = nil,
        retryAtMs: Int64? = nil, startedAtMs: Int64 = 0, endedAtMs: Int64? = nil, usage: ConversationUsage? = nil, stopReason: String? = nil
    ) {
        self.id = id
        self.status = status
        self.error = error
        self.stopReason = stopReason
        self.acknowledged = acknowledged
        self.failure = failure
        self.retryAtMs = retryAtMs
        self.startedAtMs = startedAtMs
        self.endedAtMs = endedAtMs
        self.usage = usage
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        status = try c.decode(String.self, forKey: .status)
        error = try c.decodeIfPresent(String.self, forKey: .error)
        stopReason = try c.decodeIfPresent(String.self, forKey: .stopReason)
        acknowledged = (try? c.decodeIfPresent(Bool.self, forKey: .acknowledged)) ?? true
        failure = try? c.decodeIfPresent(String.self, forKey: .failure)
        retryAtMs = try? c.decodeIfPresent(Int64.self, forKey: .retryAtMs)
        startedAtMs = (try? c.decodeIfPresent(Int64.self, forKey: .startedAtMs)) ?? 0
        endedAtMs = try? c.decodeIfPresent(Int64.self, forKey: .endedAtMs)
        usage = try? c.decodeIfPresent(ConversationUsage.self, forKey: .usage)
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
    /// The agent program's version, as it reports it.
    let agentVersion: String?

    private enum CodingKeys: String, CodingKey {
        case driver, model
        case nativeSessionId = "native_session_id"
        case agentVersion = "agent_version"
    }
}

/// What this agent supports. Show only what is true here.
nonisolated struct ConversationCapabilities: Decodable, Equatable, Sendable {
    var streaming = false
    var interrupt = false
    var approvals = false
    var questions = false
    var resume = false
    /// The model can be changed during the session.
    var setModel = false
    /// The mode (such as the permission mode) can be changed during the session.
    var setMode = false
    /// The reasoning effort can be changed during the session.
    var setEffort = false
    /// Images can be sent with a message.
    var attachments = false
    /// A queued message can be sent into the running turn.
    var steer = false
    var nativeFollowUp = false
    /// The conversation can be compacted on request.
    var compact = false
    /// The agent reports what the session cost.
    var cost = false
    // Action families for `conversation_action`.
    var listSessions = false
    var fork = false
    var rewind = false
    var redo = false
    var backgroundTasks = false
    var contextBreakdown = false
    var mcpActions = false
    var reviewTargets = false
    var implementPlan = false
    var share = false
    var rename = false
    var stats = false
    var savedPermissions = false

    private enum CodingKeys: String, CodingKey {
        case streaming, interrupt, approvals, questions, resume, attachments, steer, compact, cost
        case fork, rewind, redo, share, rename, stats
        case nativeFollowUp = "native_follow_up"
        case setModel = "set_model"
        case setMode = "set_mode"
        case setEffort = "set_effort"
        case listSessions = "list_sessions"
        case backgroundTasks = "background_tasks"
        case contextBreakdown = "context_breakdown"
        case mcpActions = "mcp_actions"
        case reviewTargets = "review_targets"
        case implementPlan = "implement_plan"
        case savedPermissions = "saved_permissions"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func flag(_ key: CodingKeys) -> Bool { (try? c.decodeIfPresent(Bool.self, forKey: key)) ?? false }
        streaming = flag(.streaming)
        interrupt = flag(.interrupt)
        approvals = flag(.approvals)
        questions = flag(.questions)
        resume = flag(.resume)
        setModel = flag(.setModel)
        setMode = flag(.setMode)
        setEffort = flag(.setEffort)
        attachments = flag(.attachments)
        steer = flag(.steer)
        nativeFollowUp = flag(.nativeFollowUp)
        compact = flag(.compact)
        cost = flag(.cost)
        listSessions = flag(.listSessions)
        fork = flag(.fork)
        rewind = flag(.rewind)
        redo = flag(.redo)
        backgroundTasks = flag(.backgroundTasks)
        contextBreakdown = flag(.contextBreakdown)
        mcpActions = flag(.mcpActions)
        reviewTargets = flag(.reviewTargets)
        implementPlan = flag(.implementPlan)
        share = flag(.share)
        rename = flag(.rename)
        stats = flag(.stats)
        savedPermissions = flag(.savedPermissions)
    }
}

/// Something the person can invoke with `/`.
nonisolated struct ConversationCommand: Decodable, Equatable, Sendable {
    /// Without the leading `/`.
    let name: String
    let description: String
    /// What to type after the name, e.g. `<file>`.
    let argumentHint: String?
    /// `command`, `skill` or `agent`.
    let kind: String

    private enum CodingKeys: String, CodingKey {
        case name, description, kind
        case argumentHint = "argument_hint"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        description = (try? c.decodeIfPresent(String.self, forKey: .description)) ?? ""
        argumentHint = try? c.decodeIfPresent(String.self, forKey: .argumentHint)
        kind = (try? c.decodeIfPresent(String.self, forKey: .kind)) ?? "command"
    }
}

/// A model or mode the agent offers. `id` is what a change sends.
nonisolated struct ConversationOption: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let label: String
    let description: String?
}

/// Tokens one span of work used.
nonisolated struct ConversationTokenCounts: Decodable, Equatable, Sendable {
    var inputTokens = 0
    var outputTokens = 0
    var cacheReadTokens = 0
    var cacheWriteTokens = 0
    /// Output spent on reasoning, when the agent counts it apart.
    var reasoningTokens = 0

    private enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cacheReadTokens = "cache_read_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case reasoningTokens = "reasoning_tokens"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func count(_ key: CodingKeys) -> Int { (try? c.decodeIfPresent(Int.self, forKey: key)) ?? 0 }
        inputTokens = count(.inputTokens)
        outputTokens = count(.outputTokens)
        cacheReadTokens = count(.cacheReadTokens)
        cacheWriteTokens = count(.cacheWriteTokens)
        reasoningTokens = count(.reasoningTokens)
    }
}

/// An amount of money in the agent's own currency, such as `USD`.
nonisolated struct ConversationCost: Decodable, Equatable, Sendable {
    let amount: Double
    let currency: String
}

/// Tokens used, how full the context is, and what it cost.
nonisolated struct ConversationUsage: Decodable, Equatable, Sendable {
    /// Everything so far in the session.
    var total: ConversationTokenCounts?
    /// The most recent model call or turn.
    var last: ConversationTokenCounts?
    /// Tokens now in the context.
    var contextUsed: Int { reportedContextUsed ?? 0 }
    var reportedContextUsed: Int?
    /// The context's size, when the agent says.
    var contextWindow: Int?
    /// The tokens in the context at which the agent compacts by itself, only when the agent says
    /// (Claude); never estimated.
    var compactAt: Int?
    /// What the session has cost so far, only when the agent reports cost.
    var cost: ConversationCost?

    private enum CodingKeys: String, CodingKey {
        case total, last, cost
        case contextUsed = "context_used"
        case contextWindow = "context_window"
        case compactAt = "compact_at"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        total = try? c.decodeIfPresent(ConversationTokenCounts.self, forKey: .total)
        last = try? c.decodeIfPresent(ConversationTokenCounts.self, forKey: .last)
        reportedContextUsed = try? c.decodeIfPresent(Int.self, forKey: .contextUsed)
        contextWindow = try? c.decodeIfPresent(Int.self, forKey: .contextWindow)
        compactAt = try? c.decodeIfPresent(Int.self, forKey: .compactAt)
        cost = try? c.decodeIfPresent(ConversationCost.self, forKey: .cost)
    }
}

/// One compaction's facts, as far as the agent reports them (Claude `compact_metadata`).
nonisolated struct ConversationCompactionStats: Decodable, Equatable, Sendable {
    /// `auto` (the agent compacted by itself) or `manual` (someone asked).
    var trigger: String?
    var tokensBefore: Int?
    var tokensAfter: Int?
    var durationMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case trigger
        case tokensBefore = "tokens_before"
        case tokensAfter = "tokens_after"
        case durationMs = "duration_ms"
    }
}

nonisolated struct ConversationRateLimit: Decodable, Equatable, Sendable {
    /// `ok`, `warning` or `limited`.
    let status: String
    /// How much of the limit is used, from 0 to 1, when the agent says.
    let utilization: Double?
    let resetsAtMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case status, utilization
        case resetsAtMs = "resets_at_ms"
    }
}

extension ConversationRateLimit {
    /// Utilization at or above which a window warns when the agent gives no status.
    nonisolated static let warningAt = 0.8

    /// The status to show: the agent's own, else derived from utilization
    /// (`RateLimitStatus::derive` in the daemon).
    nonisolated static func status(reported: String?, utilization: Double?) -> String {
        let derived: String
        switch utilization {
        case let used? where used >= 1: derived = "limited"
        case let used? where used >= warningAt: derived = "warning"
        default: derived = "ok"
        }
        guard let reported, reported != "ok" else { return derived }
        return reported
    }

    /// The single limit older views show: the most constrained window.
    nonisolated static func mostConstrained(_ windows: [ConversationRateLimitWindow]) -> ConversationRateLimit? {
        func severity(_ status: String) -> Int { status == "limited" ? 2 : status == "warning" ? 1 : 0 }
        let worst = windows.max { a, b in
            if severity(a.status) != severity(b.status) { return severity(a.status) < severity(b.status) }
            if (a.utilization ?? 0) != (b.utilization ?? 0) { return (a.utilization ?? 0) < (b.utilization ?? 0) }
            return (a.resetsAtMs ?? .max) > (b.resetsAtMs ?? .max)
        }
        return worst.map {
            ConversationRateLimit(status: $0.status, utilization: $0.utilization, resetsAtMs: $0.resetsAtMs)
        }
    }
}

/// One usage-limit window, such as Claude's five-hour limit or Codex's primary window.
nonisolated struct ConversationRateLimitWindow: Decodable, Equatable, Sendable {
    /// Stable: `five_hour`, `weekly`, `opus_weekly`, `primary`, `secondary`, ...
    let id: String
    let label: String
    /// `ok`, `warning` or `limited`.
    let status: String
    var utilization: Double?
    var resetsAtMs: Int64?
    var windowMinutes: Int64?

    private enum CodingKeys: String, CodingKey {
        case id, label, status, utilization
        case resetsAtMs = "resets_at_ms"
        case windowMinutes = "window_minutes"
    }
}

/// A transient pause, such as a retry after an overload. Cleared when the turn ends.
nonisolated struct ConversationActivity: Decodable, Equatable, Sendable {
    /// `retrying`, `compacting`, `overloaded`, `rate_limited`, `error` or `other`.
    let kind: String
    let message: String
    var attempt: Int?
    var maxAttempts: Int?
    var nextRetryAtMs: Int64?
    let sinceMs: Int64

    private enum CodingKeys: String, CodingKey {
        case kind, message, attempt
        case maxAttempts = "max_attempts"
        case nextRetryAtMs = "next_retry_at_ms"
        case sinceMs = "since_ms"
    }
}

nonisolated struct ConversationSettingChoice: Decodable, Equatable, Sendable {
    let id: String
    let label: String
    var description: String?
}

/// A session setting beyond model, mode and effort, changed with `conversation_set_setting`.
nonisolated struct ConversationSetting: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let label: String
    var description: String?
    /// `choice` or `toggle` (value `"true"`/`"false"`).
    let kind: String
    var choices: [ConversationSettingChoice] = []
    var current: String?
    /// `next_turn` or `immediately`.
    var applies: String = "next_turn"

    private enum CodingKeys: String, CodingKey { case id, label, description, kind, choices, current, applies }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        description = try? c.decodeIfPresent(String.self, forKey: .description)
        kind = try c.decode(String.self, forKey: .kind)
        choices = (try? c.decodeIfPresent([ConversationSettingChoice].self, forKey: .choices)) ?? []
        current = try? c.decodeIfPresent(String.self, forKey: .current)
        applies = (try? c.decodeIfPresent(String.self, forKey: .applies)) ?? "next_turn"
    }
}

/// One way to rewind to an earlier message, saying what it restores.
nonisolated struct ConversationRewindOption: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let label: String
    let description: String
    let restoresFiles: Bool
    let rewindsConversation: Bool

    private enum CodingKeys: String, CodingKey {
        case id, label, description
        case restoresFiles = "restores_files"
        case rewindsConversation = "rewinds_conversation"
    }
}

/// Work the agent left running in the background; stopped with `stop_task`.
nonisolated struct ConversationBackgroundTask: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    /// `shell`, `agent` or `other`.
    let kind: String
    let description: String
    /// `running`, `completed`, `failed` or `stopped`.
    let status: String
    var startedAtMs: Int64?
    var command: String?

    private enum CodingKeys: String, CodingKey {
        case id, kind, description, status, command
        case startedAtMs = "started_at_ms"
    }
}

nonisolated struct ConversationMcpServer: Decodable, Equatable, Sendable {
    let name: String
    /// `connected`, `failed`, `pending`, `disabled`, `needs_auth` or `other`.
    let status: String
}

/// The account the agent is signed into.
nonisolated struct ConversationAccount: Decodable, Equatable, Sendable {
    let label: String
    let plan: String?
}

nonisolated struct ConversationGoalState: Decodable, Equatable, Sendable {
    nonisolated struct Goal: Decodable, Equatable, Sendable {
        let objective: String
        let status: String
    }

    let current: Goal?
}

private enum ConversationSessionKeys: String, CodingKey {
    case title, commands, models, modes, efforts, usage, account, goal
    case currentModel = "current_model"
    case currentMode = "current_mode"
    case currentEffort = "current_effort"
    case rateLimit = "rate_limit"
    case mcpServers = "mcp_servers"
    case settings, activity
    case rateLimits = "rate_limits"
    case modeCycle = "mode_cycle"
    case rewindOptions = "rewind_options"
    case backgroundTasks = "background_tasks"
}

/// What the agent has said about its session. Every field is empty until it says.
nonisolated struct ConversationSessionInfo: Decodable, Equatable, Sendable {
    var title: String?
    var commands: [ConversationCommand] = []
    var models: [ConversationOption] = []
    var currentModel: String?
    var modes: [ConversationOption] = []
    var currentMode: String?
    var efforts: [ConversationOption] = []
    var currentEffort: String?
    var usage: ConversationUsage?
    var rateLimit: ConversationRateLimit?
    var mcpServers: [ConversationMcpServer] = []
    var account: ConversationAccount?
    var goal: ConversationGoalState?
    var rateLimits: [ConversationRateLimitWindow] = []
    var activity: ConversationActivity?
    var settings: [ConversationSetting] = []
    /// The mode IDs Shift+Tab steps through, in order. Empty: nothing special.
    var modeCycle: [String] = []
    var rewindOptions: [ConversationRewindOption] = []
    var backgroundTasks: [ConversationBackgroundTask] = []

    init() {}

    init(from decoder: Decoder) throws {
        let update = try ConversationSessionInfoUpdate(from: decoder)
        merge(update)
        // A snapshot carries the activity; an update never does (it has its own event).
        let c = try decoder.container(keyedBy: ConversationSessionKeys.self)
        activity = try? c.decodeIfPresent(ConversationActivity.self, forKey: .activity)
    }

    /// Replace every field the update names; keep the rest.
    mutating func merge(_ update: ConversationSessionInfoUpdate) {
        if let value = update.title { title = value }
        if let value = update.commands { commands = value }
        if let value = update.models { models = value }
        if let value = update.currentModel { currentModel = value }
        if let value = update.modes { modes = value }
        if let value = update.currentMode { currentMode = value }
        if let value = update.efforts { efforts = value }
        if let value = update.currentEffort { currentEffort = value }
        if let value = update.usage { usage = value }
        if let value = update.rateLimit { rateLimit = value }
        if let value = update.mcpServers { mcpServers = value }
        if let value = update.account { account = value }
        if let value = update.goal { goal = value }
        if let value = update.rateLimits {
            rateLimits = value
            if update.rateLimit == nil, let mirrored = ConversationRateLimit.mostConstrained(value) {
                rateLimit = mirrored
            }
        }
        if let value = update.settings { settings = value }
        if let value = update.modeCycle { modeCycle = value }
        if let value = update.rewindOptions { rewindOptions = value }
        if let value = update.backgroundTasks { backgroundTasks = value }
        // EFF-D: an effort the current model does not offer is no selection.
        if update.efforts != nil, let current = currentEffort, !efforts.contains(where: { $0.id == current }) {
            currentEffort = nil
        }
    }
}

/// A change to the session info: fields left out keep their old value.
nonisolated struct ConversationSessionInfoUpdate: Decodable, Equatable, Sendable {
    var title: String?
    var commands: [ConversationCommand]?
    var models: [ConversationOption]?
    var currentModel: String?
    var modes: [ConversationOption]?
    var currentMode: String?
    var efforts: [ConversationOption]?
    var currentEffort: String?
    var usage: ConversationUsage?
    var rateLimit: ConversationRateLimit?
    var mcpServers: [ConversationMcpServer]?
    var account: ConversationAccount?
    var goal: ConversationGoalState?
    var rateLimits: [ConversationRateLimitWindow]?
    var settings: [ConversationSetting]?
    var modeCycle: [String]?
    var rewindOptions: [ConversationRewindOption]?
    var backgroundTasks: [ConversationBackgroundTask]?

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: ConversationSessionKeys.self)
        title = try? c.decodeIfPresent(String.self, forKey: .title)
        commands = try? c.decodeIfPresent([ConversationCommand].self, forKey: .commands)
        models = try? c.decodeIfPresent([ConversationOption].self, forKey: .models)
        currentModel = try? c.decodeIfPresent(String.self, forKey: .currentModel)
        modes = try? c.decodeIfPresent([ConversationOption].self, forKey: .modes)
        currentMode = try? c.decodeIfPresent(String.self, forKey: .currentMode)
        efforts = try? c.decodeIfPresent([ConversationOption].self, forKey: .efforts)
        currentEffort = try? c.decodeIfPresent(String.self, forKey: .currentEffort)
        usage = try? c.decodeIfPresent(ConversationUsage.self, forKey: .usage)
        rateLimit = try? c.decodeIfPresent(ConversationRateLimit.self, forKey: .rateLimit)
        mcpServers = try? c.decodeIfPresent([ConversationMcpServer].self, forKey: .mcpServers)
        account = try? c.decodeIfPresent(ConversationAccount.self, forKey: .account)
        goal = try? c.decodeIfPresent(ConversationGoalState.self, forKey: .goal)
        rateLimits = try? c.decodeIfPresent([ConversationRateLimitWindow].self, forKey: .rateLimits)
        settings = try? c.decodeIfPresent([ConversationSetting].self, forKey: .settings)
        modeCycle = try? c.decodeIfPresent([String].self, forKey: .modeCycle)
        rewindOptions = try? c.decodeIfPresent([ConversationRewindOption].self, forKey: .rewindOptions)
        backgroundTasks = try? c.decodeIfPresent([ConversationBackgroundTask].self, forKey: .backgroundTasks)
    }
}

/// A message sent while a turn was running, waiting its turn.
nonisolated struct ConversationQueuedMessage: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let text: String
    /// `held` while the daemon holds it, `handed_over` once the agent queued
    /// it itself (removing it then asks the agent to cancel it).
    let state: String

    let sender: ConversationSender?

    var senderLabel: String { senderLabel(meshMemberNames: [:]) }

    func senderLabel(meshMemberNames: [String: String]) -> String {
        if sender?.source == "ui" { return "You" }
        return sender?.label(meshMemberNames: meshMemberNames) ?? "Unattributed"
    }

    private enum CodingKeys: String, CodingKey { case id, text, state, sender }

    init(id: String, text: String, state: String, sender: ConversationSender? = nil) {
        self.id = id
        self.text = text
        self.state = state
        self.sender = sender
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        text = try c.decode(String.self, forKey: .text)
        state = (try? c.decodeIfPresent(String.self, forKey: .state)) ?? "held"
        sender = try? c.decodeIfPresent(ConversationSender.self, forKey: .sender)
    }
}

nonisolated struct ConversationSnapshot: Decodable, Equatable, Sendable {
    let agentId: String
    /// Increases by one with every change.
    var revision: Int
    var thread: ConversationThread
    var capabilities: ConversationCapabilities
    var turn: ConversationTurn?
    /// Every assignment re-derives the id index. `apply` mutates the stored
    /// array directly and keeps the index in step itself.
    var items: [ConversationItem] {
        get { storedItems }
        set {
            storedItems = newValue
            itemIndex = ItemIndex(newValue)
        }
    }
    private var storedItems: [ConversationItem]
    private var itemIndex: ItemIndex
    var requests: [ConversationRequest]
    /// Title, commands, models, modes, usage and account, as far as the agent said.
    var session: ConversationSessionInfo
    /// Messages waiting for the running turn to end, oldest first.
    var queued: [ConversationQueuedMessage]
    private var queuedTotal: Int?
    var queueCount: Int { max(queuedTotal ?? 0, queued.count) }
    /// The mesh computers that sent the shown and queued messages, sorted, for loading their names.
    var meshPeerMachines: [String] {
        let senders = items.compactMap(\.sender) + queued.compactMap(\.sender)
        return Set(senders.compactMap { $0.source == "mesh_peer" ? $0.machine : nil }.filter { !$0.isEmpty }).sorted()
    }
    var deliveries: [String: ConversationDelivery]
    /// Older items not in `items`: the daemon was asked for only the newest.
    var omittedItems: Int

    private enum CodingKeys: String, CodingKey {
        case revision, thread, capabilities, turn, items, requests, session, queued, deliveries
        case agentId = "agent_id"
        case omittedItems = "omitted_items"
        case queuedTotal = "queued_total"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        agentId = try c.decode(String.self, forKey: .agentId)
        revision = try c.decode(Int.self, forKey: .revision)
        thread = try c.decode(ConversationThread.self, forKey: .thread)
        capabilities = try c.decode(ConversationCapabilities.self, forKey: .capabilities)
        turn = try c.decodeIfPresent(ConversationTurn.self, forKey: .turn)
        storedItems = try c.decode([ConversationItem].self, forKey: .items)
        itemIndex = ItemIndex(storedItems)
        requests = try c.decode([ConversationRequest].self, forKey: .requests)
        session = (try? c.decodeIfPresent(ConversationSessionInfo.self, forKey: .session)) ?? ConversationSessionInfo()
        queued = (try? c.decodeIfPresent([ConversationQueuedMessage].self, forKey: .queued)) ?? []
        queuedTotal = try c.decodeIfPresent(Int.self, forKey: .queuedTotal)
        deliveries = (try? c.decodeIfPresent([String: ConversationDelivery].self, forKey: .deliveries)) ?? [:]
        omittedItems = (try? c.decodeIfPresent(Int.self, forKey: .omittedItems)) ?? 0
    }

    var isRunning: Bool { turn?.status == "running" }
    var isStarting: Bool { turn?.isStarting ?? false }

    /// Where the item with `id` sits in `items`; the last one when ids repeat.
    func itemPosition(id: String) -> Int? { itemIndex.positions[id] }

    /// Item id to position, like the daemon reducer's index
    /// (crates/pu-core/src/conversation/reduce.rs), so a delta finds its item
    /// without scanning the transcript. Derived from `items`, so it never
    /// decides equality: two snapshots with equal items have equal indexes.
    private struct ItemIndex: Equatable, Sendable {
        var positions: [String: Int]

        init(_ items: [ConversationItem]) {
            positions = Dictionary(minimumCapacity: items.count)
            for (position, item) in items.enumerated() { positions[item.id] = position }
        }

        static func == (lhs: ItemIndex, rhs: ItemIndex) -> Bool { true }
    }
}

/// One change to a conversation.
nonisolated enum ConversationEvent: Decodable, Sendable {
    case thread(ConversationThread)
    case turnStarted(turnId: String, startedAtMs: Int64? = nil)
    case turnAcknowledged(turnId: String)
    case turnEnded(
        turnId: String, status: String, error: String?, failure: String?, retryAtMs: Int64?,
        usage: ConversationUsage? = nil, endedAtMs: Int64? = nil, stopReason: String? = nil)
    case capabilities(ConversationCapabilities)
    case item(ConversationItem)
    case textDelta(itemId: String, text: String)
    case request(ConversationRequest)
    case sessionInfo(ConversationSessionInfoUpdate)
    case queued(ConversationQueuedMessage)
    case unqueued(id: String)
    case delivery(ConversationDelivery)
    /// Set the session's transient activity, or clear it when nil.
    case activity(ConversationActivity?)
    /// A rewind or undo took these items back, with everything nested under
    /// them and the requests raised from them. A redo sends them again as items.
    case itemsRemoved(itemIds: [String])
    case unknown

    private enum CodingKeys: String, CodingKey {
        case type, thread, item, request, status, error, text, failure, capabilities, usage, session, message, id, delivery
        case activity
        case itemIds = "item_ids"
        case stopReason = "stop_reason"
        case turnId = "turn_id"
        case itemId = "item_id"
        case retryAtMs = "retry_at_ms"
        case startedAtMs = "started_at_ms"
        case endedAtMs = "ended_at_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "thread": self = .thread(try c.decode(ConversationThread.self, forKey: .thread))
        case "turn_started":
            self = .turnStarted(
                turnId: try c.decode(String.self, forKey: .turnId),
                startedAtMs: try c.decodeIfPresent(Int64.self, forKey: .startedAtMs))
        case "turn_ended":
            self = .turnEnded(
                turnId: try c.decode(String.self, forKey: .turnId),
                status: try c.decode(String.self, forKey: .status),
                error: try c.decodeIfPresent(String.self, forKey: .error),
                failure: try? c.decodeIfPresent(String.self, forKey: .failure),
                retryAtMs: try? c.decodeIfPresent(Int64.self, forKey: .retryAtMs),
                usage: try? c.decodeIfPresent(ConversationUsage.self, forKey: .usage),
                endedAtMs: try c.decodeIfPresent(Int64.self, forKey: .endedAtMs),
                stopReason: try c.decodeIfPresent(String.self, forKey: .stopReason))
        case "turn_acknowledged":
            self = .turnAcknowledged(turnId: try c.decode(String.self, forKey: .turnId))
        case "capabilities":
            self = .capabilities(try c.decode(ConversationCapabilities.self, forKey: .capabilities))
        case "item": self = .item(try c.decode(ConversationItem.self, forKey: .item))
        case "text_delta":
            self = .textDelta(
                itemId: try c.decode(String.self, forKey: .itemId), text: try c.decode(String.self, forKey: .text))
        case "request": self = .request(try c.decode(ConversationRequest.self, forKey: .request))
        case "session_info":
            self = .sessionInfo(try c.decode(ConversationSessionInfoUpdate.self, forKey: .session))
        case "queued": self = .queued(try c.decode(ConversationQueuedMessage.self, forKey: .message))
        case "delivery": self = .delivery(try c.decode(ConversationDelivery.self, forKey: .delivery))
        case "unqueued": self = .unqueued(id: try c.decode(String.self, forKey: .id))
        case "activity": self = .activity(try? c.decodeIfPresent(ConversationActivity.self, forKey: .activity))
        case "items_removed": self = .itemsRemoved(itemIds: (try? c.decode([String].self, forKey: .itemIds)) ?? [])
        default: self = .unknown
        }
    }
}

extension ConversationSnapshot {
    /// Now, in milliseconds since 1970.
    nonisolated static func nowMs() -> Int64 { Int64((Date().timeIntervalSince1970 * 1000).rounded()) }

    /// Apply a batch of events in order, as `apply(_:)` would one at a time.
    /// Consecutive deltas for the same item are joined first, so a streamed
    /// run rebuilds the item's text once instead of once per chunk.
    nonisolated mutating func apply(events: [ConversationEvent]) {
        var index = events.startIndex
        while index < events.endIndex {
            guard case .textDelta(let itemId, let first) = events[index] else {
                apply(events[index])
                index += 1
                continue
            }
            var text = first
            index += 1
            while index < events.endIndex, case .textDelta(itemId, let next) = events[index] {
                text += next
                index += 1
            }
            apply(.textDelta(itemId: itemId, text: text))
        }
    }

    /// Apply one event. The same fold as the daemon's reducer
    /// (crates/pu-core/src/conversation/reduce.rs), so a client that applies
    /// every update holds the daemon's state. Times come from daemon events.
    nonisolated mutating func apply(_ event: ConversationEvent) {
        switch event {
        case .thread(let thread):
            self.thread = thread
        case .turnStarted(let turnId, let startedAtMs):
            if turn?.id == turnId, turn?.status == "running" { return }
            turn = ConversationTurn(id: turnId, status: "running", acknowledged: false, startedAtMs: startedAtMs ?? 0)
        case .turnAcknowledged(let turnId):
            guard turn?.id == turnId, turn?.status == "running" else { return }
            turn?.acknowledged = true
        case .capabilities(let capabilities):
            self.capabilities = capabilities
        case .turnEnded(let turnId, let status, let error, let failure, let retryAtMs, let usage, let endedAtMs, let stopReason):
            guard turn?.id == turnId, turn?.status == "running" else { return }
            turn?.status = status
            turn?.error = error
            turn?.failure = failure
            turn?.retryAtMs = retryAtMs
            turn?.endedAtMs = endedAtMs
            turn?.usage = usage
            turn?.stopReason = stopReason
            let closed: ConversationItemStatus = status == "completed" ? .completed : .cancelled
            for index in storedItems.indices where storedItems[index].status == .running {
                storedItems[index].status = closed
                storedItems[index].endedAtMs = storedItems[index].endedAtMs ?? endedAtMs
            }
            requests.removeAll()
            // A pause belongs to the turn it paused.
            session.activity = nil
        case .activity(let activity):
            session.activity = activity
        case .itemsRemoved(let itemIds):
            var gone = Set(itemIds).intersection(items.map(\.id))
            // Children follow their parents, so one pass in order finds them all.
            for item in items where item.parentItemId.map(gone.contains) == true {
                gone.insert(item.id)
            }
            items.removeAll { gone.contains($0.id) }
            requests.removeAll { $0.itemId.map(gone.contains) == true }
        case .item(var item):
            // The held item may already know a time that a later sparse upsert omits.
            let index = itemIndex.positions[item.id]
            let held = index.map { storedItems[$0] }
            item.startedAtMs = item.startedAtMs ?? held?.startedAtMs
            if item.status != .running {
                item.endedAtMs = item.endedAtMs ?? held?.endedAtMs
            }
            if let index {
                storedItems[index] = item
            } else {
                itemIndex.positions[item.id] = storedItems.endIndex
                storedItems.append(item)
            }
        case .sessionInfo(let update):
            session.merge(update)
        case .queued(let message):
            if let index = queued.firstIndex(where: { $0.id == message.id }) {
                queued[index] = message
            } else {
                queued.append(message)
            }
        case .delivery(let delivery):
            deliveries[delivery.requestId] = delivery
        case .unqueued(let id):
            queued.removeAll { $0.id == id }
        case .textDelta(let itemId, let text):
            guard let index = itemIndex.positions[itemId] else { return }
            switch storedItems[index].body {
            case .userMessage(let old): storedItems[index].body = .userMessage(text: old + text)
            case .assistantMessage(let old): storedItems[index].body = .assistantMessage(text: old + text)
            case .reasoning(let old): storedItems[index].body = .reasoning(text: old + text)
            case .notice(let level, let old): storedItems[index].body = .notice(level: level, text: old + text)
            case .command(let command, let output, let exitCode):
                storedItems[index].body = .command(command: command, output: output + text, exitCode: exitCode)
            case .tool(let name, let category, let title, let input, let output):
                storedItems[index].body = .tool(
                    name: name, category: category, title: title, input: input, output: output + text)
            case .hook(let event, let name, let output, let exitCode, let outcome):
                items[index].body = .hook(
                    event: event, name: name, output: output + text, exitCode: exitCode, outcome: outcome)
            case .planProposal(let old): items[index].body = .planProposal(text: old + text)
            case .fileChange, .plan, .webSearch, .compaction, .subagent, .permissionDenied, .turnDiff,
                .generatedImage, .question, .unknown:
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
    let chatFallbackReason: String?

    var id: String { agent }

    private enum CodingKeys: String, CodingKey {
        case agent, installed, version, chat
        case signedIn = "signed_in"
        case testedVersion = "tested_version"
        case chatFallbackReason = "chat_fallback_reason"
    }

    init(
        agent: String, installed: Bool, version: String? = nil, signedIn: Bool? = nil, chat: String,
        testedVersion: String? = nil, chatFallbackReason: String? = nil
    ) {
        self.agent = agent
        self.installed = installed
        self.version = version
        self.signedIn = signedIn
        self.chat = chat
        self.testedVersion = testedVersion
        self.chatFallbackReason = chatFallbackReason
    }

    /// One line on whether this agent can be used as a chat on this machine.
    var summary: String {
        guard installed else { return "Not installed" }
        var parts = [version.map { "Version \($0)" } ?? "Installed"]
        if signedIn == true { parts.append("signed in") }
        if signedIn == false { parts.append("not signed in") }
        if let chatFallbackReason {
            parts.append("opens in a terminal (\(chatFallbackReason))")
            return parts.joined(separator: " · ")
        }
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

// MARK: - Conversation actions (`conversation_action`)

/// Where to point a review (Codex `/review`).
nonisolated enum ConversationReviewTarget: Codable, Equatable, Sendable {
    case uncommitted
    case baseBranch(String)
    case commit(sha: String, title: String?)
    case custom(instructions: String)

    private enum CodingKeys: String, CodingKey { case type, branch, sha, title, instructions }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "uncommitted": self = .uncommitted
        case "base_branch": self = .baseBranch(try c.decode(String.self, forKey: .branch))
        case "commit":
            self = .commit(
                sha: try c.decode(String.self, forKey: .sha),
                title: try c.decodeIfPresent(String.self, forKey: .title))
        case "custom": self = .custom(instructions: try c.decode(String.self, forKey: .instructions))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .type, in: c, debugDescription: "unknown review target \(other)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .uncommitted:
            try c.encode("uncommitted", forKey: .type)
        case .baseBranch(let branch):
            try c.encode("base_branch", forKey: .type)
            try c.encode(branch, forKey: .branch)
        case .commit(let sha, let title):
            try c.encode("commit", forKey: .type)
            try c.encode(sha, forKey: .sha)
            try c.encodeIfPresent(title, forKey: .title)
        case .custom(let instructions):
            try c.encode("custom", forKey: .type)
            try c.encode(instructions, forKey: .instructions)
        }
    }
}

/// Something to do to, or ask of, the agent's session. Each is gated by a
/// capability (`ConversationCapabilities`); a host shows only what is offered.
nonisolated enum ConversationAction: Encodable, Equatable, Sendable {
    case listSessions
    case openSession(sessionId: String)
    case fork(atItemId: String?)
    case rewind(itemId: String, optionId: String)
    case redo
    case stopTask(taskId: String)
    case contextBreakdown
    case mcpReconnect(server: String)
    case mcpAuthenticate(server: String)
    case review(ConversationReviewTarget)
    case implementPlan(itemId: String)
    case share
    case unshare
    case rename(title: String)
    case stats
    case savedPermissions
    case revokePermission(id: String)

    private enum CodingKeys: String, CodingKey {
        case type, server, target, title, id
        case sessionId = "session_id"
        case atItemId = "at_item_id"
        case itemId = "item_id"
        case optionId = "option_id"
        case taskId = "task_id"
    }

    /// The wire name.
    var name: String {
        switch self {
        case .listSessions: "list_sessions"
        case .openSession: "open_session"
        case .fork: "fork"
        case .rewind: "rewind"
        case .redo: "redo"
        case .stopTask: "stop_task"
        case .contextBreakdown: "context_breakdown"
        case .mcpReconnect: "mcp_reconnect"
        case .mcpAuthenticate: "mcp_authenticate"
        case .review: "review"
        case .implementPlan: "implement_plan"
        case .share: "share"
        case .unshare: "unshare"
        case .rename: "rename"
        case .stats: "stats"
        case .savedPermissions: "saved_permissions"
        case .revokePermission: "revoke_permission"
        }
    }

    /// Whether the agent offers this action.
    func isOffered(by capabilities: ConversationCapabilities) -> Bool {
        switch self {
        case .listSessions, .openSession: capabilities.listSessions
        case .fork: capabilities.fork
        case .rewind: capabilities.rewind
        case .redo: capabilities.redo
        case .stopTask: capabilities.backgroundTasks
        case .contextBreakdown: capabilities.contextBreakdown
        case .mcpReconnect, .mcpAuthenticate: capabilities.mcpActions
        case .review: capabilities.reviewTargets
        case .implementPlan: capabilities.implementPlan
        case .share, .unshare: capabilities.share
        case .rename: capabilities.rename
        case .stats: capabilities.stats
        case .savedPermissions, .revokePermission: capabilities.savedPermissions
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(name, forKey: .type)
        switch self {
        case .openSession(let sessionId): try c.encode(sessionId, forKey: .sessionId)
        case .fork(let atItemId): try c.encodeIfPresent(atItemId, forKey: .atItemId)
        case .rewind(let itemId, let optionId):
            try c.encode(itemId, forKey: .itemId)
            try c.encode(optionId, forKey: .optionId)
        case .stopTask(let taskId): try c.encode(taskId, forKey: .taskId)
        case .mcpReconnect(let server), .mcpAuthenticate(let server): try c.encode(server, forKey: .server)
        case .review(let target): try c.encode(target, forKey: .target)
        case .implementPlan(let itemId): try c.encode(itemId, forKey: .itemId)
        case .rename(let title): try c.encode(title, forKey: .title)
        case .revokePermission(let id): try c.encode(id, forKey: .id)
        case .listSessions, .redo, .contextBreakdown, .share, .unshare, .stats, .savedPermissions: break
        }
    }

    /// The JSON object the bridge relay sends as `action`.
    func jsonObject() -> [String: Any] {
        guard let data = try? JSONEncoder().encode(self),
            let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return ["type": name] }
        return object
    }
}

/// One of the agent's own sessions in this worktree. `label` is its title,
/// or its first message when it has none. Compare `id` with the thread's
/// native session ID to find the current one. The times are Unix
/// milliseconds, present when the agent reports them.
nonisolated struct ConversationNativeSession: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    var cwd = ""
    var label = ""
    var updatedAtMs: Int64?
    var createdAtMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case id, cwd, label
        case updatedAtMs = "updated_at_ms"
        case createdAtMs = "created_at_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        cwd = (try? c.decodeIfPresent(String.self, forKey: .cwd)) ?? ""
        label = (try? c.decodeIfPresent(String.self, forKey: .label)) ?? ""
        updatedAtMs = try? c.decodeIfPresent(Int64.self, forKey: .updatedAtMs)
        createdAtMs = try? c.decodeIfPresent(Int64.self, forKey: .createdAtMs)
    }
}

nonisolated struct ConversationContextCategory: Decodable, Equatable, Sendable {
    let name: String
    let tokens: Int64
    var colorHint: String?

    private enum CodingKeys: String, CodingKey {
        case name, tokens
        case colorHint = "color_hint"
    }
}

nonisolated struct ConversationModelUsage: Decodable, Equatable, Sendable {
    let model: String
    var messages: Int64?
    var tokens: ConversationTokenCounts?
    var cost: ConversationCost?
}

nonisolated struct ConversationToolUsage: Decodable, Equatable, Sendable {
    let name: String
    let calls: Int64
    var failures: Int64?
}

/// Usage statistics (OpenCode `stats`). Absent fields were not reported.
nonisolated struct ConversationStats: Decodable, Equatable, Sendable {
    var period: String?
    var sessions: Int64?
    var messages: Int64?
    var days: Int64?
    var tokens: ConversationTokenCounts?
    var cost: ConversationCost?
    var models: [ConversationModelUsage] = []
    var tools: [ConversationToolUsage] = []

    private enum CodingKeys: String, CodingKey { case period, sessions, messages, days, tokens, cost, models, tools }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        period = try? c.decodeIfPresent(String.self, forKey: .period)
        sessions = try? c.decodeIfPresent(Int64.self, forKey: .sessions)
        messages = try? c.decodeIfPresent(Int64.self, forKey: .messages)
        days = try? c.decodeIfPresent(Int64.self, forKey: .days)
        tokens = try? c.decodeIfPresent(ConversationTokenCounts.self, forKey: .tokens)
        cost = try? c.decodeIfPresent(ConversationCost.self, forKey: .cost)
        models = (try? c.decodeIfPresent([ConversationModelUsage].self, forKey: .models)) ?? []
        tools = (try? c.decodeIfPresent([ConversationToolUsage].self, forKey: .tools)) ?? []
    }
}

/// A permission rule the agent remembers.
nonisolated struct ConversationSavedPermission: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let permission: String
    let pattern: String
    /// `allow`, `deny`, `ask` or `other`.
    let action: String
}

/// The answer to a `ConversationAction`.
nonisolated enum ConversationActionResult: Decodable, Equatable, Sendable {
    case ok
    case sessions([ConversationNativeSession])
    /// A new chat agent was started.
    case spawned(agentId: String)
    case contextBreakdown(categories: [ConversationContextCategory], total: Int64, window: Int64?)
    case authUrl(String)
    case shareUrl(String)
    case stats(ConversationStats)
    case savedPermissions([ConversationSavedPermission])
    case unknown

    private enum CodingKeys: String, CodingKey {
        case type, sessions, categories, total, window, url, stats, rules
        case agentId = "agent_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "ok": self = .ok
        case "sessions": self = .sessions((try? c.decode([ConversationNativeSession].self, forKey: .sessions)) ?? [])
        case "spawned": self = .spawned(agentId: try c.decode(String.self, forKey: .agentId))
        case "context_breakdown":
            self = .contextBreakdown(
                categories: (try? c.decode([ConversationContextCategory].self, forKey: .categories)) ?? [],
                total: (try? c.decode(Int64.self, forKey: .total)) ?? 0,
                window: try? c.decodeIfPresent(Int64.self, forKey: .window))
        case "auth_url": self = .authUrl(try c.decode(String.self, forKey: .url))
        case "share_url": self = .shareUrl(try c.decode(String.self, forKey: .url))
        case "stats": self = .stats(try c.decode(ConversationStats.self, forKey: .stats))
        case "saved_permissions":
            self = .savedPermissions((try? c.decode([ConversationSavedPermission].self, forKey: .rules)) ?? [])
        default: self = .unknown
        }
    }
}
