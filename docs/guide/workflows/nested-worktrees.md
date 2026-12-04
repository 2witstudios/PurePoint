# Nested worktrees and pull requests

Use a parent worktree for a long-lived integration branch. Create a child for
each change you want to review and test independently. Each child starts at its
parent branch's latest committed tip. Uncommitted changes in the parent stay in
that checkout.

## Create a child

Choose **Worktree** from the **+** on the parent worktree or one of its agents,
or press **Cmd+N** inside its workspace. The palette shows the destination.
Once created, the branch has its own row below the parent. Use the same action
on a child to create another level. The hierarchy belongs to the daemon that
hosts the checkouts, so clients connected to that host see the same tree.

From a managed local checkout, `pu spawn "Build the first slice" --name feature-part1`
uses that checkout as the parent. Use `--parent-worktree <id>` for an explicit
parent, including remote spawns. Use `--top-level` to create a project-level
worktree from inside one. `--base` by itself creates a top-level worktree with
that Git base. `--worktree <id>` joins an existing checkout.

## Review and integrate

1. Publish the parent branch to the repository that will host the child PR.
2. In the child checkout, run `pu worktree-base --json`. Use its `base_branch`
   as the PR base. For example, run `gh pr create --base pu/featurebranch` for
   a child of `pu/featurebranch` with that recorded base.
3. Verify the live base and head with `pu worktree-base --verify-pr <number>`.
   Resolve a mismatch before handing off or merging. Required checks and review
   rules must cover the receiving branch. GitHub Actions branch filters on
   `pull_request` match the receiving branch.
4. Merge the reviewed child PR into its parent using the repository's normal
   merge policy. In the parent checkout, check `git status --short` and
   `git branch --show-current`. With a clean checkout on the expected branch,
   run `git pull --ff-only origin pu/featurebranch`. A divergent branch requires
   resolving that divergence before you can fast-forward.

Removing a parent with registered children is refused. Remove finished
descendants first. Bulk cleanup visits child checkouts before their parents.

## Upgrade an existing project

Quit all PurePoint apps and stop all PurePoint daemons that manage the project on
its host before applying the migration. Run the updated CLI in the primary
project checkout. Preview with
`pu migrate-worktrees`. This reports candidates based on recorded Git bases
and preserves unresolved bases. To correct an old relationship, repeat
`--parent CHILD=PARENT` with worktree IDs. Use `--parent CHILD=root` to keep a
worktree at the project level.

When the preview looks right, run the same command with `--apply`. The command
moves version 1 to `.pu/manifest.v1.json.bak` and publishes
`.pu/manifest-v2.json`. A guard link reserves the old filename so a previous
release cannot reinitialize the project. Agent IDs, worktree paths and checkout contents stay
intact. Restart clients and the daemon on the same release. An interrupted
migration can resume from the backup by repeating `--apply`.

To roll back before doing any v2 work, stop all versions and move
`.pu/manifest-v2.json` aside. Remove the guard link at `.pu/manifest.json`
and restore the backup to that path before launching the older app. The backup
contains pre-upgrade state.
