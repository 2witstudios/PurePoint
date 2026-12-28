// Mesh computers as machines (C41, C43, plan §9 P5 step 3). Every roster computer but this one,
// not revoked, is a machine the app reaches through this computer's daemon (its virtual machine
// socket, `src-tauri/src/daemon/mesh.rs`). Its id is the member ID (`m-…`).
// Pure: the roster comes from the local daemon's `mesh_status`.

import type { LetIn, MeshPolicyConflict, Response } from '../protocol';
import type { Machine } from './machine.ts';
import type { MeshRosterMember, MeshStreamMessage } from './meshDeviceCatalog.ts';
import { type MeshDeviceAccessState, deviceAccessFrom } from './meshDeviceJoin.ts';
import { type MeshAdminEntry, adminsFrom } from './meshAdminList.ts';
import { type MeshErrorDetail, meshErrorLine } from './meshErrors.ts';
import { recordMeshRefusal } from './meshRefusals.ts';
import type { MeshPolicyGrant } from './meshGrants.ts';
import type { MeshProbeOutcome, MeshProbeVerdict } from './meshProbe.ts';
import type { MachineConnectionState } from './sidebarItem.ts';

export { isMemberId } from './projectKey.ts';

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
  /** The mesh's name. */
  readonly meshName: string;
  /** The addresses this computer's mesh listener is bound to, `address:port`. */
  readonly listening: readonly string[];
  /** The hub (C35); null when the mesh has none. */
  readonly hub: MeshHubState | null;
  /** Another admin's policy that conflicts with the one in force here (V9); null when none does. */
  readonly conflict: MeshPolicyConflict | null;
  /** The admins only the other side of that conflict has; the recovery key asks about them too. */
  readonly rivalAdmins: readonly MeshAdminEntry[];
  /** The admins in force, in roster order, with everything held beside the policy counted. */
  readonly admins: readonly MeshAdminEntry[];
  /** Whom agents of this computer let in, while the person chose never to be asked (HAND-5.12). */
  readonly letIn: readonly LetIn[];
  /** The members that may answer for the person on this computer; null from an older daemon. */
  readonly known: ReadonlySet<string> | null;
  /** Those of the others that the person may have wanted to answer from. */
  readonly tried: ReadonlySet<string>;
  /** The person is to be asked once, by itself, which of the others are theirs (HAND-5.15). */
  readonly askWhose: boolean;
  /**
   * The policy names an added admin, or one whose role ended: a machine too old to read that misses
   * every change. Only the daemon can tell, not the list of admins.
   */
  readonly addedAdmins: boolean;
  /** This computer can make another one an admin. */
  readonly founding: boolean;
  /** This computer can approve joins; an added admin can't until another gives it the key. */
  readonly rootKey: boolean;
}

/** The mesh's hub, as this computer sees it. */
export interface MeshHubState {
  readonly memberId: string;
  readonly isHub: boolean;
  /** This computer's link to it is up (always false on the hub itself). */
  readonly linked: boolean;
}

/**
 * The roster in a `mesh_status` reply; null when the daemon is in no mesh or the reply is another.
 * A mesh with no policy yet still names this computer, with no other members.
 */
export function meshRosterFrom(response: Response): MeshRoster | null {
  if (response.type !== 'mesh_result' || response.mesh == null) return null;
  const policy = response.policy ?? null;
  const admins = adminsFrom(response.admins);
  // Not the policy's own marks: a role ended beside the policy is still marked there.
  const adminIds = new Set(admins.map(({ memberId }) => memberId));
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
      admin: adminIds.has(member.id),
      ...(member.cert_not_after === undefined ? {} : { cert_not_after: member.cert_not_after }),
    })),
    revoked: new Set(
      (policy?.revoked ?? []).flatMap((entry) => (entry.id === null ? [] : [entry.id])),
    ),
    grants: policy?.grants ?? [],
    meshName: response.mesh.name,
    listening: response.listening ?? [],
    hub:
      response.hub === undefined
        ? null
        : {
            memberId: response.hub.member_id,
            isHub: response.hub.is_hub,
            linked: response.hub.linked,
          },
    conflict: response.policy_conflict ?? null,
    rivalAdmins: adminsFrom(response.policy_conflict?.admins),
    admins,
    letIn: response.let_in ?? [],
    known: response.known === undefined ? null : new Set(response.known),
    tried: new Set(response.tried),
    askWhose: response.ask_whose ?? false,
    addedAdmins: response.mesh.added_admins,
    founding: response.mesh.founding,
    rootKey: response.mesh.root_key,
  };
}

/** Who can't answer for the person on this computer until they confirm it here (HAND-5.12). */
export function unconfirmedMembers(roster: MeshRoster | null): readonly MeshRosterMember[] {
  const known = roster?.known ?? null;
  if (roster === null || known === null) return [];
  return roster.members.filter(
    ({ id }) => id !== roster.thisMember && !roster.revoked.has(id) && !known.has(id),
  );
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
    }));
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
  // Only a snapshot or an event names computers; any other frame, known or not, changes none.
  if (message.type === 'snapshot') return true;
  if (message.type !== 'event') return false;
  return !listed.has(message.member_id);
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
  const line = meshErrorLine(error.code, name, detail, (id) => rosterName(roster, id) ?? id);
  if (line !== null && detail !== null) {
    recordMeshRefusal({ line, code: error.code, detail: error.detail });
  }
  return line;
}

/** `Error.detail` as the table reads it; anything that isn't an object is none. */
export function meshDetail(detail: unknown): MeshErrorDetail | null {
  return typeof detail === 'object' && detail !== null ? detail : null;
}
