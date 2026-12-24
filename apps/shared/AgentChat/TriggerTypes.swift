import Foundation

// A chat's triggers as the daemon stores, takes and answers them
// (crates/pu-core/src/types/trigger.rs and protocol/triggers.rs). It validates and runs them;
// nothing here does.

// MARK: - Triggers

/// What a trigger waits for.
nonisolated enum TriggerEvent: String, Codable, CaseIterable, Sendable {
    case turnFinished = "turn_finished"
    case checksFailed = "checks_failed"
    case checksPassed = "checks_passed"
    case review, conflict, closed
}

nonisolated enum TriggerRepeat: String, Codable, Sendable {
    case once, every
    case untilPasses = "until_passes"
    case untilDone = "until_done"

    /// Rounds before it gives up; nil for one that doesn't loop.
    var defaultLimit: Int? {
        switch self {
        case .once, .every: nil
        case .untilPasses: 3
        case .untilDone: 20
        }
    }
}

/// A stored message: the text that is sent, and the saved prompt it was copied from.
nonisolated struct TriggerMessage: Codable, Equatable, Sendable {
    var text: String
    var prompt: String?
}

/// A message being added: text, or a saved prompt the daemon copies with its variables filled in.
/// Text with a prompt's name is a copy made earlier, kept as it is.
nonisolated enum TriggerMessageDraft: Codable, Equatable, Sendable {
    case text(String, copiedFrom: String? = nil)
    case prompt(String, variables: [String: String])

    private enum CodingKeys: String, CodingKey { case text, prompt, variables }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let text = try c.decodeIfPresent(String.self, forKey: .text) {
            self = .text(text, copiedFrom: try c.decodeIfPresent(String.self, forKey: .prompt))
        } else {
            self = .prompt(
                try c.decode(String.self, forKey: .prompt),
                variables: try c.decodeIfPresent([String: String].self, forKey: .variables) ?? [:])
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .text(let text, let prompt):
            try c.encode(text, forKey: .text)
            try c.encodeIfPresent(prompt, forKey: .prompt)
        case .prompt(let name, let variables):
            try c.encode(name, forKey: .prompt)
            try c.encode(variables, forKey: .variables)
        }
    }
}

nonisolated enum TriggerAction<Message: Codable & Equatable & Sendable>: Codable, Equatable, Sendable {
    case send(Message)
    case run(command: String, expectExit: Int?, timeoutSecs: Int?, onFail: Message?)

    private enum CodingKeys: String, CodingKey {
        case kind, message, command
        case expectExit = "expect_exit"
        case timeoutSecs = "timeout_secs"
        case onFail = "on_fail"
    }

    private enum Kind: String, Codable { case send, run }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(Kind.self, forKey: .kind) {
        case .send: self = .send(try c.decode(Message.self, forKey: .message))
        case .run:
            self = .run(
                command: try c.decode(String.self, forKey: .command),
                expectExit: try c.decodeIfPresent(Int.self, forKey: .expectExit),
                timeoutSecs: try c.decodeIfPresent(Int.self, forKey: .timeoutSecs),
                onFail: try c.decodeIfPresent(Message.self, forKey: .onFail))
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .send(let message):
            try c.encode(Kind.send, forKey: .kind)
            try c.encode(message, forKey: .message)
        case .run(let command, let expectExit, let timeoutSecs, let onFail):
            try c.encode(Kind.run, forKey: .kind)
            try c.encode(command, forKey: .command)
            try c.encodeIfPresent(expectExit, forKey: .expectExit)
            try c.encodeIfPresent(timeoutSecs, forKey: .timeoutSecs)
            try c.encodeIfPresent(onFail, forKey: .onFail)
        }
    }
}

/// One event, one action, how often.
nonisolated struct TriggerRule<Message: Codable & Equatable & Sendable>: Codable, Equatable, Sendable {
    var event: TriggerEvent
    var action: TriggerAction<Message>
    var `repeat`: TriggerRepeat
    var limit: Int?
}

/// A trigger as stored, and as sent to be added.
typealias TriggerSpec = TriggerRule<TriggerMessage>
typealias TriggerDraft = TriggerRule<TriggerMessageDraft>

nonisolated struct TriggerResult: Decodable, Equatable, Sendable {
    enum Outcome: String, Decodable, Sendable { case sent, passed, failed, done }

    let atMs: Int64
    let outcome: Outcome

    private enum CodingKeys: String, CodingKey {
        case outcome
        case atMs = "at_ms"
    }
}

nonisolated struct TriggerPause: Decodable, Equatable, Sendable {
    enum Reason: String, Decodable, Sendable {
        case limit, stuck, stopped
        case turnFailed = "turn_failed"
        case checkError = "check_error"
        case deliveryUncertain = "delivery_uncertain"
        case cutShort = "cut_short"
        case noRetries = "no_retries"
        case commentLimit = "comment_limit"
        case githubFailures = "github_failures"
        case githubUnavailable = "github_unavailable"
        case manifestTracked = "manifest_tracked"
        case gitUnreadable = "git_unreadable"
    }

    let reason: Reason
    let detail: String?
    /// Triggers below wait for it.
    let holds: Bool?
}

nonisolated struct ChatTrigger: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let spec: TriggerSpec
    let enabled: Bool
    let round: Int
    let last: TriggerResult?
    let paused: TriggerPause?

    /// Switched on and not paused.
    var isOn: Bool { enabled && paused == nil }
}

// MARK: - The daemon's answers

/// What status says of a chat's triggers. A terminal, and a daemon without them, says nothing.
nonisolated struct TriggerSummary: Codable, Equatable, Sendable {
    var on: Int
    var paused: Int
    var revision: UInt64
    /// The chat opened a pull request nobody has answered the offer for.
    var offerPrEvents = false

    private enum CodingKeys: String, CodingKey {
        case on, paused, revision
        case offerPrEvents = "offer_pr_events"
    }
}

nonisolated struct PullRequestLink: Decodable, Equatable, Sendable {
    let number: Int
    let url: String
    let title: String
}

/// A chat's triggers in the order they run (`agent_triggers`).
nonisolated struct AgentTriggers: Decodable, Equatable, Sendable {
    let agentId: String
    let revision: UInt64
    let pullRequest: PullRequestLink?
    let offerPrEvents: Bool
    let triggers: [ChatTrigger]

    private enum CodingKeys: String, CodingKey {
        case revision, triggers
        case agentId = "agent_id"
        case pullRequest = "pull_request"
        case offerPrEvents = "offer_pr_events"
    }

    var summary: TriggerSummary {
        TriggerSummary(
            on: triggers.count { $0.isOn }, paused: triggers.count { $0.enabled && $0.paused != nil },
            revision: revision, offerPrEvents: offerPrEvents)
    }
}

/// A saved list of triggers. One whose file can't be used is listed with the reason.
nonisolated struct TriggerPreset: Decodable, Equatable, Identifiable, Sendable {
    enum Scope: String, Codable, Sendable { case local, global }

    let name: String
    let description: String
    let scope: Scope
    let triggers: [TriggerDraft]
    let error: String?

    var id: String { "\(scope.rawValue):\(name)" }

    private enum CodingKeys: String, CodingKey { case name, description, scope, triggers, error }

    init(name: String, description: String, scope: Scope, triggers: [TriggerDraft], error: String? = nil) {
        (self.name, self.description, self.scope, self.triggers, self.error) = (
            name, description, scope, triggers, error
        )
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            name: try c.decode(String.self, forKey: .name),
            description: try c.decodeIfPresent(String.self, forKey: .description) ?? "",
            scope: try c.decode(Scope.self, forKey: .scope),
            triggers: try c.decodeIfPresent([TriggerDraft].self, forKey: .triggers) ?? [],
            error: try c.decodeIfPresent(String.self, forKey: .error))
    }
}

/// What an app asks about one chat's triggers; each is answered with the whole list.
nonisolated enum AgentTriggersRequest: Equatable, Sendable {
    enum State: String, Codable, Sendable { case on, off, resume }

    case get
    case add([TriggerDraft])
    case addPreset(name: String)
    case update(id: String, TriggerDraft)
    case set(id: String, State)
    case remove(id: String)
    /// Follow the chat's pull request: failed checks, reviews and conflicts.
    case subscribe
    /// Don't offer this pull request's events again.
    case dismissOffer
}

/// What an app asks about a project's presets, its own and the ones for every project.
nonisolated enum TriggerPresetsRequest: Equatable, Sendable {
    case list
    /// Replaces the preset of that name in its scope.
    case save(TriggerPreset)
    case delete(name: String, TriggerPreset.Scope)
}
