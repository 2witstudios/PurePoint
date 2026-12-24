// Port of apps/purepoint-macos/purepoint-macos/Models/MeshDeviceCatalog.swift (C44, plan §9 P5
// block, Rev 2.8.1, ruling 8): the deviceCatalog's mesh rows for Settings › Machines & devices, from the roster, the
// SubscribeMesh stream. Pure: no daemon yet. Shared fixture:
// docs/reference/fixtures/mesh-devices/devices.json.

import type { MeshFrame, MeshMemberState } from '../protocol';

/**
 * C31's states. `linking` is only this computer's hub link, never a peer's (ruling 8). `error` is any
 * other refusal, with its code alongside (`pu_core::mesh::reach`).
 */
export type MeshComputerState =
  | 'ok'
  | 'unreachable'
  | 'timeout'
  | 'not_granted'
  | 'revoked'
  | 'identity'
  | 'version'
  | 'expired'
  | 'not_listed'
  | 'error';

const STATES: ReadonlySet<string> = new Set<MeshComputerState>([
  'ok',
  'unreachable',
  'timeout',
  'not_granted',
  'revoked',
  'identity',
  'version',
  'expired',
  'not_listed',
  'error',
]);

/** A route candidate the last dial tried and skipped. */
export interface MeshTriedRoute {
  readonly candidate: string;
  /**
   * Why, as the daemon said it: `identity`, `rule`, `timeout`, `version`, `unreachable`, or a
   * reason a newer daemon adds, which is kept and shown generically rather than dropped.
   */
  readonly skipped: string;
  /** Which route the candidate was on; null from an older daemon or an unknown value. */
  readonly route: 'direct' | 'hub' | null;
}

/** States whose row turns offline; not_granted (C43) and not_listed (V9) stay online. */
const OFFLINE: ReadonlySet<string> = new Set([
  'unreachable',
  'timeout',
  'revoked',
  'identity',
  'version',
  'expired',
]);

/** `error` is shown as an error with its code's table row and message, never as offline (#561 gate ruling). */
function isOffline(state: MeshComputerState | null): boolean {
  return state !== null && OFFLINE.has(state);
}

export interface MeshRosterMember {
  readonly id: string;
  readonly kind: 'computer' | 'device';
  readonly name: string;
  readonly admin: boolean;
  /** Certificate expiry, Unix seconds; absent from an older daemon. */
  readonly cert_not_after?: number | null;
}

/** One SubscribeMesh entry (C44, ruling 8): `state` is null until its first probe ("Checking…"). */
export type MeshMemberEntry = MeshMemberState;

/**
 * One `SubscribeMesh` frame, as the backend re-emits it: it reads each line into pu-core's
 * `MeshFrame` (`src-tauri/src/subscriptions/mesh.rs`), so a frame that doesn't fit, a snapshot
 * without `pending`, `device_sessions` or `project_settings` included, never reaches the UI.
 */
export type MeshStreamMessage = MeshFrame;

export interface MeshDeviceInputs {
  /** This computer's member ID; null outside a mesh. */
  readonly thisMember: string | null;
  /** This computer's name when the roster doesn't hold it. */
  readonly thisName: string;
  readonly roster: readonly MeshRosterMember[];
  /** Entries by member ID, from `applyMeshStream`. */
  readonly entries: ReadonlyMap<string, MeshMemberEntry>;
  /** Whether a machine that needs an update misses changes (`MeshRoster.addedAdmins`). */
  readonly addedAdmins?: boolean;
}

export interface MeshComputerRow {
  readonly id: string;
  readonly memberId: string | null;
  readonly name: string;
  readonly source: 'this' | 'mesh';
  readonly admin: boolean;
  readonly certNotAfter: number | null;
  /** `self` for this computer; null before the first probe. */
  readonly state: MeshComputerState | 'self' | null;
  /** A mesh computer not probed yet: the row shows "Checking…". */
  readonly checking: boolean;
  readonly route: 'direct' | 'hub' | null;
  /** The direct route's `ip:port`; null on the hub route. */
  readonly address: string | null;
  readonly rttMs: number | null;
  readonly since: number | null;
  readonly lastSeen: number | null;
  readonly daemonVersion: string | null;
  readonly policyVersion: number | null;
  /** The candidates skipped, each with its reason. */
  readonly tried: readonly MeshTriedRoute[];
  readonly error: { readonly code: string; readonly message: string } | null;
  readonly offline: boolean;
  /** It last spoke with a version that can't read added admins: none can be added yet. */
  readonly needsUpdate?: true;
  /** And the mesh has or had some, so it misses every change to it. */
  readonly missesChanges?: true;
}

export interface MeshDeviceRow {
  readonly id: string;
  readonly memberId: string | null;
  readonly name: string;
  readonly admin: boolean;
  readonly certNotAfter: number | null;
}

export interface MeshDeviceCatalog {
  readonly computers: readonly MeshComputerRow[];
  readonly devices: readonly MeshDeviceRow[];
}

/**
 * The entries after one SubscribeMesh message: a snapshot replaces all, an event its member's.
 * Every other frame (pending joins, device sessions, project settings, or a type this client
 * doesn't know) is no computer's entry and changes none.
 */
export function applyMeshStream(
  entries: ReadonlyMap<string, MeshMemberEntry>,
  message: MeshStreamMessage,
): ReadonlyMap<string, MeshMemberEntry> {
  if (message.type === 'snapshot') {
    return new Map(message.members.map((entry) => [entry.member_id, entry]));
  }
  if (message.type !== 'event') return entries;
  const entry: MeshMemberEntry & { type?: 'event' } = { ...message };
  delete entry.type;
  const next = new Map(entries);
  next.set(entry.member_id, entry);
  return next;
}

function byName(a: { name: string; id: string }, b: { name: string; id: string }): number {
  const left = a.name.toLowerCase();
  const right = b.name.toLowerCase();
  if (left !== right) return left < right ? -1 : 1;
  return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
}

/** No probe answer: every probe field empty. */
const UNPROBED = {
  route: null,
  address: null,
  rttMs: null,
  since: null,
  lastSeen: null,
  daemonVersion: null,
  policyVersion: null,
  tried: [],
  error: null,
} as const;

/** Settings › Machines & devices' mesh rows (C44, ruling 8). */
export function buildMeshDeviceCatalog(inputs: MeshDeviceInputs): MeshDeviceCatalog {
  const { thisMember, roster, entries, addedAdmins = false } = inputs;
  const me = thisMember === null ? undefined : roster.find((member) => member.id === thisMember);
  const thisName = me?.name ?? inputs.thisName;
  const computers: MeshComputerRow[] = [
    {
      id: thisMember ?? 'this-computer',
      memberId: me === undefined ? null : me.id,
      name: thisName,
      source: 'this',
      admin: me?.admin ?? false,
      certNotAfter: me?.cert_not_after ?? null,
      state: 'self',
      checking: false,
      ...UNPROBED,
      offline: false,
    },
  ];
  const others = roster
    .filter((member) => member.kind === 'computer' && member.id !== thisMember)
    .sort(byName);
  for (const member of others) {
    const entry = entries.get(member.id);
    const state =
      entry?.state != null && STATES.has(entry.state) ? (entry.state as MeshComputerState) : null;
    const known = state === null ? undefined : entry;
    const route = known?.route === 'direct' || known?.route === 'hub' ? known.route : null;
    computers.push({
      id: member.id,
      memberId: member.id,
      name: member.name,
      source: 'mesh',
      admin: member.admin,
      certNotAfter: member.cert_not_after ?? null,
      state,
      checking: state === null,
      route,
      address: route === 'direct' ? (known?.address ?? null) : null,
      rttMs: known?.rtt_ms ?? null,
      since: known?.since ?? null,
      lastSeen: known?.last_seen ?? null,
      daemonVersion: known?.daemon_version ?? null,
      policyVersion: known?.policy_version ?? null,
      tried: (known?.tried ?? []).map((tried) => ({
        candidate: tried.candidate,
        skipped: tried.skipped,
        route: tried.route === 'direct' || tried.route === 'hub' ? tried.route : null,
      })),
      error: known?.error ?? null,
      offline: isOffline(state),
      ...(entry?.needs_update === true
        ? { needsUpdate: true as const, ...(addedAdmins ? { missesChanges: true as const } : {}) }
        : {}),
    });
  }
  // Phones and tablets are roster devices only (C47: no LANP phones).
  const devices: MeshDeviceRow[] = roster
    .filter((member) => member.kind === 'device')
    .sort(byName)
    .map((member) => ({
      id: member.id,
      memberId: member.id,
      name: member.name,
      admin: member.admin,
      certNotAfter: member.cert_not_after ?? null,
    }));
  return { computers, devices };
}
