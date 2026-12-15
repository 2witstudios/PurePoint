// Mesh computers as machines (C41, C43, plan §9 P5 step 3). Every roster computer but this one,
// not revoked, is a machine the app reaches through this computer's daemon (its virtual machine
// socket, `src-tauri/src/daemon/mesh.rs`). Its id is the member ID (`m-…`), never a machines.json
// UUID (decision R13). Pure: the roster comes from the local daemon's `mesh_status`.

import type { Response } from '../protocol';
import type { Machine } from './machine.ts';
import type { MeshRosterMember, MeshStreamMessage } from './meshDeviceCatalog.ts';
import { type MeshDeviceAccessState, deviceAccessFrom } from './meshDeviceJoin.ts';
import { type MeshErrorDetail, meshErrorLine } from './meshErrors.ts';
import { recordMeshRefusal } from './meshRefusals.ts';
import type { MeshPolicyGrant } from './meshGrants.ts';
import type { MeshProbeOutcome, MeshProbeVerdict } from './meshProbe.ts';
import type { MachineConnectionState } from './sidebarItem.ts';

export { isMemberId } from './projectKey.ts';

export function isMeshMachine(machine: Pick<Machine, 'kind'>): boolean {
  return machine.kind === 'mesh';
}

/** This computer's mesh as the local daemon's `mesh_status` reports it. */
export interface MeshRoster {
  /** This computer's member ID. */
  readonly thisMember: string;
  /** Every member, computers and devices. */
  readonly members: readonly MeshRosterMember[];
  /** Revoked member IDs. */
  readonly revoked: ReadonlySet<string>;
  /** The policy version this roster is from; a parked mesh probe runs again when it changes. */
  readonly policyVersion: number;
  /** Virtual machine sockets the daemon could not bind and is retrying (C41, ruling 15). */
  readonly unboundSockets: readonly { readonly memberId: string; readonly error: string }[];
  /** The policy's grants, in policy order (Devices lists each member's, C42). */
  readonly grants: readonly MeshPolicyGrant[];
  /** Whether phones and tablets can connect here (C45, ruling 26); null from an older daemon. */
  readonly devices: MeshDeviceAccessState | null;
}

/**
 * The roster in a `mesh_status` reply; null when the daemon is in no mesh or the reply is another.
 * A mesh with no policy yet still names this computer, with no other members.
 */
export function meshRosterFrom(response: Response): MeshRoster | null {
  if (response.type !== 'mesh_result' || response.mesh == null) return null;
  const policy = response.policy ?? null;
  return {
    thisMember: response.mesh.member_id,
    policyVersion: policy?.version ?? response.mesh.policy_version,
    // Read from the raw reply: an older daemon (and the protocol before C45) has no `devices`.
    devices: deviceAccessFrom('devices' in response ? response.devices : undefined),
    unboundSockets: (response.unbound_machine_sockets ?? []).map((socket) => ({
      memberId: socket.member_id,
      error: socket.error,
    })),
    members: (policy?.members ?? []).map((member) => ({
      id: member.id,
      kind: member.kind,
      name: member.name,
      admin: member.admin,
      ...(member.cert_not_after === undefined ? {} : { cert_not_after: member.cert_not_after }),
    })),
    revoked: new Set(
      (policy?.revoked ?? []).flatMap((entry) => (entry.id === null ? [] : [entry.id])),
    ),
    grants: policy?.grants ?? [],
  };
}

/**
 * The machines a roster gives: each computer but this one, not revoked (C41: the daemon serves a
 * virtual socket for exactly these). Devices run no agents and get none.
 */
export function meshMachinesFrom(roster: MeshRoster | null): Machine[] {
  if (roster === null) return [];
  return roster.members
    .filter(
      (member) =>
        member.kind === 'computer' &&
        member.id !== roster.thisMember &&
        !roster.revoked.has(member.id),
    )
    .map((member) => ({
      id: member.id.toLowerCase(),
      name: member.name,
      sshHost: '',
      kind: 'mesh',
    }));
}

/**
 * machines.json's machines, then the mesh computers. An id never appears twice (a member ID can't
 * be a UUID, so the two lists never share one).
 */
export function mergeMachineLists(
  registered: readonly Machine[],
  mesh: readonly Machine[],
): Machine[] {
  const seen = new Set<string>();
  return [...registered, ...mesh].filter((machine) => {
    if (seen.has(machine.id)) return false;
    seen.add(machine.id);
    return true;
  });
}

/** What the merge rule needs of a machine. */
export interface MergeCandidate {
  readonly id: string;
  readonly kind?: Machine['kind'];
  /** The `Health.machine_id` its daemon last answered; null when not known. */
  readonly daemonMachineId: string | null;
}

/**
 * SSH machines that are a listed mesh computer (decision R14): their daemon answered with that
 * member's ID. The mesh endpoint is used, so the SSH entry is hidden while the mesh computer is
 * listed; its connection stays until MESH-SSH decides about "trusted SSH".
 */
export function sshMachinesMergedIntoMesh(machines: readonly MergeCandidate[]): Set<string> {
  const mesh = new Set(
    machines.filter((machine) => machine.kind === 'mesh').map((m) => m.id.toLowerCase()),
  );
  return new Set(
    machines
      .filter(
        (machine) =>
          machine.kind !== 'mesh' &&
          machine.daemonMachineId !== null &&
          mesh.has(machine.daemonMachineId.toLowerCase()),
      )
      .map((machine) => machine.id),
  );
}

/** What the sidebar's machine selector needs of a machine state. */
export interface SidebarMachineCandidate {
  readonly machine: Pick<Machine, 'id' | 'kind'>;
  readonly daemonMachineId?: string | null;
}

/**
 * The machines the sidebar shows, in the outline and in the location filter alike: every machine
 * but an SSH machine merged into a listed mesh computer (R14), which shows once, as that computer.
 */
export function sidebarMachines<T extends SidebarMachineCandidate>(machines: readonly T[]): T[] {
  const merged = sshMachinesMergedIntoMesh(
    machines.map((machine) => ({
      id: machine.machine.id,
      ...(machine.machine.kind === undefined ? {} : { kind: machine.machine.kind }),
      daemonMachineId: machine.daemonMachineId ?? null,
    })),
  );
  return machines.filter((machine) => !merged.has(machine.machine.id));
}

/**
 * Whether a mesh stream message may change the machines: every snapshot (it follows a policy
 * apply, or a lag), and an event for a member the roster doesn't list; never the pending
 * device joins (Rev 2.8.6 ruling 31).
 */
export function meshStreamChangesRoster(
  message: MeshStreamMessage,
  listed: ReadonlySet<string>,
): boolean {
  if (message.type === 'pending' || message.type === 'device_sessions') return false;
  return message.type === 'snapshot' || !listed.has(message.member_id);
}

/** The offline state a mesh probe's offline verdict reports (C43): its title is the row's label. */
export function meshOfflineState(
  verdict: Extract<MeshProbeVerdict, { verdict: 'offline' }>,
  outcome: MeshProbeOutcome,
): MachineConnectionState {
  return {
    kind: 'offline',
    reason: verdict.message,
    summary: verdict.message,
    ...(verdict.title === null ? {} : { label: verdict.title }),
    ...(outcome.kind === 'refused' ? { meshCode: outcome.code } : {}),
  };
}

/** Whether this computer is a mesh admin: it may grant, revoke and remove (C42, C44). */
export function meshIsAdmin(roster: MeshRoster | null): boolean {
  if (roster === null) return false;
  const me = roster.thisMember.toLowerCase();
  return roster.members.some((member) => member.id.toLowerCase() === me && member.admin);
}

/** The roster's name for a member, if it lists one. */
export function rosterName(
  roster: MeshRoster | null,
  memberId: string | null | undefined,
): string | null {
  if (roster === null || memberId == null) return null;
  const id = memberId.toLowerCase();
  return roster.members.find((member) => member.id.toLowerCase() === id)?.name ?? null;
}

/**
 * A failed action's message: a mesh refusal reads as the table says (C43, "Not allowed on
 * studio. spawn needs a grant from an admin."); anything else as `fallback` with the daemon's
 * message.
 */
export function actionErrorMessage(
  error: DaemonRefusal,
  computerName: string | null,
  fallback: string,
  roster: MeshRoster | null = null,
): string {
  return meshRefusalMessage(error, computerName, roster) ?? `${fallback}: ${error.message}`;
}

/** An `error` reply. */
export interface DaemonRefusal {
  readonly code: string;
  readonly message: string;
  readonly detail?: unknown;
}

/** The daemon's message, or the mesh table's for a mesh refusal (C43). */
export function refusalMessage(
  error: DaemonRefusal,
  computerName: string | null,
  roster: MeshRoster | null = null,
): string {
  return meshRefusalMessage(error, computerName, roster) ?? error.message;
}

/**
 * A mesh refusal as the table says it, with what to do (the fixture's `line`); null for any other
 * error and for a Devices-only one, where the caller shows the daemon's message. The computer is
 * the one the refusal names (`detail.member_id`) by its roster name, else `computerName` (the
 * machine asked).
 */
export function meshRefusalMessage(
  error: DaemonRefusal,
  computerName: string | null,
  roster: MeshRoster | null = null,
): string | null {
  const detail = meshDetail(error.detail);
  const name = rosterName(roster, detail?.member_id) ?? computerName;
  const line = meshErrorLine(error.code, name, detail);
  if (line !== null && detail !== null) {
    recordMeshRefusal({ line, code: error.code, detail: error.detail });
  }
  return line;
}

/** `Error.detail` as the table reads it; anything that isn't an object is none. */
export function meshDetail(detail: unknown): MeshErrorDetail | null {
  return typeof detail === 'object' && detail !== null ? detail : null;
}
