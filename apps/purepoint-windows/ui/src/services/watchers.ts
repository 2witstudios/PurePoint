// Front end of the project watchers (WIN-5.6): `src-tauri/src/watchers/`, ported from
// Services/{ManifestWatcher,WorktreeWatcher,FileTreeWatcher,MachineRegistryWatcher}.swift.
// Each `watch*` call starts a debounced backend watcher and resolves to its id; the backend
// raises one Tauri event per write burst, which the `on*` listeners receive.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { Request, Response } from '../protocol';

export type WatchId = number;

export const WATCHER_EVENTS = {
  manifest: 'manifest-changed',
  worktrees: 'worktrees-changed',
  fileTree: 'file-tree-changed',
  machines: 'machines-changed',
} as const;

export interface ManifestChanged {
  projectRoot: string;
}

export interface WorktreesChanged {
  worktreePath: string;
}

export interface FileTreeChanged {
  root: string;
  /** Changed paths under `root` (at most 256; hidden names such as `.git` excluded). */
  paths: string[];
}

/** What `watchers_release` returns. */
export interface Released {
  token: number;
  /** How many watchers were stopped. */
  released: number;
}

/** Watches `<projectRoot>\.pu\manifest-v2.json` (ProjectState refreshes on change). */
export function watchManifest(projectRoot: string): Promise<WatchId> {
  return invoke<WatchId>('watch_manifest', { projectRoot });
}

/** Watches a worktree's git metadata: HEAD, index and refs (DiffState refreshes). */
export function watchWorktree(worktreePath: string): Promise<WatchId> {
  return invoke<WatchId>('watch_worktree', { worktreePath });
}

/** Watches a file-tree root recursively (FileTreeState refreshes). */
export function watchFileTree(root: string): Promise<WatchId> {
  return invoke<WatchId>('watch_file_tree', { root });
}

/** Watches `%USERPROFILE%\.pu\machines.json` (AppState reloads machines). */
export function watchMachines(): Promise<WatchId> {
  return invoke<WatchId>('watch_machines');
}

/** Stops a watcher; resolves false for an unknown id. */
export function unwatch(id: WatchId): Promise<boolean> {
  return invoke<boolean>('unwatch', { id });
}

export function onManifestChanged(handler: (event: ManifestChanged) => void): Promise<UnlistenFn> {
  return listen<ManifestChanged>(WATCHER_EVENTS.manifest, (event) => {
    handler(event.payload);
  });
}

export function onWorktreesChanged(
  handler: (event: WorktreesChanged) => void,
): Promise<UnlistenFn> {
  return listen<WorktreesChanged>(WATCHER_EVENTS.worktrees, (event) => {
    handler(event.payload);
  });
}

export function onFileTreeChanged(handler: (event: FileTreeChanged) => void): Promise<UnlistenFn> {
  return listen<FileTreeChanged>(WATCHER_EVENTS.fileTree, (event) => {
    handler(event.payload);
  });
}

export function onMachinesChanged(handler: () => void): Promise<UnlistenFn> {
  return listen(WATCHER_EVENTS.machines, () => {
    handler();
  });
}

/** Stops every watcher at or under `path` once their handles are closed (WIN-3.13). */
export function releaseWatchers(path: string): Promise<Released> {
  return invoke<Released>('watchers_release', { path });
}

/** Re-creates a release's watchers; resolves to how many came back. */
export function restoreWatchers(token: number): Promise<number> {
  return invoke<number>('watchers_restore', { token });
}

/** Forgets a release whose request succeeded. */
export function discardWatchers(token: number): Promise<boolean> {
  return invoke<boolean>('watchers_discard', { token });
}

/**
 * The WIN-3.13 contract (REQ-WINAPP-043): releases the watchers under each of `paths`, runs
 * `request` and re-creates the watchers if the request or filesystem removal fails.
 */
async function withWatchersReleased(
  paths: readonly string[],
  request: () => Promise<Response>,
): Promise<Response> {
  const tokens: number[] = [];
  let removed = false;
  try {
    for (const path of paths) tokens.push((await releaseWatchers(path)).token);
    const response = await request();
    removed =
      response.type !== 'error' &&
      (response.type !== 'delete_worktree_result' || response.directory_removed);
    return response;
  } finally {
    for (const token of tokens) {
      if (removed) await discardWatchers(token).catch(() => false);
      else await restoreWatchers(token).catch(() => 0);
    }
  }
}

/**
 * Where the daemon reported each of a project's worktrees, by worktree id. A worktree's
 * location comes from the daemon (`pu_core::worktree_layout`); the app never rebuilds it.
 */
export type WorktreePaths = ReadonlyMap<string, string>;

/** `pu_core::worktree_layout::legacy_home`: `<projectRoot>\.pu\worktrees`. */
export function legacyWorktreeHome(projectRoot: string): string {
  return joinPath(projectRoot, '.pu', 'worktrees');
}

/** A worktree's reported path, else where the legacy layout put it. */
export function worktreePath(
  projectRoot: string,
  worktreeId: string,
  known: WorktreePaths = new Map(),
): string {
  return known.get(worktreeId) ?? joinPath(legacyWorktreeHome(projectRoot), worktreeId);
}

/**
 * The directories whose watchers must be released before sending `request`: none if it removes
 * no worktree. `kill` of all worktrees releases the legacy home and every reported worktree
 * outside it.
 */
export function releasePathsFor(request: Request, known: WorktreePaths = new Map()): string[] {
  if (request.type === 'delete_worktree' || request.type === 'delete_worktree_local') {
    return [worktreePath(request.project_root, request.worktree_id, known)];
  }
  if (request.type === 'kill') {
    const { target } = request;
    if (target === 'all_worktrees') {
      const home = legacyWorktreeHome(request.project_root);
      const outside = [...known.values()].filter((path) => !isInside(path, home));
      return [home, ...outside];
    }
    if (typeof target === 'object' && 'worktree' in target) {
      return [worktreePath(request.project_root, target.worktree, known)];
    }
  }
  return [];
}

/** Sends `request` through `send`, releasing the watchers of the worktrees it removes. */
export function sendReleasingWatchers(
  request: Request,
  send: (request: Request) => Promise<Response>,
  known: WorktreePaths = new Map(),
): Promise<Response> {
  const paths = releasePathsFor(request, known);
  return paths.length === 0 ? send(request) : withWatchersReleased(paths, () => send(request));
}

function isInside(path: string, dir: string): boolean {
  const fold = (p: string) => p.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  return fold(path).startsWith(`${fold(dir)}/`);
}

function joinPath(root: string, ...parts: string[]): string {
  const separator = root.includes('/') && !root.includes('\\') ? '/' : '\\';
  const trimmed = root.replace(/[\\/]+$/, '');
  return [trimmed, ...parts].join(separator);
}
