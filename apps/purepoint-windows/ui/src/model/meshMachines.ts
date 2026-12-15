// Mesh computers as machines (C41, C43, plan §9 P5 step 3). Every roster computer but this one,
// not revoked, is a machine the app reaches through this computer's daemon (its virtual machine
// socket, `src-tauri/src/daemon/mesh.rs`). Its id is the member ID (`m-…`), never a machines.json
// UUID (decision R13). Pure: the roster comes from the local daemon's `mesh_status`.

import type { Response } from '../protocol';
import type { Machine } from './machine.ts';
import type { MeshRosterMember, MeshStreamMessage } from './meshDeviceCatalog.ts';
import { type MeshErrorDetail, meshErrorRow, presentMeshError } from './meshErrors.ts';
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
}

/** The roster in a `mesh_status` reply; null when the daemon is in no mesh or the reply is another. */
export function meshRosterFrom(response: Response): MeshRoster | null {
  if (response.type !== 'mesh_result' || response.mesh == null || response.policy == null) {
    return null;
  }
  return {
    thisMember: response.mesh.member_id,
    members: response.policy.members.map((member) => ({
      id: member.id,
      kind: member.kind,
      name: member.name,
      admin: member.admin,
      ...(member.cert_not_after === undefined ? {} : { cert_not_after: member.cert_not_after }),
    })),
    revoked: new Set(
      response.policy.revoked.flatMap((entry) => (entry.id === null ? [] : [entry.id])),
    ),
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

/**
 * Whether a mesh stream message may change the machines: every snapshot (it follows a policy
 * apply, or a lag), and an event for a member the roster doesn't list.
 */
export function meshStreamChangesRoster(
  message: MeshStreamMessage,
  listed: ReadonlySet<string>,
): boolean {
  return message.type === 'snapshot' || !listed.has(message.member_id);
}

/** Whether a mesh refusal leaves the computer's row online, as its table row says (C43). */
export function isOnlineRefusal(code: string | undefined): boolean {
  return code !== undefined && meshErrorRow(code)?.offline === false;
}

/** The offline state for a mesh probe that found the computer down (C43). */
export function meshOfflineState(
  code: string | undefined,
  reason: string,
  computerName: string,
): MachineConnectionState {
  const presented = code === undefined ? null : presentMeshError(code, computerName, null);
  return {
    kind: 'offline',
    reason,
    ...(code === undefined ? {} : { meshCode: code }),
    ...(presented === null
      ? { summary: `This computer's daemon has no route to ${computerName} now.` }
      : { label: presented.title, summary: presented.message }),
  };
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
): string {
  return meshRefusalMessage(error, computerName) ?? `${fallback}: ${error.message}`;
}

/** An `error` reply. */
export interface DaemonRefusal {
  readonly code: string;
  readonly message: string;
  readonly detail?: unknown;
}

/** The daemon's message, or the mesh table's for a mesh refusal (C43). */
export function refusalMessage(error: DaemonRefusal, computerName: string | null): string {
  return meshRefusalMessage(error, computerName) ?? error.message;
}

/** A mesh refusal as the table says it, with what to do; null for any other error. */
export function meshRefusalMessage(
  error: DaemonRefusal,
  computerName: string | null,
): string | null {
  const presented = presentMeshError(error.code, computerName, meshDetail(error.detail));
  if (presented === null) return null;
  const next =
    presented.action?.kind === 'grant'
      ? ` An admin can run: ${presented.action.copy}`
      : presented.action === null
        ? ''
        : ` ${presented.action.label}.`;
  // As the Mac says it (`MeshProbes.describe`): the title, then the message.
  return `${presented.title}. ${presented.message}${next}`;
}

/** `Error.detail` as the table reads it; anything that isn't an object is none. */
export function meshDetail(detail: unknown): MeshErrorDetail | null {
  return typeof detail === 'object' && detail !== null ? detail : null;
}
