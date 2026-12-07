import Foundation

/// Each worktree's review (`DiffState`) visited this session (PERF-NAV-4), so a revisit shows
/// the last result at once and refreshes in place, and a parent view re-evaluating builds no
/// git services or review state.
@MainActor
final class WorktreeReviewCache {
    private let cache: LRUCache<String, DiffState>

    init(capacity: Int = 8) {
        cache = LRUCache(capacity: capacity) { $0.stopWatching() }
    }

    func state(for worktree: WorktreeModel, host: any ProjectHost) -> DiffState {
        state(id: worktree.id, path: worktree.path, host: host)
    }

    /// Keyed by host, id and path: a worktree moved on disk, or one on another machine, is another review.
    func state(id: String, path: String, host: any ProjectHost) -> DiffState {
        cache.value(for: [host.identity, id, path].joined(separator: "\u{0}")) { DiffState(host: host) }
    }
}
