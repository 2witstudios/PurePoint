# Worktree Management

**Maturity: SEED** | ID Prefix: WT | Dependencies: none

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
1. Kill all agents running in the worktree
2. Remove git worktree directory
3. Remove the worktree entry from the manifest. If this fails, report partial removal and defer branch cleanup until a retry.
4. Delete the local branch
5. Attempt remote branch deletion only for `delete_worktree`

**Stale cleanup:** Stale worktree cleanup on spawn implemented in engine — removes orphaned worktree directories.

**Build caches (implemented 2026-10-12):** Agents spawned or resumed in a worktree get `CARGO_TARGET_DIR=<worktree>/target`, overriding any inherited value, so their Rust builds are isolated per worktree and the cache is deleted with the worktree (`git worktree remove --force` takes untracked files). Root agents keep the project's own target dir. The daemon sweeps at startup and every 30 minutes: it removes `purepoint-*-target` Cargo caches in `/tmp` and `$TMPDIR` (the old per-agent convention) once nothing has been written to them for 6 hours; when free space on `/` is under 20 GiB the idle limit drops to 30 minutes and idle `<worktree>/target` caches of registered projects are removed too. A dir is only removed if it carries Cargo's `CACHEDIR.TAG` or `.rustc_info.json`, is not a symlink, and no process holds an flock on any of its `.cargo-lock` files.

**Shared access:** A worktree supports multiple agents. Removal waits for in-flight spawns to register before taking its agent snapshot and refuses new spawns while removal holds the worktree. An existing-worktree spawn requires a current manifest entry and directory.

## Owner Decision

! [WT-002] Offer a local-only removal for one exact worktree on its owning machine — people can reclaim local disk and keep a published branch. The owner decided this scope independently of the broader cleanup policy, which remains at SEED.

- REQ-WT-001: Given a user choosing Remove Locally Only in the macOS, shared iPad, Windows or paired iPhone workspace sidebar, should confirm that running agents will stop and that unsaved changes and local-only commits may be lost. On confirmation, remove the worktree directory and local branch and keep the remote branch. Cancel should send no mutation. The paired phone requires the existing Full access grant and offers local-only worktree removal.
- REQ-WT-002: Given an unsupported daemon or a removal that fails, disconnects or is retried, should report refusal or failure and keep any retry local-only. Where remote removal already exists, keep it explicitly labeled. The CLI supports `pu clean --worktree <id> --local-only` and `pu clean --all --local-only`. Without the flag, the CLI uses its existing remote-inclusive removal.

## Open Questions

? [WT-001] How should worktree cleanup be triggered — on agent completion, on explicit user command, or on a TTL basis?
(Partial answer: stale cleanup on spawn is implemented. Explicit delete via sidebar context menu exists.)
