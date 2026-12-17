import Foundation
import SwiftUI

// The composer's menus, mentions and controls as pure values (CHAT-3.6).

/// One row of the `/` or `@` menu.
nonisolated struct AgentChatMenuRow: Equatable, Sendable, Identifiable {
    nonisolated enum Action: Equatable, Sendable {
        /// Insert "/{name} "; `hint` shows dimmed after it until the person types.
        case command(name: String, hint: String?)
        /// Insert the saved prompt's text.
        case savedPrompt(body: String)
        /// Insert "@{path} " as a mention.
        case file(path: String)
    }

    let id: String
    /// "/review", or a file's name.
    let title: String
    /// The description, or a file's folder (dimmed).
    let detail: String
    let action: Action
    /// "after this turn": the agent refuses this command while a turn runs (Codex).
    var waits: String? = nil

    var accessibilityLabel: String {
        [title, detail, waits ?? ""].filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

nonisolated struct AgentChatMenuGroup: Equatable, Sendable, Identifiable {
    /// "Commands", "Skills", "Saved prompts"; empty for the file menu.
    let title: String
    let rows: [AgentChatMenuRow]
    var id: String { title }
}

nonisolated enum AgentChatMenu {
    /// Rows shown per group for the typed text; the menu scrolls, and typing narrows it.
    static let rowsPerGroup = 8
    static let fileRows = 30

    /// The `/` menu: Commands (kind `command` and `agent`), Skills (kind `skill`) and Saved prompts,
    /// each ranked for `query`; empty groups are left out.
    static func slashGroups(
        query: String, commands: [ConversationCommand], savedPrompts: [ConversationSavedPrompt],
        skillsOnly: Bool = false, waiting: Set<String> = []
    ) -> [AgentChatMenuGroup] {
        func commandRows(_ kinds: Set<String>) -> [AgentChatMenuRow] {
            let matching = commands.filter { kinds.contains($0.kind) }
            return ChatFuzzyMatch.rank(
                matching, query: query, limit: rowsPerGroup, name: \.name, text: { "\($0.name) \($0.description)" }
            ).map { command in
                AgentChatMenuRow(
                    id: "\(command.kind):\(command.name)", title: "/\(command.name)", detail: command.description,
                    action: .command(name: command.name, hint: command.argumentHint.flatMap { $0.isEmpty ? nil : $0 }),
                    waits: waiting.contains(command.name) ? "after this turn" : nil)
            }
        }
        let skills = AgentChatMenuGroup(title: "Skills", rows: commandRows(["skill"]))
        if skillsOnly { return skills.rows.isEmpty ? [] : [skills] }
        let prompts = ChatFuzzyMatch.rank(
            savedPrompts, query: query, limit: rowsPerGroup, name: \.name, text: { "\($0.name) \($0.description)" }
        ).map { prompt in
            AgentChatMenuRow(
                id: "prompt:\(prompt.name)", title: "/\(prompt.name)", detail: "PurePoint · \(prompt.file)",
                action: .savedPrompt(body: prompt.body))
        }
        return [
            AgentChatMenuGroup(title: "Commands", rows: commandRows(["command", "agent"])),
            skills,
            AgentChatMenuGroup(title: "Saved prompts", rows: prompts),
        ].filter { !$0.rows.isEmpty }
    }

    /// Commands Codex refuses while a turn runs; the menu dims them with "after this turn".
    static func waitingCommands(_ snapshot: ConversationSnapshot?) -> Set<String> {
        guard let snapshot, snapshot.thread.driver == "codex", snapshot.isRunning else { return [] }
        return ["review", "compact", "plan", "fork", "init", "resume", "new"]
    }

    /// `/review` opens Review… when the agent takes review targets.
    static func opensReview(_ row: AgentChatMenuRow, capabilities: ConversationCapabilities) -> Bool {
        guard capabilities.reviewTargets, case .command("review", _) = row.action else { return false }
        return true
    }

    /// `/review` sent alone opens Review… too (as Windows); any other command, including the
    /// Codex terminal commands, goes to the agent, whose refusal names the equivalent.
    static func opensReview(sending text: String, capabilities: ConversationCapabilities) -> Bool {
        capabilities.reviewTargets && text.trimmingCharacters(in: .whitespacesAndNewlines) == "/review"
    }

    /// The `@` menu: project files ranked by name, then path.
    static func fileGroups(query: String, files: [ConversationFileEntry]) -> [AgentChatMenuGroup] {
        let rows = ChatFuzzyMatch.rank(files, query: query, limit: fileRows, name: \.name, text: \.relativePath).map {
            AgentChatMenuRow(
                id: "file:\($0.relativePath)", title: $0.name, detail: $0.directory,
                action: .file(path: $0.relativePath))
        }
        return rows.isEmpty ? [] : [AgentChatMenuGroup(title: "", rows: rows)]
    }

    static func rows(_ groups: [AgentChatMenuGroup]) -> [AgentChatMenuRow] { groups.flatMap(\.rows) }

    /// The highlighted row after moving by `delta`, wrapping at both ends.
    static func move(_ index: Int, by delta: Int, count: Int) -> Int {
        guard count > 0 else { return 0 }
        return ((index + delta) % count + count) % count
    }

    /// What choosing `row` inserts in place of the trigger.
    static func insertion(for row: AgentChatMenuRow) -> String {
        switch row.action {
        case .command(let name, _): return "/\(name) "
        case .savedPrompt(let body): return body
        case .file(let path): return "@\(path) "
        }
    }
}

nonisolated enum AgentChatMentions {
    /// The chosen mentions still in the text as "@path" followed by whitespace or the end, in
    /// the order chosen, once each.
    static func resolve(text: String, chosen: [String]) -> [ConversationMention] {
        var remaining = Set(matches(in: text, chosen: chosen).map(\.path))
        return chosen.compactMap { path in
            guard remaining.remove(path) != nil else { return nil }
            return ConversationMention(path: path)
        }
    }

    /// The UTF-16 ranges of each chosen "@path" token in the text, for the accent colour.
    static func ranges(in text: String, chosen: [String]) -> [NSRange] {
        matches(in: text, chosen: chosen).map(\.range)
    }

    private static func matches(in text: String, chosen: [String]) -> [(path: String, range: NSRange)] {
        guard !chosen.isEmpty, !text.isEmpty else { return [] }
        let string = text as NSString
        var result: [(path: String, range: NSRange)] = []
        for path in Set(chosen) {
            let token = "@" + path
            var search = NSRange(location: 0, length: string.length)
            while true {
                let found = string.range(of: token, options: [], range: search)
                guard found.location != NSNotFound else { break }
                if isBoundary(string, before: found.location), isBoundary(string, after: NSMaxRange(found)) {
                    result.append((path, found))
                }
                let next = NSMaxRange(found)
                search = NSRange(location: next, length: string.length - next)
            }
        }
        result.sort { lhs, rhs in
            if lhs.range.location == rhs.range.location { return lhs.range.length > rhs.range.length }
            return lhs.range.location < rhs.range.location
        }
        var previousEnd = 0
        return result.filter { match in
            guard match.range.location >= previousEnd else { return false }
            previousEnd = NSMaxRange(match.range)
            return true
        }
    }

    private static func isBoundary(_ string: NSString, before index: Int) -> Bool {
        index == 0 || isSpace(string.character(at: index - 1))
    }

    /// The end, whitespace, or punctuation that ends the sentence ("@a.md, then").
    private static func isBoundary(_ string: NSString, after index: Int) -> Bool {
        if index >= string.length || isSpace(string.character(at: index)) { return true }
        guard let scalar = Unicode.Scalar(string.character(at: index)), ",.;:!?)".unicodeScalars.contains(scalar)
        else { return false }
        return index + 1 >= string.length || isSpace(string.character(at: index + 1))
    }

    private static func isSpace(_ unit: UInt16) -> Bool {
        guard let scalar = Unicode.Scalar(unit) else { return false }
        return CharacterSet.whitespacesAndNewlines.contains(scalar)
    }
}

/// Minimal attribute updates needed to keep mention chip styling accurate in `NSTextStorage`
/// without rewriting the entire document on every keystroke.
nonisolated struct ChatComposerMentionStyleDiff: Equatable, Sendable {
    let clear: [NSRange]
    let apply: [NSRange]

    var isEmpty: Bool { clear.isEmpty && apply.isEmpty }

    /// Computes which ranges need mention styling removed vs applied.
    /// When neither `previous` nor `current` has mentions (the common typing path), returns empty
    /// so the text storage is never mutated. When typing away from existing mentions in a long
    /// draft, returns empty as well.
    static func compute(
        previous: [NSRange], current: [NSRange], textLength: Int, editedRange: NSRange? = nil
    ) -> ChatComposerMentionStyleDiff {
        guard textLength >= 0 else { return ChatComposerMentionStyleDiff(clear: [], apply: []) }
        let clampedCurrent = current.compactMap { clamp($0, length: textLength) }
        if previous.isEmpty && clampedCurrent.isEmpty {
            return ChatComposerMentionStyleDiff(clear: [], apply: [])
        }
        let clampedPrevious = previous.compactMap { clamp($0, length: textLength) }
        let clampedEdit = editedRange.flatMap { clamp($0, length: textLength) }

        if clampedPrevious == clampedCurrent {
            // Mentions did not move; only clear newly inserted text if it touched a previous
            // mention boundary (where NSTextStorage can inherit mention attributes).
            if let edit = clampedEdit,
                clampedPrevious.contains(where: { touches($0, edit) })
            {
                // Any unchanged mention overlapping the edited range (e.g. a whole-text
                // replacement or paste over existing mentions) must be re-applied after clearing.
                let overlapping = clampedCurrent.filter { overlaps(edit, $0) }
                let needsClear = !clampedCurrent.contains(where: { contains($0, edit) })
                return ChatComposerMentionStyleDiff(
                    clear: needsClear ? [edit] : [],
                    apply: overlapping)
            }
            return ChatComposerMentionStyleDiff(clear: [], apply: [])
        }

        let currentSet = Set(clampedCurrent)
        let previousSet = Set(clampedPrevious)

        var clear = clampedPrevious.filter { !currentSet.contains($0) }
        if let edit = clampedEdit,
            previous.contains(where: { touches($0, edit) })
                || clampedCurrent.contains(where: { touches($0, edit) })
        {
            clear.append(edit)
        }
        // Any current range overlapping a cleared range must be re-applied after clearing.
        let apply = clampedCurrent.filter { range in
            !previousSet.contains(range) || clear.contains(where: { overlaps($0, range) })
        }
        return ChatComposerMentionStyleDiff(clear: clear, apply: apply)
    }

    private static func clamp(_ range: NSRange, length: Int) -> NSRange? {
        guard range.location >= 0, range.location < length, range.length > 0 else { return nil }
        let end = min(length, range.location + range.length)
        guard end > range.location else { return nil }
        return NSRange(location: range.location, length: end - range.location)
    }

    private static func touches(_ a: NSRange, _ b: NSRange) -> Bool {
        a.location <= b.location + b.length && b.location <= a.location + a.length
    }

    private static func overlaps(_ a: NSRange, _ b: NSRange) -> Bool {
        a.location < b.location + b.length && b.location < a.location + a.length
    }

    private static func contains(_ outer: NSRange, _ inner: NSRange) -> Bool {
        inner.location >= outer.location && (inner.location + inner.length) <= (outer.location + outer.length)
    }
}

/// Which composer controls exist for this agent (CONV-005: hidden, never faked).
nonisolated struct AgentChatComposerGating: Equatable, Sendable {
    var attachments = false
    var modeChip = false
    var modelChip = false
    /// REQ-CHATUI-061: `set_effort` and the current model lists effort levels.
    var effortChip = false
    /// The ⚙ Options chip: the agent lists settings beyond model, mode and effort.
    var optionsChip = false
    var sendNow = false
    var stop = false

    init(snapshot: ConversationSnapshot?) {
        guard let snapshot else { return }
        let caps = snapshot.capabilities
        let session = snapshot.session
        attachments = caps.attachments
        modeChip = caps.setMode && !session.modes.isEmpty
        modelChip = caps.setModel && !session.models.isEmpty
        effortChip = caps.setEffort && !session.efforts.isEmpty
        optionsChip = !AgentChatOptionRow.rows(session.settings).isEmpty
        sendNow = caps.steer
        stop = caps.interrupt && snapshot.isRunning
    }

    /// The trailing button: Stop while a turn the agent can interrupt runs and nothing is typed
    /// (REQ-CHATUI-045); otherwise Send, which queues during a turn.
    func trailingButton(hasContent: Bool) -> AgentChatTrailingButton {
        stop && !hasContent ? .stop : .send
    }

    /// The chip's label for the confirmed value: the option's label, else its id.
    static func label(current: String?, options: [ConversationOption]) -> String? {
        guard let current, !current.isEmpty else { return nil }
        return options.first { $0.id == current }?.label ?? current
    }

    static func modelLabel(current: String?, options: [ConversationOption]) -> String {
        label(current: current, options: options) ?? "Model"
    }

    /// The effort chip's label: the confirmed (or staged Codex) level, else "Effort".
    static func effortLabel(current: String?, options: [ConversationOption]) -> String {
        label(current: current, options: options) ?? "Effort"
    }
}

/// Shift+Tab's mode step (KEY-A) in the agent's own order (`session.mode_cycle`).
nonisolated enum AgentChatModeCycle {
    /// The mode after `current` in `cycle`, wrapping; the first when `current` is not in it.
    /// Nil when the agent gives no order or there is nowhere else to go.
    static func next(current: String?, cycle: [String]) -> String? {
        guard !cycle.isEmpty else { return nil }
        guard let current, let index = cycle.firstIndex(of: current) else { return cycle[0] }
        let next = cycle[(index + 1) % cycle.count]
        return next == current ? nil : next
    }

    /// What the chip's change announces: "Mode: Plan".
    static func announcement(_ label: String) -> String { "Mode: \(label)" }
}

/// What a model change does to the effort chip, announced when it moves or hides the effort
/// ("Model: Opus 4.6. Effort: High", "Model: Haiku 4.5. Effort unavailable").
nonisolated enum AgentChatEffortAnnouncement {
    static func afterModelChange(
        from before: ConversationSessionInfo, to after: ConversationSessionInfo, canSetEffort: Bool
    ) -> String? {
        guard let model = after.currentModel, !model.isEmpty, model != before.currentModel else { return nil }
        let modelLabel = AgentChatComposerGating.modelLabel(current: model, options: after.models)
        func effort(_ session: ConversationSessionInfo) -> String? {
            guard canSetEffort, !session.efforts.isEmpty else { return nil }
            return AgentChatComposerGating.effortLabel(current: session.currentEffort, options: session.efforts)
        }
        let old = effort(before), new = effort(after)
        guard old != new else { return nil }
        guard let new else { return "Model: \(modelLabel). Effort unavailable" }
        return "Model: \(modelLabel). Effort: \(new)"
    }
}

/// One labelled row of the ⚙ Options popover, from a `SessionSetting`.
nonisolated struct AgentChatOptionRow: Equatable, Sendable, Identifiable {
    nonisolated enum Control: Equatable, Sendable {
        /// A pop-up menu: a choice with more options than fit side by side.
        case menu
        /// Side-by-side buttons; ←/→ move between them.
        case segmented
        /// A switch: `"true"` / `"false"`.
        case toggle
    }

    nonisolated struct Choice: Equatable, Sendable, Identifiable {
        let id: String
        let label: String
    }

    let id: String
    let label: String
    /// The agent's own words, such as why a setting is unavailable right now.
    let description: String?
    let control: Control
    let choices: [Choice]
    let current: String?

    /// Choices up to this many sit side by side; more become a menu.
    static let segmentedLimit = 4

    /// The rows for the agent's settings; a choice without choices or an unknown kind is left out.
    static func rows(_ settings: [ConversationSetting]) -> [AgentChatOptionRow] {
        settings.compactMap { setting in
            let description = setting.description.flatMap { $0.isEmpty ? nil : $0 }
            switch setting.kind {
            case "toggle":
                return AgentChatOptionRow(
                    id: setting.id, label: setting.label, description: description, control: .toggle, choices: [],
                    current: setting.current)
            case "choice" where !setting.choices.isEmpty:
                return AgentChatOptionRow(
                    id: setting.id, label: setting.label, description: description,
                    control: setting.choices.count <= segmentedLimit ? .segmented : .menu,
                    choices: setting.choices.map { Choice(id: $0.id, label: $0.label) }, current: setting.current)
            default:
                return nil
            }
        }
    }

    var isOn: Bool { current == "true" }

    /// The current value's label: the choice's, "On"/"Off" for a switch.
    var valueLabel: String? {
        if control == .toggle { return isOn ? "On" : "Off" }
        guard let current else { return nil }
        return choices.first { $0.id == current }?.label ?? current
    }

    /// The value `conversation_set_setting` sends for a switch.
    static func toggleValue(_ on: Bool) -> String { on ? "true" : "false" }

    /// "Sandbox: Read only", "Fast mode: On".
    func announcement(value: String) -> String {
        let label = control == .toggle
            ? (value == "true" ? "On" : "Off") : (choices.first { $0.id == value }?.label ?? value)
        return "\(self.label): \(label)"
    }
}

/// Posts what a VoiceOver user should hear after a change the screen does not otherwise say.
@MainActor
enum AgentChatAnnouncer {
    static func post(_ text: String) {
        AccessibilityNotification.Announcement(text).post()
    }
}

/// The red lines above the message box: the chat's error in the agent's or daemon's own words
/// (a Codex terminal command's refusal names its equivalent), then files that could not be added.
nonisolated enum AgentChatComposerErrors {
    static func lines(error: String?, dropErrors: [String]) -> [String] {
        let error = error?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let drops = dropErrors.joined(separator: "\n")
        return [error, drops].filter { !$0.isEmpty }
    }
}

nonisolated enum AgentChatTrailingButton: Equatable, Sendable { case send, stop }

nonisolated enum AgentChatSendRule {
    /// Sendable: text or an attachment, with all selected attachments uploaded (REQ-CHATUI-039).
    static func canSend(text: String, attachmentCount: Int, hasUnreadyAttachments: Bool) -> Bool {
        guard !hasUnreadyAttachments else { return false }
        return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || attachmentCount > 0
    }

    /// The argument hint shown after "/name " until the person types past it.
    static func argumentHint(text: String, commands: [ConversationCommand]) -> String? {
        guard text.hasPrefix("/"), text.hasSuffix(" ") else { return nil }
        let name = String(text.dropFirst().dropLast())
        guard !name.isEmpty, !name.contains(where: \.isWhitespace) else { return nil }
        return commands.first { $0.name == name }?.argumentHint.flatMap { $0.isEmpty ? nil : $0 }
    }

    /// An image's media type from its file extension.
    static func mime(forFileName name: String) -> String {
        switch (name as NSString).pathExtension.lowercased() {
        case "png": return "image/png"
        case "jpg", "jpeg": return "image/jpeg"
        case "gif": return "image/gif"
        case "webp": return "image/webp"
        case "heic": return "image/heic"
        case "tif", "tiff": return "image/tiff"
        case "bmp": return "image/bmp"
        default: return "application/octet-stream"
        }
    }
}

/// An image added to the draft: uploading, uploaded, or failed.
struct AgentChatPendingAttachment: Identifiable, Equatable {
    enum State: Equatable {
        case uploading
        case uploaded(ConversationAttachment)
        case failed
    }

    let id = UUID()
    let name: String
    let localURL: URL
    var state: State = .uploading

    var uploaded: ConversationAttachment? {
        if case .uploaded(let attachment) = state { return attachment }
        return nil
    }
}

/// Keeps uploaded files and chosen mentions until the host accepts the draft.
@MainActor
@Observable
final class AgentChatComposerDraft {
    var attachments: [AgentChatPendingAttachment] = []
    var mentions: [String] = []
    private(set) var isSending = false
    var isImportingDrop = false

    func canSend(text: String, includesAttachments: Bool) -> Bool {
        let selected = includesAttachments ? attachments : []
        let uploaded = selected.compactMap(\.uploaded)
        return !isSending && !isImportingDrop && AgentChatSendRule.canSend(
            text: text, attachmentCount: uploaded.count, hasUnreadyAttachments: uploaded.count < selected.count)
    }

    func submit(
        text: Binding<String>, includesAttachments: Bool,
        send: (String, [ConversationAttachment], [ConversationMention]) async -> Bool
    ) async -> Bool {
        let original = text.wrappedValue
        guard canSend(text: original, includesAttachments: includesAttachments) else { return false }
        let message = original.trimmingCharacters(in: .whitespacesAndNewlines)
        let selected = includesAttachments ? attachments : []
        let uploaded = selected.compactMap(\.uploaded)

        isSending = true
        defer { isSending = false }
        let named = AgentChatMentions.resolve(text: message, chosen: mentions)
        guard await send(message, uploaded, named) else { return false }

        let sentIDs = Set(selected.map(\.id))
        attachments.removeAll { sentIDs.contains($0.id) }
        if text.wrappedValue == original {
            text.wrappedValue = ""
            mentions = []
        }
        return true
    }
}

/// The composer's menu chips, in the order their labels give way when the pane is narrow: the
/// mode label truncates first, then effort, and the model label last. The row stays on one line;
/// icons, chevrons, Options, attach and Send keep their size.
nonisolated enum AgentChatComposerChipKind: CaseIterable, Sendable {
    case mode, effort, model

    /// SwiftUI offers the row's width to higher priorities first, so the lowest truncates first.
    var layoutPriority: Double {
        switch self {
        case .mode: 0
        case .effort: 1
        case .model: 2
        }
    }
}
