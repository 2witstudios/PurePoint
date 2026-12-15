// Port of apps/purepoint-macos/purepoint-macos/Models/MeshDeviceCatalog.swift (C44, plan §9 P5
// block, Rev 2.8.1, ruling 8): the deviceCatalog's mesh rows for Settings › Devices, from the roster, the
// SubscribeMesh stream, SSH machines and legacy LANP phones. Pure: no daemon yet. Shared fixture:
// docs/reference/fixtures/mesh-devices/devices.json.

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

/** States whose row turns offline; not_granted stays online (C43). */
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

/** One SubscribeMesh entry (C44, ruling 8). */
export interface MeshMemberEntry {
  readonly member_id: string;
  readonly state: string;
  readonly route?: string | null;
  /** The direct route's `ip:port`. */
  readonly address?: string | null;
  readonly rtt_ms?: number | null;
  readonly since: number;
  readonly last_seen?: number | null;
  readonly daemon_version?: string | null;
  readonly policy_version?: number | null;
  readonly tried?:
    | readonly {
        readonly candidate: string;
        readonly skipped: string;
        readonly route?: string | null;
      }[]
    | null;
  readonly error?: { readonly code: string; readonly message: string } | null;
}

export type MeshStreamMessage =
  | {
      readonly type: 'snapshot';
      readonly members: readonly MeshMemberEntry[];
      /** The pending device joins (Rev 2.8.6 ruling 31); absent from an older daemon. */
      readonly pending?: readonly unknown[];
      /** This computer's device sessions (C45, ruling 33); absent from an older daemon. */
      readonly device_sessions?: readonly unknown[];
      /** The hub-side project settings (MESH-PROJ.6). */
      readonly project_settings?: unknown;
    }
  | ({ readonly type: 'event' } & MeshMemberEntry)
  | { readonly type: 'pending'; readonly pending: readonly unknown[] }
  | { readonly type: 'device_sessions'; readonly sessions: readonly unknown[] }
  | { readonly type: 'project_settings'; readonly settings: unknown };

export interface MeshSshMachine {
  readonly id: string;
  readonly name: string;
  readonly host: string;
  /** The `Health.machine_id` its daemon answered; null when not known. */
  readonly machineId: string | null;
}

export interface MeshLanpPhone {
  readonly id: string;
  readonly name: string;
}

export interface MeshDeviceInputs {
  /** This computer's member ID; null outside a mesh. */
  readonly thisMember: string | null;
  /** This computer's name when the roster doesn't hold it. */
  readonly thisName: string;
  readonly roster: readonly MeshRosterMember[];
  readonly ssh: readonly MeshSshMachine[];
  readonly lanpPhones: readonly MeshLanpPhone[];
  /** Entries by member ID, from `applyMeshStream`. */
  readonly entries: ReadonlyMap<string, MeshMemberEntry>;
}

export interface MeshComputerRow {
  readonly id: string;
  readonly memberId: string | null;
  readonly name: string;
  readonly source: 'this' | 'mesh' | 'ssh';
  readonly admin: boolean;
  readonly certNotAfter: number | null;
  /** `self` for this computer; null before the first probe or for an SSH-only machine. */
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
  /** The SSH host of a machines.json entry that is this computer. */
  readonly sshHost: string | null;
}

export interface MeshDeviceRow {
  readonly id: string;
  readonly memberId: string | null;
  readonly name: string;
  readonly source: 'mesh' | 'lanp';
  readonly admin: boolean;
  readonly certNotAfter: number | null;
  readonly note: string | null;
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
  const type: unknown = (message as { type?: unknown }).type;
  if (type === 'snapshot' && message.type === 'snapshot') {
    return new Map(message.members.map((entry) => [entry.member_id, entry]));
  }
  if (type !== 'event' || message.type !== 'event' || typeof message.member_id !== 'string') {
    return entries;
  }
  const entry: Record<string, unknown> = { ...message };
  delete entry.type;
  const next = new Map(entries);
  next.set(message.member_id, entry as unknown as MeshMemberEntry);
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

/** Settings › Devices' mesh rows (C44, ruling 8). */
export function buildMeshDeviceCatalog(inputs: MeshDeviceInputs): MeshDeviceCatalog {
  const { thisMember, roster, ssh, entries } = inputs;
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
      sshHost: null,
    },
  ];
  const merged = new Set<string>();
  const others = roster
    .filter((member) => member.kind === 'computer' && member.id !== thisMember)
    .sort(byName);
  for (const member of others) {
    const entry = entries.get(member.id);
    const state =
      entry !== undefined && STATES.has(entry.state) ? (entry.state as MeshComputerState) : null;
    const known = state === null ? undefined : entry;
    const route = known?.route === 'direct' || known?.route === 'hub' ? known.route : null;
    const machine = ssh.find(
      (candidate) => candidate.machineId === member.id && !merged.has(candidate.id),
    );
    if (machine !== undefined) merged.add(machine.id);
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
      sshHost: machine?.host ?? null,
    });
  }
  for (const machine of ssh) {
    if (merged.has(machine.id)) continue;
    computers.push({
      id: machine.id,
      memberId: null,
      name: machine.name,
      source: 'ssh',
      admin: false,
      certNotAfter: null,
      state: null,
      checking: false,
      ...UNPROBED,
      offline: false,
      sshHost: machine.host,
    });
  }
  const devices: MeshDeviceRow[] = [
    ...roster
      .filter((member) => member.kind === 'device')
      .sort(byName)
      .map((member) => ({
        id: member.id,
        memberId: member.id,
        name: member.name,
        source: 'mesh' as const,
        admin: member.admin,
        certNotAfter: member.cert_not_after ?? null,
        note: null,
      })),
    ...inputs.lanpPhones.map((phone) => ({
      id: phone.id,
      memberId: null,
      name: phone.name,
      source: 'lanp' as const,
      admin: false,
      certNotAfter: null,
      note: `Paired to ${thisName} only`,
    })),
  ];
  return { computers, devices };
}
