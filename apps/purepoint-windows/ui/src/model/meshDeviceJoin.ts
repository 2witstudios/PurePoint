// C46 joins on the desktop (Rev 2.8.5 rulings 17, 23 and 28; V8): Settings › Machines & devices shows an
// invite (`mesh_invite`) as a QR, lists the joins waiting for an admin
// (`mesh_pending`), and on an admin approves one (`mesh_approve`; a phone or tablet with a preset
// on every computer or one) or refuses it (`mesh_refuse`). The words and cases are the shared
// fixture's (`docs/reference/fixtures/mesh-device-join/join.json`), which the macOS tests
// (MeshDeviceJoinFixtureTests) load too.

import type { MeshJoining, PendingMember, Request, Response } from '../protocol';
import type { MeshAdminWireRequest, NeedsUpdateWire } from '../services/meshAdminWire.ts';
import type { MeshPreset } from './meshGrants.ts';

/** From the fixture's `texts`. */
export const MESH_DEVICE_JOIN_TEXTS = {
  addDevice: 'Add a phone or tablet…',
  inviteTitle: 'Add a phone or tablet',
  inviteHelp:
    'On the phone or tablet, open PurePoint and scan this code. It works once, within 5 minutes. An admin then approves it in Machines & devices.',
  inviteExpires: 'Expires at <time>',
  inviteExpired: 'This code has expired. Choose New code.',
  inviteNew: 'New code',
  inviteDone: 'Done',
  usedAt: 'Invite used at <time>',
  via: 'via <computer>',
  pendingNotAdmin: 'An admin approves it in Settings › Machines & devices on their machine.',
  approve: 'Approve…',
  approveTitle: 'Add <name> to the mesh?',
  approveCompare:
    'Check that the phone shows <fingerprint> before you approve. Invite used at <time>.',
  approveCompareMachine:
    'Check that the new machine shows <fingerprint> before you approve. Invite used at <time>.',
  approveMachineAccess: 'It can use every machine in the mesh, and they can use it.',
  approveReturningAdmin: 'It was an admin in this mesh. Approving makes it one again.',
  approveConfirm: 'Approve',
  refuse: 'Refuse…',
  refuseTitle: 'Refuse <name>?',
  refuseMessage: "<name> won't join the mesh, and the phone is told its request was refused.",
  refuseMessageMachine: "<name> won't join the mesh. To ask again, it needs a new code.",
  refuseConfirm: 'Refuse',
  accessNotOffered: "Phones and tablets can't connect to this machine: <reason>",
  accessDefault: "the mesh port isn't open",
  sessionDirect: 'Connected here since <time> from <address>',
  sessionViaHub: 'Connected here since <time> through the hub',
} as const;

/** Whether this computer takes phones and tablets (`MeshStatus.devices`, C45, ruling 26). */
export interface MeshDeviceAccessState {
  readonly offered: boolean;
  readonly reason: string | null;
  readonly sessions: number;
}

/** A `devices` value as the daemon sent it; null when absent or unreadable (an older daemon). */
export function deviceAccessFrom(value: unknown): MeshDeviceAccessState | null {
  if (typeof value !== 'object' || value === null) return null;
  const { offered, reason, sessions } = value as Record<string, unknown>;
  if (typeof offered !== 'boolean') return null;
  return {
    offered,
    reason: typeof reason === 'string' && reason !== '' ? reason : null,
    sessions: typeof sessions === 'number' ? sessions : 0,
  };
}

/** Devices' line when phones and tablets can't connect here; null when they can, or unknown. */
export function deviceAccessWarning(access: MeshDeviceAccessState | null): string | null {
  if (access === null || access.offered) return null;
  return deviceJoinText(MESH_DEVICE_JOIN_TEXTS.accessNotOffered, {
    reason: access.reason ?? MESH_DEVICE_JOIN_TEXTS.accessDefault,
  });
}

/**
 * Fill a text's placeholders (`<name>`, `<fingerprint>`, `<time>`, `<computer>`, `<reason>`,
 * `<address>`).
 */
export function deviceJoinText(text: string, fill: Readonly<Record<string, string>>): string {
  return text.replace(/<(\w+)>/g, (whole, key: string) => fill[key] ?? whole);
}

/**
 * The 8 characters the phone shows while it waits (rulings 28 and 31): the member ID's first 8,
 * `d-` included, ungrouped.
 */
export function deviceFingerprint(memberId: string): string {
  return memberId.slice(0, 8);
}

/** Unix seconds as local HH:MM, 24-hour (the sheet's "Invite used at"). */
export function localTime(seconds: number): string {
  const date = new Date(seconds * 1000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** A pending join as Devices lists it. */
export interface PendingRow {
  readonly memberId: string;
  readonly name: string;
  readonly fingerprint: string;
  /** The computer holding the request: null when it is this one, else its roster name or ID. */
  readonly via: string | null;
  /** When the invite was used, Unix seconds. */
  readonly at: number;
  readonly expiresAt: number;
  /** A machine that left as an admin: approving makes it one again (V8). */
  readonly returningAdmin: boolean;
  /** Too old for a mesh with added admins, and to become one. */
  readonly needsUpdate: boolean;
}

export function pendingRows(
  pending: readonly PendingMember[],
  thisMember: string | null,
  names: ReadonlyMap<string, string> | Readonly<Record<string, string>>,
): PendingRow[] {
  const lookup: ReadonlyMap<string, string> =
    names instanceof Map ? (names as ReadonlyMap<string, string>) : new Map(Object.entries(names));
  return pending.map((device) => ({
    memberId: device.member_id,
    name: device.name,
    fingerprint: device.fingerprint || deviceFingerprint(device.member_id),
    via:
      thisMember !== null && device.via.toLowerCase() === thisMember.toLowerCase()
        ? null
        : (lookup.get(device.via) ?? device.via),
    at: device.at,
    expiresAt: device.expires_at,
    returningAdmin: device.returning === 'admin',
    needsUpdate: (device as NeedsUpdateWire).needs_update === true,
  }));
}

/** Whether a waiting join is a machine's: a full member, with no preset to choose (V5.1). */
export function isMachineJoin(memberId: string): boolean {
  return memberId.startsWith('m-');
}

/** Whether an approval makes the machine an admin too. */
export interface ApproveAdmin {
  readonly admin?: boolean;
  readonly anyway?: boolean;
}

/**
 * Approve… : a phone or tablet in, with `preset` on `to` (`*computers` or one computer; ruling
 * 17). A machine goes in as a full member, so neither is sent for it (V5.1); it may be made an
 * admin at once (`anyway`: past machines that can't be reached).
 */
export function approveRequest(
  member: string,
  preset: MeshPreset,
  to: string,
  { admin = false, anyway = false }: ApproveAdmin = {},
): Request | MeshAdminWireRequest {
  if (isMachineJoin(member)) {
    return {
      type: 'mesh_approve',
      member,
      ...(admin ? { admin, ...(anyway ? { anyway } : {}) } : {}),
    };
  }
  return { type: 'mesh_approve', member, preset, to };
}

/** Refuse… : the phone is told its request was refused. */
export function refuseRequest(member: string): Request {
  return { type: 'mesh_refuse', member };
}

/** A device invite: the QR's payload and when it stops working (Unix seconds). */
export interface MeshDeviceInvite {
  readonly payload: string;
  readonly expiresAt: number;
}

/** `mesh_invite_result`, or null for any other reply. */
export function inviteFrom(response: Response): MeshDeviceInvite | null {
  if (response.type !== 'mesh_invite_result') return null;
  return { payload: response.payload, expiresAt: response.expires_at };
}

/**
 * The joins a `SubscribeMesh` frame carries (ruling 31): a `snapshot`'s `pending`, or a
 * `{type: 'pending', pending}` frame's full list; a snapshot always carries them. Undefined for any
 * other frame: the list stays as it was.
 */
export function pendingFromFrame(frame: unknown): PendingMember[] | undefined {
  if (typeof frame !== 'object' || frame === null) return undefined;
  const { type, pending } = frame as { type?: unknown; pending?: unknown };
  if ((type !== 'snapshot' && type !== 'pending') || !Array.isArray(pending)) return undefined;
  // An older daemon leaves the fingerprint out: work it out from the member ID.
  return pending.filter(isPendingMember).map((device) => ({
    ...device,
    fingerprint:
      typeof device.fingerprint === 'string' && device.fingerprint !== ''
        ? device.fingerprint
        : deviceFingerprint(device.member_id),
  }));
}

/** Whether `value` reads as a `PendingMember` (anything else in the list is skipped). */
function isPendingMember(
  value: unknown,
): value is Omit<PendingMember, 'fingerprint'> & { fingerprint?: unknown } {
  if (typeof value !== 'object' || value === null) return false;
  const device = value as Record<string, unknown>;
  return (
    typeof device.member_id === 'string' &&
    typeof device.name === 'string' &&
    typeof device.at === 'number' &&
    typeof device.expires_at === 'number' &&
    typeof device.via === 'string'
  );
}

/**
 * This machine's own join as a `SubscribeMesh` frame carries it (V8): a snapshot's or a
 * `{type: 'joining', joining}` frame's; null when there is none. Undefined for any other frame.
 */
export function joiningFromFrame(frame: unknown): MeshJoining | null | undefined {
  if (typeof frame !== 'object' || frame === null) return undefined;
  const { type, joining } = frame as { type?: unknown; joining?: unknown };
  if (type !== 'snapshot' && type !== 'joining') return undefined;
  if (typeof joining !== 'object' || joining === null) return null;
  const { fingerprint, state } = joining as Record<string, unknown>;
  const known = state === 'waiting' || state === 'refused' || state === 'expired';
  return typeof fingerprint === 'string' && known ? (joining as MeshJoining) : null;
}

/** Whether a raw `SubscribeMesh` frame is a `pending` frame: no member entry, no roster change. */
export function isPendingFrame(frame: unknown): boolean {
  return (
    typeof frame === 'object' && frame !== null && (frame as { type?: unknown }).type === 'pending'
  );
}

/** A phone or tablet's session open on this computer (C45, ruling 33). */
export interface DeviceSession {
  readonly session: string;
  readonly memberId: string;
  /** When it opened, Unix seconds. */
  readonly since: number;
  /** The address it came from (the hub's, through the hub). */
  readonly address: string;
  readonly viaHub: boolean;
}

function deviceSessionFrom(value: unknown): DeviceSession | null {
  if (typeof value !== 'object' || value === null) return null;
  const raw = value as Record<string, unknown>;
  if (
    typeof raw.session !== 'string' ||
    typeof raw.member_id !== 'string' ||
    typeof raw.since !== 'number' ||
    // Ruling 33 addendum: always a bool, true through the hub.
    typeof raw.via_hub !== 'boolean'
  ) {
    return null;
  }
  return {
    session: raw.session,
    memberId: raw.member_id,
    since: raw.since,
    address: typeof raw.address === 'string' ? raw.address : '',
    viaHub: raw.via_hub,
  };
}

/**
 * This computer's device sessions a raw `SubscribeMesh` frame carries (ruling 33: the stream is
 * their only source): a snapshot's `device_sessions`, which it always carries, or a
 * `device_sessions` frame's full list; undefined for any other frame (the list stays as it was).
 * Unreadable entries are skipped.
 */
export function sessionsFromFrame(frame: unknown): DeviceSession[] | undefined {
  if (typeof frame !== 'object' || frame === null) return undefined;
  const raw = frame as { type?: unknown; device_sessions?: unknown; sessions?: unknown };
  const list =
    raw.type === 'snapshot'
      ? raw.device_sessions
      : raw.type === 'device_sessions'
        ? raw.sessions
        : undefined;
  if (!Array.isArray(list)) return undefined;
  return list.flatMap((value) => {
    const session = deviceSessionFrom(value);
    return session === null ? [] : [session];
  });
}

/** One session's line under its phone's row; `text` still holds `<time>` (local HH:MM). */
export interface DeviceSessionLine {
  readonly session: string;
  readonly since: number;
  readonly text: string;
}

/** `member`'s sessions on this computer, oldest first. */
export function sessionLines(
  sessions: readonly DeviceSession[],
  member: string,
): DeviceSessionLine[] {
  return sessions
    .filter((session) => session.memberId === member)
    .sort(
      (a, b) => a.since - b.since || (a.session < b.session ? -1 : a.session > b.session ? 1 : 0),
    )
    .map((session) => ({
      session: session.session,
      since: session.since,
      text: session.viaHub
        ? MESH_DEVICE_JOIN_TEXTS.sessionViaHub
        : deviceJoinText(MESH_DEVICE_JOIN_TEXTS.sessionDirect, { address: session.address }),
    }));
}
