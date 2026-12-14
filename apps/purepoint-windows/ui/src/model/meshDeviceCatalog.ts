// Port of apps/purepoint-macos/purepoint-macos/Models/MeshDeviceCatalog.swift (C44, plan §9 P5
// block, Rev 2.8): the deviceCatalog's mesh rows for Settings › Devices, from the roster, the
// SubscribeMesh stream, SSH machines and legacy LANP phones. Pure: no daemon yet. Shared fixture:
// docs/reference/fixtures/mesh-devices/devices.json.

/** C31's states plus `linking` (C44). */
export type MeshComputerState =
  | 'ok'
  | 'unreachable'
  | 'timeout'
  | 'not_granted'
  | 'revoked'
  | 'identity'
  | 'version'
  | 'expired'
  | 'linking';

const STATES: ReadonlySet<string> = new Set<MeshComputerState>([
  'ok',
  'unreachable',
  'timeout',
  'not_granted',
  'revoked',
  'identity',
  'version',
  'expired',
  'linking',
]);

/** States whose row turns offline; not_granted stays online (C43). */
const OFFLINE: ReadonlySet<string> = new Set([
  'unreachable',
  'timeout',
  'revoked',
  'identity',
  'version',
  'expired',
]);

export interface MeshRosterMember {
  readonly id: string;
  readonly kind: 'computer' | 'device';
  readonly name: string;
  readonly admin: boolean;
}

/** One SubscribeMesh entry, as C44 lists it. */
export interface MeshMemberEntry {
  readonly member_id: string;
  readonly state: string;
  readonly route?: string | null;
  readonly rtt_ms?: number | null;
  readonly since: number;
  readonly policy_version?: number | null;
  readonly error?: { readonly code: string; readonly message: string } | null;
}

export type MeshStreamMessage =
  | { readonly type: 'snapshot'; readonly members: readonly MeshMemberEntry[] }
  | ({ readonly type: 'event' } & MeshMemberEntry);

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
  /** `self` for this computer; null before the first probe or for an SSH-only machine. */
  readonly state: MeshComputerState | 'self' | null;
  readonly route: 'direct' | 'hub' | null;
  readonly rttMs: number | null;
  readonly since: number | null;
  readonly policyVersion: number | null;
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
  readonly note: string | null;
}

export interface MeshDeviceCatalog {
  readonly computers: readonly MeshComputerRow[];
  readonly devices: readonly MeshDeviceRow[];
}

/** The entries after one SubscribeMesh message: a snapshot replaces all, an event its member's. */
export function applyMeshStream(
  entries: ReadonlyMap<string, MeshMemberEntry>,
  message: MeshStreamMessage,
): ReadonlyMap<string, MeshMemberEntry> {
  if (message.type === 'snapshot') {
    return new Map(message.members.map((entry) => [entry.member_id, entry]));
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

/** Settings › Devices' mesh rows (C44). */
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
      state: 'self',
      route: null,
      rttMs: null,
      since: null,
      policyVersion: null,
      error: null,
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
      state,
      route,
      rttMs: known?.rtt_ms ?? null,
      since: known?.since ?? null,
      policyVersion: known?.policy_version ?? null,
      error: known?.error ?? null,
      offline: state !== null && OFFLINE.has(state),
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
      state: null,
      route: null,
      rttMs: null,
      since: null,
      policyVersion: null,
      error: null,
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
        note: null,
      })),
    ...inputs.lanpPhones.map((phone) => ({
      id: phone.id,
      memberId: null,
      name: phone.name,
      source: 'lanp' as const,
      admin: false,
      note: `Paired to ${thisName} only`,
    })),
  ];
  return { computers, devices };
}
