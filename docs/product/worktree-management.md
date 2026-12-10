# Worktree Management

**Maturity: EXPLORING** | ID Prefix: WT | Dependencies: none

## Purpose

Git worktree creation, tracking, merging, and cleanup. Each unit of work gets an isolated worktree on a `pu/{name}` branch.

## Conceptual Model

```
Worktree lifecycle: active → merging → merged | failed | cleaned
Branch naming: pu/{worktree-name}
Location: {project_root}/.pu/worktrees/{worktree-id}/  (e.g. .pu/worktrees/wt-abc12345/)
```

## Research Notes

**WT-002 removal scope:** The existing `delete_worktree` request includes a soft-failing push to delete the branch from `origin`. Serde rejects an unknown request type on older daemons, while a new field on `delete_worktree` could be ignored and leave the push active. A distinct `delete_worktree_local` request can share the existing filesystem removal and lock retry path while omitting all remote Git operations.

**Delete operation sequence:**
1. Kill all agents running in the worktree, as one batch
2. Move the worktree directory into `<project>/.pu/trash/<id>-<ms>` (a rename on the same volume; the trash holds a `.gitignore` of `*`) and unregister it from git alone: remove the admin dir its `.git` file names, after checking that dir is in this repository's `.git/worktrees/` and points back at this worktree. A repo-wide `git worktree prune` is not used, because it would also forget the user's own worktrees that are missing for now (an unmounted disk) and leave their branches unprotected. A locked worktree stays registered, so its branch is not deleted (`branch_deleted: false`) until it is unlocked. If the rename fails (cross-device, permissions, a file held open on Windows), remove it in place as before: `git worktree remove --force`, then `fs_retry::remove_dir_all` and `git worktree prune`.
3. Remove the worktree entry from the manifest and push a status update, so the row goes at once. If the manifest write fails, report partial removal and defer branch cleanup until a retry.
4. Delete the local branch
5. Attempt remote branch deletion only for `delete_worktree`
6. Reply. The trashed files are deleted in the background, one deletion at a time; the daemon also empties every registered project's trash at startup, finishing a deletion a previous daemon was stopped in the middle of (PERF-AG-7).

**Stale cleanup:** Stale worktree cleanup on spawn implemented in engine — removes orphaned worktree directories.

**Build caches (implemented 2026-10-12):** Agents spawned or resumed in a worktree get `CARGO_TARGET_DIR=<worktree>/target`, overriding any inherited value, so their Rust builds are isolated per worktree and the cache is deleted with the worktree (the whole directory, untracked files included, goes to the trash and is deleted in the background). Root agents keep the project's own target dir. The daemon sweeps at startup and every 30 minutes: it removes `purepoint-*-target` Cargo caches in `/tmp` and `$TMPDIR` (the old per-agent convention) once nothing has been written to them for 6 hours; when free space on `/` is under 20 GiB the idle limit drops to 30 minutes and idle `<worktree>/target` caches of registered projects are removed too. A dir is only removed if it carries Cargo's `CACHEDIR.TAG` or `.rustc_info.json`, is not a symlink, and no process holds an flock on any of its `.cargo-lock` files.

**Shared access:** A worktree supports multiple agents. Removal waits for in-flight spawns to register before taking its agent snapshot and refuses new spawns while removal holds the worktree. An existing-worktree spawn requires a current manifest entry and directory.

#### [WT-003] Nested worktrees and child PRs

A long-lived integration worktree lets several changes get individual reviews and CI runs before the larger effort is ready for its own PR. Each slice starts from the integration branch and merges back into it. Slices can be siblings, and a slice can itself host smaller changes.

**Current behavior.** The [manifest](../../crates/pu-core/src/types/manifest.rs) indexes every worktree by ID. [Empty worktree creation](../../crates/pu-engine/src/engine/worktree_ops.rs) and [agent spawn](../../crates/pu-engine/src/engine/spawn.rs) accept a Git base and otherwise start from the primary checkout's HEAD. The daemon saves that base and [uses it when computing diffs](../../crates/pu-engine/src/engine/status.rs). The [Apple sidebar](../../apps/purepoint-macos/purepoint-macos/Models/SidebarItem.swift) and [Windows sidebar](../../apps/purepoint-windows/ui/src/model/sidebarItem.ts) put every worktree directly under its project. Apple Cmd+N captures the selection, but the [empty worktree request](../../apps/purepoint-macos/purepoint-macos/State/ProjectState.swift) omits it. The CLI resolves the owning project through `PU_PROJECT_ROOT` and currently forwards only an explicit `--base`. The paired phone also needs the parent edge in the daemon inventory and bridge projection for its workspace view.

**Proposed model.** Store a required, nullable `parentWorktreeId` in a new manifest version. Keep the worktree map keyed by ID and derive the recursive sidebar from the edges. A branch name can change, and worktrees can share a Git merge base, so neither is a reliable primary key for this relationship. The daemon should resolve a requested parent on the same project and host, verify its checked-out branch, and create the child at the parent branch's committed tip. Save the parent ID and Git base together. Use that base for the child diff and PR target. Keep all checkouts as siblings under `.pu/worktrees` so Git checkout removal, watchers, and caches retain their existing physical boundary. A name such as `pu/featurebranch-part1` can help people navigate. A scratch Git repo confirmed that `pu/featurebranch/part1` conflicts with the existing `pu/featurebranch` ref, and that two sibling branches can share the same merge base as their intended parent. [Git worktree](https://git-scm.com/docs/git-worktree).

**Creation and sync.** In Cmd+N, offer two actions. **Worktree** always creates a top-level worktree, whatever is selected. **Child Worktree** creates under the selected worktree, using the selected workspace's owning worktree when appropriate, and is offered only while there is one. Other agent actions can still join the selected worktree. Capture the parent ID when the palette opens and reject a stale parent on submit. Use one creation rule for empty worktrees, new-worktree agent spawns, and sidebar entry points. For local CLI spawns, use the registered checkout of the caller as the default parent and support an explicit parent ID for remote or scripted calls. The existing `--worktree` continues to mean join an existing checkout. An explicit Git base that conflicts with an explicit parent should fail with a clear error. All viewers of the same hosted workspace receive the relationship from its daemon. Separate clones can share branch refs through Git and have independent worktree IDs.

**Why two actions.** One Worktree action whose parent followed the selection failed in use. Creating a worktree selects it, and so does spawning an agent into a new one, so the next Worktree created in a row became a child of the one just made. People creating several top-level worktrees in a row had to move the selection back each time. A switch inside the name step was rejected because it hides the choice until after the row is chosen and needs a new control in each client's palette. A choice after creating was rejected because the parent fixes the child's base branch at creation. Two rows keep the pre-nesting meaning of Worktree, and typing "worktree" ranks it above Child Worktree.

**Migration.** PurePoint v0.14.0 introduced the version 2 project manifest. The updated `pu migrate-worktrees` previews one project on its owning host, or projects in the host's default local registry with `--all`. It proposes a parent only when the recorded v1 `baseBranch` resolves unambiguously to another managed worktree. Check for missing IDs, self-links and cycles. Preserve unresolved Git bases and list them in the preview, with explicit overrides for relationships users can confirm in a single project. Preserve IDs, paths, agent state and checkout contents. Upgrade the host and retire older writers before using `--apply`. Move `.pu/manifest.json` to the v1 backup and publish `.pu/manifest-v2.json` atomically under the shared lock. Reserve the old pathname with a guard link that resolves to no file, preventing old init from recreating the manifest and old create from touching Git.

The migration leaves the daemon's running state alone. A compatible daemon can read the converted worktrees immediately. When a command converts any projects, give one advisory for the operator to relaunch after the entire host batch if saved agents or held messages need startup recovery. Previews and retries that convert no projects omit the advisory. An already-converted result confirms the manifest format, so any pending recovery from the earlier conversion remains a separate operator step after the batch.

**PR review and lifecycle.** Publish the integration branch before opening a child PR. The PR and handoff workflows need to use and verify the resolved child base. Their current guidance defaults to the repository default branch and assumes merges go into main. This repo's Rust, macOS and Windows `pull_request` triggers already admit a feature-branch base, subject to their existing filters. Required checks and review rules still need to cover the integration branch. After a child merges remotely, the parent checkout can explicitly fast-forward when clean and safe. A dirty or divergent checkout needs a visible status. Treat an open PR's remote base as separately observable so external retargets can be surfaced before merge. Parent removal should refuse while registered children exist, with bulk cleanup operating leaf first. A concurrent child create and parent removal must resolve before either can leave a dangling parent ID. [GitHub CLI PR base](https://cli.github.com/manual/gh_pr_create), [GitHub Actions pull request triggers](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull_request).

**Fetch-first base (protocol 24).** A new top-level worktree or new-worktree spawn can ask the daemon to fetch its base first (`fetch_base`, `pu spawn --fetch`). The daemon fetches the base branch from the identifying remote (`origin`, else the only remote, else the default branch's remote) and branches from the remote-tracking ref. A failed fetch creates nothing and reports the reason and the local tip; the client retries with `allow_local_base` to branch from the local base. Child worktrees keep branching from their parent's tip and ignore both flags. See [ipc-api.md](../architecture/ipc-api.md).

## Owner Decision

! [WT-002] Offer a local-only removal for one exact worktree on its owning machine — people can reclaim local disk and keep a published branch. The owner decided this scope independently of the broader cleanup policy, which remains at SEED.

- REQ-WT-001: Given a user choosing Remove Locally Only in the macOS, shared iPad, Windows or paired iPhone workspace sidebar, should confirm that running agents will stop and that unsaved changes and local-only commits may be lost. On confirmation, remove the worktree directory and local branch and keep the remote branch. Cancel should send no mutation. The paired phone requires the existing Full access grant and offers local-only worktree removal.
- REQ-WT-002: Given an unsupported daemon or a removal that fails, disconnects or is retried, should report refusal or failure and keep any retry local-only. Where remote removal already exists, keep it explicitly labeled. The CLI supports `pu clean --worktree <id> --local-only` and `pu clean --all --local-only`. Without the flag, the CLI uses its existing remote-inclusive removal.

! [WT-003] Persist the managed parent and use its verified Git branch for the child checkout and PR target — a long-lived integration worktree can receive independently reviewed siblings and display them under the branch they integrate into. [Approved slice plan](https://pagespace.ai/dashboard/nmyzsuuo4kc1u4y2e9vsndft/umo9s4m4arhi53j58xn8t0l9).

- REQ-WT-003: Given Cmd+N or a sidebar add control from any selection, should offer Worktree and create a top-level worktree. Given a worktree or one of its agent workspaces is selected, should also offer Child Worktree labeled with the parent branch, create it under that worktree when chosen, and display the created child below the owning worktree.
- REQ-WT-004: Given a version 1 project, should preview and apply a one-time manifest conversion using explicit Git-base evidence or user-supplied parent IDs, preserving existing checkouts and agents. Given `--all`, should use the owning host's default local registry. Given a command that converts any project, should advise one operator relaunch after the batch if startup recovery is needed. Given a preview or retry that converts no projects, should omit the advisory and leave any previous recovery pending.
- REQ-WT-005: Given a managed child, should expose the receiving Git branch for diffs and pull requests and protect registered descendants during parent removal.

## Open Questions

? [WT-001] How should worktree cleanup be triggered — on agent completion, on explicit user command, or on a TTL basis?
(Partial answer: stale cleanup on spawn is implemented. Explicit delete via sidebar context menu exists.)

? [WT-004] Should a future version let users explicitly reparent an existing managed checkout or propagate an external branch rename to its descendants and open PRs?
