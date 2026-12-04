import Foundation
import Testing

@testable import PurePoint

@Suite
struct SpawnTargetResolverTests {

    private func resolve(
        isWorktree: Bool = false,
        selection: SidebarSelection? = nil,
        knownWorktrees: [String: String] = [:]
    ) -> SpawnTarget {
        SpawnTargetResolver.resolve(
            isWorktree: isWorktree,
            selection: selection,
            worktreeIdForWorkspace: { knownWorktrees[$0] }
        )
    }

    @Test func isWorktreeReturnsNonRootWithNilWorktree() {
        let target = resolve(isWorktree: true)
        #expect(target.root == false)
        #expect(target.worktree == nil)
    }

    @Test func givenWorktreeActionOnAWorktreeShouldSpawnAChild() {
        let target = resolve(isWorktree: true, selection: .worktree("wt1"))
        #expect(target.root == false)
        #expect(target.worktree == nil)
        #expect(target.parentWorktreeId == "wt1")
    }

    @Test func givenWorktreeActionOnAnAgentShouldUseItsOwningWorktree() {
        let target = resolve(
            isWorktree: true, selection: .workspace("ws-1"), knownWorktrees: ["ws-1": "wt-parent"])
        #expect(!target.root)
        #expect(target.worktree == nil)
        #expect(target.parentWorktreeId == "wt-parent")
    }

    @Test func worktreeSelectionReturnsWorktreeId() {
        let target = resolve(selection: .worktree("wt1"))
        #expect(target.root == false)
        #expect(target.worktree == "wt1")
    }

    @Test func workspaceSelectionInWorktreeSpawnsIntoThatWorktree() {
        let target = resolve(
            selection: .workspace("ws-1"),
            knownWorktrees: ["ws-1": "wt-matched"]
        )
        #expect(target.root == false)
        #expect(target.worktree == "wt-matched")
        #expect(target.parentWorktreeId == nil)
    }

    @Test func workspaceSelectionInProjectRootSpawnsAtRoot() {
        let target = resolve(selection: .workspace("ws-1"))
        #expect(target.root == true)
        #expect(target.worktree == nil)
    }

    @Test func nilSelectionReturnsRoot() {
        let target = resolve()
        #expect(target.root == true)
        #expect(target.worktree == nil)
    }

    @Test func navSelectionReturnsRoot() {
        let target = resolve(selection: .nav(.dashboard))
        #expect(target.root == true)
        #expect(target.worktree == nil)
    }

    @Test func projectSelectionReturnsRoot() {
        let target = resolve(selection: .project("/some/path"))
        #expect(target.root == true)
        #expect(target.worktree == nil)
    }
}
