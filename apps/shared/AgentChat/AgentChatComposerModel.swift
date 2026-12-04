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
        skillsOnly: Bool = false
    ) -> [AgentChatMenuGroup] {
        func commandRows(_ kinds: Set<String>) -> [AgentChatMenuRow] {
            let matching = commands.filter { kinds.contains($0.kind) }
            return ChatFuzzyMatch.rank(
                matching, query: query, limit: rowsPerGroup, name: \.name, text: { "\($0.name) \($0.description)" }
            ).map { command in
                AgentChatMenuRow(
                    id: "\(command.kind):\(command.name)", title: "/\(command.name)", detail: command.description,
                    action: .command(name: command.name, hint: command.argumentHint.flatMap { $0.isEmpty ? nil : $0 }))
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

/// Which composer controls exist for this agent (CONV-005: hidden, never faked).
nonisolated struct AgentChatComposerGating: Equatable, Sendable {
    var attachments = false
    var modeChip = false
    var modelChip = false
    var sendNow = false
    var stop = false

    init(snapshot: ConversationSnapshot?) {
        guard let snapshot else { return }
        let caps = snapshot.capabilities
        let session = snapshot.session
        attachments = caps.attachments
        modeChip = caps.setMode && !session.modes.isEmpty
        modelChip = caps.setModel && !session.models.isEmpty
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
