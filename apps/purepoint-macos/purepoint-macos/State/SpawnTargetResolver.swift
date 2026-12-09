import Foundation

struct SpawnTarget {
    let root: Bool
    let worktree: String?
    let parentWorktreeId: String?
}

enum SpawnTargetResolver {
    static func worktreeId(
        for selection: SidebarSelection?, worktreeIdForWorkspace: (String) -> String?
    ) -> String? {
        switch selection {
        case .worktree(let id, _): return id
        case .workspace(let id): return worktreeIdForWorkspace(id)
        case nil, .nav, .project, .projectGroup, .channel, .environment: return nil
        }
    }

    static func resolve(
        isWorktree: Bool,
        selection: SidebarSelection?,
        worktreeIdForWorkspace: (String) -> String?
    ) -> SpawnTarget {
        let id = worktreeId(for: selection, worktreeIdForWorkspace: worktreeIdForWorkspace)
        if isWorktree { return SpawnTarget(root: false, worktree: nil, parentWorktreeId: id) }
        return SpawnTarget(root: id == nil, worktree: id, parentWorktreeId: nil)
    }
}
