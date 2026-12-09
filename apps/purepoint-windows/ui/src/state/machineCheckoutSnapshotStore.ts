// What a computer last reported, kept so its checkouts are shown (greyed, "Not connected yet")
// from launch until it answers, rather than missing (MESH-TREE.1: offline is never hidden). Only
// the tree's shape is kept: each checkout's root, git identity and worktrees. Agents and
// terminals are not: they appear when the computer reconnects (D-H23). Port of
// Models/MachineCheckoutSnapshot.swift.
import {
  type ProjectIdentity,
  type ProjectIdentityWire,
  identityFromWire,
} from '../model/projectGroup';
import type { WorktreeModel } from '../model/workspaceModel';
import type { AppStorage } from './appState';

export interface SnapshotWorktree {
  readonly id: string;
  readonly branch: string;
  readonly parent_worktree_id: string | null;
  readonly path: string;
}

export interface SnapshotCheckout {
  readonly root: string;
  /** The identity in its wire form (`project_id`, …), or null when none was reported. */
  readonly identity: ProjectIdentityWire | null;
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

/** The identity as it is stored. */
export function identityToWire(identity: ProjectIdentity | null): ProjectIdentityWire | null {
  if (identity === null) return null;
  return {
    project_id: identity.projectId,
    remote_key: identity.remoteKey,
    remote_url: identity.remoteUrl,
    default_branch: identity.defaultBranch,
    current_branch: identity.currentBranch,
    head: identity.head,
    git_identity_error: identity.gitIdentityError,
  };
}

export function snapshotIdentity(checkout: SnapshotCheckout): ProjectIdentity | null {
  return checkout.identity === null ? null : identityFromWire(checkout.identity);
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
  if (typeof parsed !== 'object' || parsed === null) return null;
  const envelope = parsed as { readonly version?: unknown; readonly machines?: unknown };
  if (envelope.version !== MACHINE_CHECKOUTS_VERSION) return null;
  if (typeof envelope.machines !== 'object' || envelope.machines === null) return null;
  return {
    version: MACHINE_CHECKOUTS_VERSION,
    machines: envelope.machines as Record<string, MachineCheckoutSnapshot>,
  };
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
 * newer app wrote it) reads as empty and is left untouched until the next write. A null storage
 * keeps the snapshots in memory only (the tests).
 */
export class MachineCheckoutSnapshotStore {
  private machines: Record<string, MachineCheckoutSnapshot>;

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
  }

  /** An in-memory store, for the sidebar fixtures and tests. */
  static inMemory(): MachineCheckoutSnapshotStore {
    return new MachineCheckoutSnapshotStore(null);
  }

  snapshot(machineId: string): MachineCheckoutSnapshot | null {
    return this.machines[machineId.toLowerCase()] ?? null;
  }

  save(machineId: string, snapshot: MachineCheckoutSnapshot): void {
    const id = machineId.toLowerCase();
    if (JSON.stringify(this.machines[id]) === JSON.stringify(snapshot)) return;
    this.machines = { ...this.machines, [id]: snapshot };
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
