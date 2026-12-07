import Foundation

/// The workspace sidebar's Files/Changes state for each root visited this session (PERF-NAV-3).
///
/// One `WorkspaceFilesState` per host and root: a revisit shows its last rows, tab and expanded
/// items on the first frame, then the mounted sidebar refreshes it in the background. Entries
/// are inert while not shown — polling lives in the sidebar's `observe()` task.
@MainActor
final class WorkspaceFilesCache {
    private let cache: LRUCache<String, WorkspaceFilesState>

    init(capacity: Int = 8) {
        cache = LRUCache(capacity: capacity) { $0.fileTree.stopWatching() }
    }

    func state(rootPath: String, host: any ProjectHost) -> WorkspaceFilesState {
        cache.value(for: WorkspaceFilesState.identity(rootPath: rootPath, host: host)) {
            WorkspaceFilesState(rootPath: rootPath, host: host)
        }
    }
}
