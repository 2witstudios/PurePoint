# Nested worktrees and pull requests

Use a parent worktree for a long-lived integration branch. Create a child for
each change you want to review and test independently. Each child starts at its
parent branch's latest committed tip. Uncommitted changes in the parent stay in
that checkout.

## Upgrade projects from before v0.14.0

Projects with a version 1 manifest need a one-time conversion to use nested
worktrees. Upgrade PurePoint, the CLI and the daemon on the machine that owns
the checkouts first. Stop any older app or daemon that can still write the project
manifests before applying the conversion.

From that machine, preview the registered local projects and review the reports
before applying the batch.

```sh
pu migrate-worktrees --all
pu migrate-worktrees --all --apply
```

For one project, run `pu migrate-worktrees` from its root, or use
`pu --project PATH migrate-worktrees` on the owning host. The preview proposes
parents from recorded Git bases and lists unresolved bases. To correct a
relationship, repeat `--parent CHILD=PARENT` with worktree IDs in the
single-project command. Use `--parent CHILD=root` to keep a worktree at the
project level. Once the preview looks right, repeat the command with `--apply`.
The original v0.14.0 CLI supports these single-project commands.

The command backs up the version 1 manifest at `.pu/manifest.v1.json.bak` and
publishes `.pu/manifest-v2.json`. A guard link reserves the old filename so a
previous release cannot reinitialize the project. Agent IDs, worktree paths and
checkout contents stay intact. Repeat `--apply` to resume an interrupted migration
from its backup.

The command leaves the daemon's running state alone. A compatible daemon can read
the converted worktrees immediately. If saved agents or held messages need
startup recovery, **relaunch once after converting all affected projects on that
host**. Quit and reopen the desktop app once, or run `pu daemon stop` followed
by `pu daemon start` once on a standalone host. A preview leaves recovery
unchanged. If a retry finds the project already converted and startup recovery
is still pending, complete that same one-time relaunch after the batch. If
recovery already ran, you're done.

To roll back before doing any v2 work, stop all versions and move
`.pu/manifest-v2.json` aside. Remove the guard link at `.pu/manifest.json`
and restore the backup to that path before launching the older app. The backup
contains pre-upgrade state.

## Create a child

Select the parent worktree or one of its agents, or press **Cmd+N** inside its
workspace, then choose **Child Worktree**. The row names the branch the child
starts from. **Worktree** always creates a top-level worktree, so making several
in a row keeps them as siblings even though the selection moves into each one
you make. Once created, the branch has its own row below the parent. Select a
child to create another level. The hierarchy belongs to the daemon that hosts
the checkouts, so clients connected to that host see the same tree.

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
