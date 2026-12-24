import Foundation
import Observation

/// One chat's triggers as the header and its panel show them. Status brings the counts; the list is
/// read while the panel is open, again whenever its revision changes, and when a pull request's
/// events are offered.
@MainActor
@Observable
final class AgentChatTriggers {
    /// The daemon that owns the chat, whichever machine that is.
    struct Source {
        var ask: (AgentTriggersRequest) async throws -> AgentTriggers
        var presets: () async throws -> [TriggerPreset]
        var commitChecks: (CommitChecksRequest) async throws -> CommitChecks
    }

    /// Nil hides the control: a terminal, or a daemon that has no triggers.
    private(set) var summary: TriggerSummary?
    private(set) var list: AgentTriggers?
    private(set) var presets: [TriggerPreset] = []
    /// Why the last request failed, in the daemon's words.
    private(set) var error: String?
    /// A change is on its way; another waits for it.
    private(set) var isChanging = false

    @ObservationIgnored private let source: Source
    /// Counts answers, so a read that started before a change can't undo it.
    @ObservationIgnored private var answers = 0

    let checks: CommitChecksState

    init(source: Source) {
        self.source = source
        checks = CommitChecksState(ask: source.commitChecks)
    }

    /// What status last said. One read before the last change here is out of date.
    func show(_ summary: TriggerSummary?) {
        guard self.summary != summary else { return }
        if let summary, let shown = self.summary, summary.revision < shown.revision { return }
        self.summary = summary
        if summary == nil { list = nil }
        if summary?.offerPrEvents == true { Task { await load() } }
    }

    /// The pull request whose events are offered. The list has the last word: status may be from
    /// before the offer was answered.
    var offer: PullRequestLink? {
        guard summary?.offerPrEvents == true, let list, list.offerPrEvents else { return nil }
        return list.pullRequest
    }

    /// Reads the list again.
    func load() async {
        let before = answers
        do {
            let next = try await source.ask(.get)
            if before == answers, !Task.isCancelled { accept(next) }
        } catch {
            if before == answers, !Task.isCancelled { self.error = error.localizedDescription }
        }
    }

    func loadPresets() async {
        do { presets = try await source.presets() } catch {
            if !Task.isCancelled { self.error = error.localizedDescription }
        }
    }

    /// Makes a change; false, with `error` saying why, when the daemon refused it.
    @discardableResult
    func change(_ request: AgentTriggersRequest) async -> Bool {
        guard !isChanging else { return false }
        isChanging = true
        defer { isChanging = false }
        do {
            accept(try await source.ask(request))
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }

    func clearError() { error = nil }

    private func accept(_ next: AgentTriggers) {
        answers += 1
        list = next
        summary = next.summary
        error = nil
    }
}
