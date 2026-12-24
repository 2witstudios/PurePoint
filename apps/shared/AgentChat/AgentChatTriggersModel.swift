import Foundation

// What the apps show of a chat's triggers: the words every app shares
// (`crates/pu-core/tests/fixtures/triggers/rows.json`), and the rules of the Add and Edit screens.

// MARK: - Words

nonisolated extension TriggerEvent {
    var title: String {
        switch self {
        case .turnFinished: "Turn finishes"
        case .checksFailed: "Checks fail"
        case .checksPassed: "Checks pass"
        case .review: "Review or comment"
        case .conflict: "Merge conflict"
        case .closed: "Merged or closed"
        }
    }

    /// The message a new trigger starts with (`crates/pu-core/tests/fixtures/triggers/starters.json`).
    var suggestedText: String {
        switch self {
        case .turnFinished: "Review your changes, then commit."
        case .checksFailed: "Fix the failing checks, then push."
        case .checksPassed: "Checks are green. Mark the pull request ready."
        case .review: "Address the new feedback, then push."
        case .conflict: "Merge the base branch and resolve the conflicts."
        case .closed: "Summarize what shipped."
        }
    }
}

nonisolated extension TriggerRepeat {
    var title: String {
        switch self {
        case .once: "Once"
        case .every: "Every time"
        case .untilPasses: "Until it passes"
        case .untilDone: "Until it’s done"
        }
    }
}

nonisolated extension TriggerMessageDraft {
    /// One line saying what is sent: the prompt's name, else the text.
    var summary: String {
        switch self {
        case .text(let text, let prompt): prompt ?? text
        case .prompt(let name, _): name
        }
    }
}

// MARK: - Header

/// The Triggers control's words.
nonisolated struct TriggersChip: Equatable, Sendable {
    let summary: TriggerSummary

    var needsAttention: Bool { summary.paused > 0 }
    /// The number beside the bolt; nothing when none is on.
    var count: String? { summary.on > 0 ? "\(summary.on)" : nil }
    var detail: String? {
        let parts = [summary.on > 0 ? "\(summary.on) on" : nil, summary.paused > 0 ? "\(summary.paused) paused" : nil]
        let text = parts.compactMap { $0 }.joined(separator: ", ")
        return text.isEmpty ? nil : text
    }
    var accessibilityLabel: String { ["Triggers", detail ?? "none on"].joined(separator: ", ") }

    func text(tier: AgentChatHeaderTier) -> String? {
        tier == .full ? ["Triggers", count].compactMap { $0 }.joined(separator: " ") : count
    }
}

// MARK: - List

/// One row: the event, one short status, a switch or Resume. Never the message it sends.
nonisolated struct TriggerRow: Equatable, Identifiable, Sendable {
    let id: String
    let title: String
    let status: String?
    let isOn: Bool
    let isPaused: Bool

    init(_ trigger: ChatTrigger, nowMs: Int64) {
        id = trigger.id
        title = trigger.spec.event.title
        status = TriggerWords.status(trigger, nowMs: nowMs)
        isOn = trigger.enabled
        isPaused = trigger.enabled && trigger.paused != nil
    }
}

nonisolated enum TriggerWords {
    /// The row's second line. Nothing when it hasn't fired or a person switched it off. One that
    /// finished is off too, and keeps its last result.
    static func status(_ trigger: ChatTrigger, nowMs: Int64) -> String? {
        let limit = trigger.spec.limit ?? trigger.spec.repeat.defaultLimit
        if trigger.enabled {
            if let paused = trigger.paused { return pause(paused, limit: limit ?? trigger.round) }
            if let limit, trigger.round > 0 {
                let round = "round \(trigger.round) of \(limit)"
                return subject(trigger.spec.action).map { "\($0), \(round)" } ?? "R" + round.dropFirst()
            }
        }
        guard let last = trigger.last else { return nil }
        let when = ago(last.atMs, nowMs: nowMs)
        switch last.outcome {
        case .sent: return when
        case .done: return "Done \(when)"
        case .passed, .failed:
            return [subject(trigger.spec.action), last.outcome.rawValue, when].compactMap { $0 }.joined(separator: " ")
        }
    }

    /// Its saved prompt, or its command's first two words. Typed text is never shown.
    private static func subject(_ action: TriggerAction<TriggerMessage>) -> String? {
        switch action {
        case .send(let message): message.prompt
        case .run(let command, _, _, _): command.split(whereSeparator: \.isWhitespace).prefix(2).joined(separator: " ")
        }
    }

    private static func pause(_ pause: TriggerPause, limit: Int) -> String {
        let words = pauseWords(pause, limit: limit)
        return pause.holds == true ? words + " · those below wait for it" : words
    }

    private static func pauseWords(_ pause: TriggerPause, limit: Int) -> String {
        switch pause.reason {
        case .limit: "Paused: \(rounds(limit)) reached"
        case .stuck: pause.detail.map { "Stuck: \($0)" } ?? "Stuck"
        case .stopped: "Paused: you stopped it"
        case .turnFailed: "Paused: the turn failed"
        case .checkError: "Paused: the check couldn't start"
        case .deliveryUncertain: "Paused: the message may not have arrived"
        case .cutShort: "Paused: its turn was cut short"
        case .noRetries: "Paused: its old trigger allowed no retries"
        case .commentLimit: "Paused: 10 pull request updates in a row"
        case .githubFailures: "Paused: can't read GitHub"
        case .githubUnavailable: "Paused: gh is missing or signed out"
        case .manifestTracked: "Paused: .pu/manifest-v2.json is in Git"
        case .gitUnreadable: "Paused: can't read Git"
        }
    }

    static func rounds(_ count: Int) -> String { count == 1 ? "1 round" : "\(count) rounds" }

    static func ago(_ atMs: Int64, nowMs: Int64) -> String {
        let minutes = max(0, nowMs - atMs) / 60_000
        return switch minutes {
        case 0: "just now"
        case 1..<60: "\(minutes) min ago"
        case 60..<1440: "\(minutes / 60) h ago"
        default: "\(minutes / 1440) d ago"
        }
    }
}

// MARK: - Add

/// What Add lists: events by name, then presets.
nonisolated enum TriggerCatalog {
    struct Group: Equatable, Identifiable, Sendable {
        let title: String
        let events: [TriggerEvent]
        var id: String { title }
    }

    static let chat = Group(title: "This chat", events: [.turnFinished])

    /// The pull request's events, named for the one the chat has.
    static func pullRequest(_ link: PullRequestLink?) -> Group {
        Group(
            title: link.map { "Pull request #\($0.number)" } ?? "Pull request",
            events: [.checksFailed, .checksPassed, .review, .conflict, .closed])
    }

    /// Whether subscribing would change anything: one of its events has no trigger that is on.
    static func canSubscribe(beside triggers: [ChatTrigger]) -> Bool {
        [.checksFailed, .review, .conflict].contains { event in
            !triggers.contains { $0.spec.event == event && $0.isOn }
        }
    }
}

/// One trigger of a preset, as it is shown before the preset is added.
nonisolated struct TriggerPresetLine: Equatable, Sendable {
    let title: String
    let detail: String
    /// The command it would run on the chat's machine.
    let command: String?

    init(_ draft: TriggerDraft) {
        title = draft.event.title
        var parts = [draft.repeat.title]
        if let limit = draft.limit ?? draft.repeat.defaultLimit { parts.append(TriggerWords.rounds(limit)) }
        switch draft.action {
        case .send(let message):
            command = nil
            parts.insert(message.summary, at: 0)
        case .run(let run, _, _, let onFail):
            command = run
            if let onFail { parts.insert("If it fails: \(onFail.summary)", at: 0) }
        }
        detail = parts.joined(separator: " · ")
    }
}

// MARK: - Edit

/// The Edit screen's fields and rules. `draft` is what is sent; nil until it is complete.
nonisolated struct TriggerEditor: Equatable, Sendable {
    enum Kind: Equatable, Sendable { case send, run }

    /// Which message is sent: one typed here, a saved prompt to copy, or the copy already stored.
    enum Source: Hashable, Sendable {
        case typed
        case prompt(String)
        /// The prompt it was copied from, if it was.
        case copied(String?)
    }

    static let limits = 1...100

    /// The stored trigger being edited; nil for a new one.
    let id: String?
    let event: TriggerEvent
    private(set) var kind: Kind
    /// For a check, what is sent when it fails; `typed` sends its output alone.
    private(set) var source: Source = .typed
    var text: String
    var command = ""
    var variables: [String: String] = [:]
    private(set) var `repeat`: TriggerRepeat
    private(set) var limit: Int
    /// The stored copy's text, shown but not edited.
    private(set) var copiedText: String?
    /// Settings of a stored check this screen has no field for.
    private var expectExit: Int?
    private var timeoutSecs: Int?

    init(event: TriggerEvent) {
        id = nil
        self.event = event
        kind = .send
        text = event.suggestedText
        `repeat` = event == .turnFinished ? .untilDone : .every
        limit = TriggerRepeat.untilDone.defaultLimit!
    }

    init(_ trigger: ChatTrigger) { self.init(trigger.spec.draft, id: trigger.id) }

    init(_ draft: TriggerDraft, id: String? = nil) {
        self.id = id
        event = draft.event
        `repeat` = draft.repeat
        text = ""
        let message: TriggerMessageDraft?
        switch draft.action {
        case .send(let sent):
            kind = .send
            message = sent
        case .run(let command, let expectExit, let timeoutSecs, let onFail):
            kind = .run
            message = onFail
            self.command = command
            self.expectExit = expectExit
            self.timeoutSecs = timeoutSecs
        }
        limit = draft.limit ?? draft.repeat.defaultLimit ?? Self.loop(kind).defaultLimit!
        switch message {
        case nil: break
        case .text(let text, nil) where kind == .send: self.text = text
        case .text(let text, let prompt):
            source = .copied(prompt)
            copiedText = text
        case .prompt(let name, let variables):
            source = .prompt(name)
            self.variables = variables
        }
    }

    var isNew: Bool { id == nil }

    /// The choices that make sense for the event and action.
    var repeats: [TriggerRepeat] { event == .turnFinished ? [.once, .every, Self.loop(kind)] : [.once, .every] }

    private static func loop(_ kind: Kind) -> TriggerRepeat { kind == .send ? .untilDone : .untilPasses }

    mutating func choose(_ next: Kind) {
        guard kind != next else { return }
        let looped = `repeat`.defaultLimit != nil
        kind = next
        source = .typed
        copiedText = nil
        variables = [:]
        text = event.suggestedText
        if looped { `repeat` = Self.loop(next) }
        limit = Self.loop(next).defaultLimit!
    }

    mutating func choose(_ next: TriggerRepeat) {
        guard repeats.contains(next) else { return }
        `repeat` = next
    }

    mutating func choose(_ next: Source) {
        guard source != next else { return }
        source = next
        variables = [:]
        if next == .typed, kind == .send, text.isEmpty { text = copiedText ?? event.suggestedText }
    }

    mutating func setLimit(_ next: Int) {
        limit = min(max(next, Self.limits.lowerBound), Self.limits.upperBound)
    }

    /// The names a saved prompt asks for. One that isn't listed keeps the names it was saved with.
    func variableNames(in prompts: [ConversationSavedPrompt]) -> [String] {
        guard case .prompt(let name) = source else { return [] }
        return prompts.first { $0.name == name }?.variables ?? variables.keys.sorted()
    }

    /// What is sent, once every field it needs is filled in.
    func draft(prompts: [ConversationSavedPrompt]) -> TriggerDraft? {
        let typed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let message: TriggerMessageDraft?
        switch source {
        case .typed: message = kind == .run || typed.isEmpty ? nil : .text(typed)
        case .copied(let name): message = copiedText.map { .text($0, copiedFrom: name) }
        case .prompt(let name):
            let names = variableNames(in: prompts)
            let filled = variables.filter { names.contains($0.key) && !$0.value.isEmpty }
            guard filled.count == names.count else { return nil }
            message = .prompt(name, variables: filled)
        }
        let action: TriggerAction<TriggerMessageDraft>
        switch kind {
        case .send:
            guard let message else { return nil }
            action = .send(message)
        case .run:
            let command = command.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !command.isEmpty else { return nil }
            action = .run(command: command, expectExit: expectExit, timeoutSecs: timeoutSecs, onFail: message)
        }
        return TriggerDraft(
            event: event, action: action, repeat: `repeat`, limit: `repeat`.defaultLimit == nil ? nil : limit)
    }
}

nonisolated extension TriggerSpec {
    /// The same trigger as it is sent: its message is a copy already, kept as it is.
    var draft: TriggerDraft {
        let action: TriggerAction<TriggerMessageDraft> =
            switch action {
            case .send(let message): .send(.text(message.text, copiedFrom: message.prompt))
            case .run(let command, let expectExit, let timeoutSecs, let onFail):
                .run(
                    command: command, expectExit: expectExit, timeoutSecs: timeoutSecs,
                    onFail: onFail.map { .text($0.text, copiedFrom: $0.prompt) })
            }
        return TriggerDraft(event: event, action: action, repeat: self.repeat, limit: limit)
    }
}

// MARK: - Presets

/// A preset being written in Settings: its triggers in the order they run.
nonisolated struct TriggerPresetEditor: Sendable {
    struct Item: Identifiable, Sendable {
        fileprivate(set) var id = UUID()
        var editor: TriggerEditor
    }

    let isNew: Bool
    /// Its file's name, so a saved preset keeps it.
    var name = ""
    var description = ""
    var scope = TriggerPreset.Scope.local
    var items: [Item] = []

    init() { isNew = true }

    init(_ preset: TriggerPreset) {
        isNew = false
        name = preset.name
        description = preset.description
        scope = preset.scope
        items = preset.triggers.map { Item(editor: TriggerEditor($0)) }
    }

    /// The same preset with the rows of `shown` in their places, so a field being typed in stays the
    /// same field when what is saved is read again.
    func keepingRows(of shown: TriggerPresetEditor) -> TriggerPresetEditor {
        var kept = self
        for (index, row) in zip(items.indices, shown.items) { kept.items[index].id = row.id }
        return kept
    }

    /// Whether both say the same.
    func hasSameValues(as other: TriggerPresetEditor) -> Bool {
        description == other.description && items.map(\.editor) == other.items.map(\.editor)
    }

    mutating func add(_ event: TriggerEvent) { items.append(Item(editor: TriggerEditor(event: event))) }

    mutating func remove(_ id: Item.ID) { items.removeAll { $0.id == id } }

    func canMove(_ id: Item.ID, by offset: Int) -> Bool {
        items.firstIndex { $0.id == id }.map { items.indices.contains($0 + offset) } ?? false
    }

    mutating func move(_ id: Item.ID, by offset: Int) {
        guard canMove(id, by: offset), let index = items.firstIndex(where: { $0.id == id }) else { return }
        items.swapAt(index, index + offset)
    }

    /// Whether saving a new preset would replace one of `saved`, all of its scope.
    func isTaken(in saved: [TriggerPreset]) -> Bool {
        isNew && saved.contains { $0.scope == scope && $0.name == trimmedName }
    }

    /// What is saved, once it has a name and every trigger is complete.
    func preset(prompts: [ConversationSavedPrompt]) -> TriggerPreset? {
        let triggers = items.compactMap { $0.editor.draft(prompts: prompts) }
        guard !trimmedName.isEmpty, !triggers.isEmpty, triggers.count == items.count else { return nil }
        return TriggerPreset(
            name: trimmedName, description: description.trimmingCharacters(in: .whitespacesAndNewlines), scope: scope,
            triggers: triggers)
    }

    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
}
