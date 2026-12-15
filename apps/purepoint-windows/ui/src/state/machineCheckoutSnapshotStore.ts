// What a computer last reported, kept so its checkouts are shown (greyed, "Not connected yet")
// from launch until it answers, rather than missing (MESH-TREE.1: offline is never hidden). Only
// the tree's shape is kept: each checkout's root, the identity fields the rows need (project ID,
// remote key, branch, head; never the remote URL) and its worktrees. Agents and terminals are
// not: they appear when the computer reconnects (D-H23). It is bounded: `MAX_SNAPSHOT_CHECKOUTS`
// per computer and `MAX_SNAPSHOT_WORKTREES` per checkout. Port of
// Models/MachineCheckoutSnapshot.swift.
//
// Difference from Swift: a seeded worktree's status is `active`; the wire's `WorktreeStatus` has
// no neutral value, and the seeded row is greyed and unwatched either way.
import { type ProjectIdentity, identityFromWire } from '../model/projectGroup';
import { isMemberId } from '../model/projectKey';
import type { WorktreeModel } from '../model/workspaceModel';
import type { AppStorage } from './appState';

export interface SnapshotWorktree {
  readonly id: string;
  readonly branch: string;
  readonly parent_worktree_id: string | null;
  readonly path: string;
}

/** One checkout, flat in its stored form: only the identity fields the rows need. */
export interface SnapshotCheckout {
  readonly root: string;
  readonly project_id: string | null;
  readonly remote_key: string | null;
  readonly current_branch: string | null;
  readonly head: string | null;
  /** The project's title in its original case (C1 Rev 2.1.2); absent in older snapshots. */
  readonly repo_name?: string | null;
  readonly worktrees: readonly SnapshotWorktree[];
}

export interface MachineCheckoutSnapshot {
  readonly checkouts: readonly SnapshotCheckout[];
}

/** The stored form: `machines` keyed by lowercased machine id. */
export interface MachineCheckoutEnvelope {
  readonly version: number;
  readonly machines: Readonly<Record<string, MachineCheckoutSnapshot>>;
}

export const MACHINE_CHECKOUTS_KEY = 'purepoint.machineCheckouts';
export const MACHINE_CHECKOUTS_VERSION = 1;
export const MAX_SNAPSHOT_CHECKOUTS = 500;
export const MAX_SNAPSHOT_WORKTREES = 200;

/** A checkout as it is stored: the remote URL, default branch and identity error are not kept. */
export function snapshotCheckout(
  root: string,
  identity: ProjectIdentity | null,
  worktrees: readonly SnapshotWorktree[],
): SnapshotCheckout {
  return {
    root,
    project_id: identity?.projectId ?? null,
    remote_key: identity?.remoteKey ?? null,
    current_branch: identity?.currentBranch ?? null,
    head: identity?.head ?? null,
    ...(identity?.repoName === undefined ? {} : { repo_name: identity.repoName }),
    worktrees,
  };
}

/**
 * A computer's report, bounded: the first `MAX_SNAPSHOT_CHECKOUTS` checkouts in the order it
 * reported them (all seen in this report), each with its first `MAX_SNAPSHOT_WORKTREES` worktrees.
 */
export function machineCheckoutSnapshot(
  checkouts: readonly SnapshotCheckout[],
): MachineCheckoutSnapshot {
  return {
    checkouts: checkouts
      .slice(0, MAX_SNAPSHOT_CHECKOUTS)
      .map((checkout) =>
        checkout.worktrees.length > MAX_SNAPSHOT_WORKTREES
          ? { ...checkout, worktrees: checkout.worktrees.slice(0, MAX_SNAPSHOT_WORKTREES) }
          : checkout,
      ),
  };
}

/** What the seeded row groups and titles by; null when the daemon reported none. */
export function snapshotIdentity(checkout: SnapshotCheckout): ProjectIdentity | null {
  return identityFromWire(checkout);
}

export function snapshotWorktree(worktree: WorktreeModel): SnapshotWorktree {
  return {
    id: worktree.id,
    branch: worktree.branch,
    parent_worktree_id: worktree.parentWorktreeId,
    path: worktree.path,
  };
}

/** The worktree row a snapshot stands for until the computer reports the live one. */
export function snapshotWorktreeModel(worktree: SnapshotWorktree): WorktreeModel {
  const name =
    worktree.path
      .split(/[\\/]/)
      .filter((part) => part !== '')
      .at(-1) ?? worktree.id;
  return {
    id: worktree.id,
    name,
    path: worktree.path,
    branch: worktree.branch,
    status: 'active',
    agents: [],
    baseBranch: null,
    parentWorktreeId: worktree.parent_worktree_id,
  };
}

/**
 * The stored envelope brought to the current version, or null when there is none, it cannot be
 * read, or a newer build wrote it. Version 1 is the first; later versions migrate here.
 */
export function migrateMachineCheckouts(raw: string | null): MachineCheckoutEnvelope | null {
  if (raw === null) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed)) return null;
  if (parsed.version !== MACHINE_CHECKOUTS_VERSION) return null;
  if (!isRecord(parsed.machines)) return null;
  // Each computer's entry is checked on its own: a malformed one is dropped, the rest kept.
  const machines: Record<string, MachineCheckoutSnapshot> = {};
  for (const [id, entry] of Object.entries(parsed.machines)) {
    const snapshot = readSnapshot(entry);
    if (snapshot !== null) machines[id] = snapshot;
  }
  return { version: MACHINE_CHECKOUTS_VERSION, machines };
}

/** The version a stored entry declares, read even when the rest is a format this build does not know. */
export function storedMachineCheckoutsVersion(raw: string | null): number | null {
  if (raw === null) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    return isRecord(parsed) && typeof parsed.version === 'number' ? parsed.version : null;
  } catch {
    return null;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function optionalText(value: unknown): value is string | null | undefined {
  return value === undefined || value === null || typeof value === 'string';
}

function readWorktree(value: unknown): SnapshotWorktree | null {
  if (!isRecord(value)) return null;
  const { id, branch, parent_worktree_id: parent, path } = value;
  if (typeof id !== 'string' || typeof branch !== 'string' || typeof path !== 'string') {
    return null;
  }
  if (!optionalText(parent)) return null;
  return { id, branch, parent_worktree_id: parent ?? null, path };
}

function readCheckout(value: unknown): SnapshotCheckout | null {
  if (!isRecord(value) || typeof value.root !== 'string' || !Array.isArray(value.worktrees)) {
    return null;
  }
  const fields = [
    value.project_id,
    value.remote_key,
    value.current_branch,
    value.head,
    value.repo_name,
  ];
  if (!fields.every(optionalText)) return null;
  const worktrees: SnapshotWorktree[] = [];
  for (const entry of value.worktrees) {
    const worktree = readWorktree(entry);
    if (worktree === null) return null;
    worktrees.push(worktree);
  }
  return {
    root: value.root,
    project_id: (value.project_id as string | null | undefined) ?? null,
    remote_key: (value.remote_key as string | null | undefined) ?? null,
    current_branch: (value.current_branch as string | null | undefined) ?? null,
    head: (value.head as string | null | undefined) ?? null,
    ...(typeof value.repo_name === 'string' ? { repo_name: value.repo_name } : {}),
    worktrees,
  };
}

/** One computer's stored entry, or null when it is not the shape this version writes. */
function readSnapshot(value: unknown): MachineCheckoutSnapshot | null {
  if (!isRecord(value) || !Array.isArray(value.checkouts)) return null;
  const checkouts: SnapshotCheckout[] = [];
  for (const entry of value.checkouts) {
    const checkout = readCheckout(entry);
    if (checkout === null) return null;
    checkouts.push(checkout);
  }
  return machineCheckoutSnapshot(checkouts);
}

function defaultStorage(): AppStorage | null {
  try {
    return globalThis.localStorage;
  } catch {
    return null;
  }
}

/**
 * Every computer's last snapshot, in one versioned entry. A version this build does not know (a
 * newer app wrote it) reads as absent and is never overwritten, so a downgrade loses nothing. A
 * null storage keeps the snapshots in memory only (the tests).
 */
export class MachineCheckoutSnapshotStore {
  private machines: Record<string, MachineCheckoutSnapshot>;
  /** A newer build wrote the stored entry: this one reads nothing from it and writes nothing. */
  private readonly isNewerOnDisk: boolean;

  constructor(
    private readonly storage: AppStorage | null = defaultStorage(),
    private readonly key: string = MACHINE_CHECKOUTS_KEY,
  ) {
    let raw: string | null;
    try {
      raw = storage?.getItem(key) ?? null;
    } catch {
      raw = null;
    }
    this.machines = { ...(migrateMachineCheckouts(raw)?.machines ?? {}) };
    const version = storedMachineCheckoutsVersion(raw);
    this.isNewerOnDisk = version !== null && version > MACHINE_CHECKOUTS_VERSION;
  }

  /** An in-memory store, for the sidebar fixtures and tests. */
  static inMemory(): MachineCheckoutSnapshotStore {
    return new MachineCheckoutSnapshotStore(null);
  }

  snapshot(machineId: string): MachineCheckoutSnapshot | null {
    return this.machines[machineId.toLowerCase()] ?? null;
  }

  save(machineId: string, report: MachineCheckoutSnapshot): void {
    const id = machineId.toLowerCase();
    const snapshot = machineCheckoutSnapshot(report.checkouts);
    if (JSON.stringify(this.machines[id]) === JSON.stringify(snapshot)) return;
    this.machines = { ...this.machines, [id]: snapshot };
    this.write();
  }

  /**
   * Forgets the computers no longer registered (removed here, by the CLI or elsewhere). With
   * `keepMeshComputers`, every mesh computer (`m-…`) is kept: the roster isn't read yet, so none is
   * known gone.
   */
  retain(
    machineIds: Iterable<string>,
    options: { readonly keepMeshComputers?: boolean } = {},
  ): void {
    const kept = new Set([...machineIds].map((id) => id.toLowerCase()));
    const keep = (id: string) =>
      kept.has(id) || (options.keepMeshComputers === true && isMemberId(id));
    const next = Object.fromEntries(Object.entries(this.machines).filter(([id]) => keep(id)));
    if (Object.keys(next).length === Object.keys(this.machines).length) return;
    this.machines = next;
    this.write();
  }

  /** Remove Computer forgets what it last reported. */
  remove(machineId: string): void {
    const id = machineId.toLowerCase();
    if (!(id in this.machines)) return;
    this.machines = Object.fromEntries(Object.entries(this.machines).filter(([key]) => key !== id));
    this.write();
  }

  private write(): void {
    if (this.isNewerOnDisk) return;
    const envelope: MachineCheckoutEnvelope = {
      version: MACHINE_CHECKOUTS_VERSION,
      machines: this.machines,
    };
    try {
      this.storage?.setItem(this.key, JSON.stringify(envelope));
    } catch {
      // Not worth failing over: the rows come back with the next live report.
    }
  }
}

let shared: MachineCheckoutSnapshotStore | null = null;

/** The app's store, read once. */
export function sharedMachineCheckoutSnapshots(): MachineCheckoutSnapshotStore {
  shared ??= new MachineCheckoutSnapshotStore();
  return shared;
}
