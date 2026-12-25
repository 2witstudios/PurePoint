// Who is an admin of the mesh, and what a screen needs to make one, stop one, or say who stays one
// when the recovery key is used. A founding admin was made by the recovery key (or made the mesh):
// it can make others, and only the key ends its role. Any admin can stop an added one. Pure.

import type { MeshPolicyConflict } from '../protocol';
import { PAGE_WORDS, pageWords } from './machinesPage.ts';
import {
  type DaemonRefusal,
  type MeshRoster,
  meshDetail,
  meshIsAdmin,
  refusalMessage,
  rosterName,
} from './meshMachines.ts';
import { type MeshAdminEntry, adminsFrom, idsFrom, nameList } from './meshAdminList.ts';

/** A member's roster name, else its ID: an admin's maker may have left the mesh since. */
function nameOf(roster: MeshRoster | null, id: string): string {
  return id === roster?.thisMember ? pageWords('<here>') : (rosterName(roster, id) ?? id);
}

/** `member`'s role, when it is an admin. */
export function adminEntry(roster: MeshRoster | null, member: string): MeshAdminEntry | undefined {
  return roster?.admins.find((admin) => admin.memberId === member);
}

/** The machines that can make an admin: "attic or studio"; empty when none is known. */
export function foundingNames(roster: MeshRoster | null): string {
  return nameList(
    (roster?.admins ?? [])
      .filter((admin) => admin.founding)
      .map((admin) => nameOf(roster, admin.memberId)),
    'or',
  );
}

/** Every admin but this machine: who can give it the key it waits for. */
export function otherAdminNames(roster: MeshRoster): string {
  return nameList(
    roster.admins
      .filter((admin) => admin.memberId !== roster.thisMember)
      .map((admin) => nameOf(roster, admin.memberId)),
    'or',
  );
}

/** The role line on a machine's page. */
export function roleLine(roster: MeshRoster, member: string): string {
  const entry = adminEntry(roster, member);
  if (entry === undefined) return PAGE_WORDS.roleNone;
  if (entry.founding || entry.addedBy === null) return PAGE_WORDS.roleFounding;
  return pageWords(PAGE_WORDS.roleAdded, { admin: nameOf(roster, entry.addedBy) });
}

/** This PC's page: every admin, and who added it. */
export function adminLine(roster: MeshRoster): string {
  return roster.admins
    .map(({ memberId, addedBy }) => {
      const name = memberId === roster.thisMember ? pageWords('<this>') : nameOf(roster, memberId);
      return addedBy === null
        ? name
        : pageWords(PAGE_WORDS.adminListAdded, { name, admin: nameOf(roster, addedBy) });
    })
    .join(', ');
}

// MARK: - Checking the other machines

/** The machines that stand in the way of a new admin, by name. */
export interface MachinesInTheWay {
  /** Too old: nothing gets past them but an update. */
  readonly needsUpdate: readonly string[];
  /** No answer: the person may go ahead anyway. */
  readonly unreachable: readonly string[];
  /** The one to become an admin didn't answer. It has to: its key comes from its session. */
  readonly newAdmin: string | null;
}

/**
 * Names the machines in a `mesh_admin_check_result`, or in a refusal's `detail`. `newAdmin` is the
 * member to become an admin; null for one that is still joining, which the check leaves out.
 */
export function machinesInTheWay(
  value: unknown,
  roster: MeshRoster | null,
  newAdmin: string | null,
): MachinesInTheWay {
  const { needs_update, unreachable } = (value ?? {}) as Record<string, unknown>;
  const names = (ids: readonly string[]) => ids.map((id) => nameOf(roster, id));
  const silent = idsFrom(unreachable);
  return {
    needsUpdate: names(idsFrom(needs_update)),
    unreachable: names(silent.filter((id) => id !== newAdmin)),
    newAdmin: newAdmin !== null && silent.includes(newAdmin) ? nameOf(roster, newAdmin) : null,
  };
}

/** Why an admin wasn't made: the machines to list, or a line to show. */
export type AdminRefusal =
  | { readonly machines: MachinesInTheWay }
  | { readonly line: string; readonly machines?: undefined };

const MACHINE_CODES: readonly string[] = ['MACHINES_NEED_UPDATE', 'MACHINES_UNREACHABLE'];

/** `name`: the machine the request was about; `newAdmin` as in `machinesInTheWay`. */
export function adminRefusal(
  refusal: DaemonRefusal,
  name: string | null,
  roster: MeshRoster | null,
  newAdmin: string | null = null,
): AdminRefusal {
  if (MACHINE_CODES.includes(refusal.code)) {
    const machines = machinesInTheWay(refusal.detail, roster, newAdmin);
    if (machines.needsUpdate.length + machines.unreachable.length > 0 || machines.newAdmin !== null)
      return { machines };
  }
  return { line: refusalMessage(refusal, name, roster) };
}

/** The join went through and the admin step didn't: the approval's `admin_error`. */
export function joinedWithoutAdmin(
  refusal: DaemonRefusal,
  name: string,
  roster: MeshRoster | null,
): string {
  let line = refusalMessage(refusal, name, roster);
  // The table's row would say "every machine"; the daemon's sentence names the ones it means.
  if (MACHINE_CODES.includes(refusal.code)) line = refusal.message;
  // The sentence ends by saying so itself.
  line = line.replace(/ Try again\.$/, '');
  return pageWords(PAGE_WORDS.adminApproveFailed, {
    name,
    reason: /[.!?]$/.test(line) ? line : `${line}.`,
  });
}

/** Where to approve a machine that is being added. */
export function approveStep(roster: MeshRoster | null): string {
  // No roster yet: this PC just made the mesh, or the page would offer no code.
  if (roster === null || (meshIsAdmin(roster) && roster.rootKey)) return PAGE_WORDS.joinApproveHere;
  return pageWords(PAGE_WORDS.joinApproveElsewhere, {
    admins: otherAdminNames(roster) || 'an admin machine',
  });
}

// MARK: - The recovery key

/** What the daemon leaves out of a name in its sentence: controls, and what turns the text. */
const HIDDEN = /[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu;

/** What `conflict` said of members the other side removed that are still in the mesh, now settled. */
export function stillHere(
  conflict: MeshPolicyConflict | null,
  roster: MeshRoster | null,
): string[] {
  if (conflict?.recovery !== true) return [];
  return (
    (roster?.members ?? [])
      .map(({ name }) => pageWords(PAGE_WORDS.settleStays, { name: name.replace(HIDDEN, '') }))
      // From its start: "mini" isn't meant where "old mini" is.
      .filter((line) => conflict.message.includes(`. ${line}`))
  );
}

/** An admin the person may keep or drop as the recovery key is used. */
export interface AdminChoice {
  readonly id: string;
  readonly name: string;
  /** Who added it, or that only the key removes it. */
  readonly how: string;
  /** Only the other side of a conflict has it: it joins this machine's roster only when kept. */
  readonly unknownHere: boolean;
  /** The other side of a conflict removed it: it leaves the mesh unless the person keeps it. */
  readonly removedThere: boolean;
  /** This machine, which is asked about only when `removedThere`: the key can't drop it. */
  readonly thisMachine: boolean;
}

/** The admins to ask about as a recovery key dialog opens, both sides' in a conflict it settles. */
export function adminsForKey(roster: MeshRoster | null): readonly MeshAdminEntry[] {
  const here = roster?.admins ?? [];
  const there = roster?.rivalAdmins ?? [];
  // One the other side removed may be an admin here too: it is what it is here.
  const ids = new Set(here.map(({ memberId }) => memberId));
  const removed = new Set(
    there.filter((admin) => admin.removedThere).map(({ memberId }) => memberId),
  );
  return [
    ...here.map((admin) => ({ ...admin, removedThere: removed.has(admin.memberId) })),
    ...there.filter(({ memberId }) => !ids.has(memberId)),
  ];
}

/**
 * Every admin the key's use must name: all but the one it removes, and this machine, unless the other
 * side removed it. That one comes first.
 */
export function adminChoices(
  admins: readonly MeshAdminEntry[],
  roster: MeshRoster | null,
  removed: string | null,
): AdminChoice[] {
  // This machine's roster may lack an admin only the other side has: it goes by its name there.
  const nameThere = (id: string) =>
    id === roster?.thisMember || rosterName(roster, id) !== null
      ? null
      : (admins.find(({ memberId }) => memberId === id)?.rivalName ?? null);
  const named = (id: string) => nameThere(id) ?? nameOf(roster, id);
  const isThis = (id: string) => id === roster?.thisMember;
  const asked = admins.filter(
    ({ memberId, removedThere }) => (removedThere || !isThis(memberId)) && memberId !== removed,
  );
  const own = asked
    .filter(({ memberId }) => isThis(memberId))
    .map(({ memberId, removedThere }) => ({
      id: memberId,
      name: pageWords('<this>'),
      how: PAGE_WORDS.keepHere,
      unknownHere: false,
      removedThere,
      thisMachine: true,
    }));
  const others = asked
    .filter(({ memberId }) => !isThis(memberId))
    .map(({ memberId, addedBy, removedThere }) => ({
      id: memberId,
      name: named(memberId),
      how:
        addedBy === null
          ? PAGE_WORDS.keepFounding
          : pageWords(PAGE_WORDS.keepAdded, { admin: named(addedBy) }),
      unknownHere: nameThere(memberId) !== null,
      removedThere,
      thisMachine: false,
    }));
  return [...own, ...others];
}

/** What a row says under its name: a note, and what happens to one the other side removed. */
export function choiceText(
  { name, how, unknownHere, removedThere, thisMachine }: AdminChoice,
  isNew: boolean,
): { readonly note: string; readonly warning: string | null } {
  return {
    note: [
      how,
      ...(unknownHere && !removedThere ? [pageWords(PAGE_WORDS.keepOther)] : []),
      // This machine's fixed row was there before.
      ...(isNew && !thisMachine ? [PAGE_WORDS.keepNew] : []),
    ].join(' · '),
    warning: !removedThere
      ? null
      : thisMachine
        ? PAGE_WORDS.keepRemovedHere
        : pageWords(PAGE_WORDS.keepRemovedThere, { name }),
  };
}

/**
 * The boxes to untick for the person: one the other side removed is kept only when they say so.
 * `before` is the list they already answered for, whose answers stand.
 */
export function droppedUnasked(
  admins: readonly AdminChoice[],
  before: readonly AdminChoice[] = [],
): string[] {
  const asked = new Set(before.filter((admin) => admin.removedThere).map(({ id }) => id));
  return admins.filter((admin) => admin.removedThere && !asked.has(admin.id)).map(({ id }) => id);
}

/** A refused recovery key: what to say, and the admins to ask about again on `CONFIRM_ADMINS`. */
export interface RecoveryRefusal {
  readonly line: string;
  readonly admins?: readonly AdminChoice[];
}

export function recoveryRefusal(
  refusal: DaemonRefusal,
  name: string,
  roster: MeshRoster | null,
  removed: string | null,
): RecoveryRefusal {
  const line = refusalMessage(refusal, name, roster);
  if (refusal.code !== 'CONFIRM_ADMINS') return { line };
  const listed = adminsFrom(meshDetail(refusal.detail)?.admins);
  return { line, admins: adminChoices(listed, roster, removed) };
}

/** What the recovery key's request says of the other admins; nothing when there is none. */
export interface KeepAndDrop {
  readonly keep?: string[];
  readonly drop?: string[];
}

export function keepAndDrop(
  admins: readonly AdminChoice[],
  dropped: ReadonlySet<string>,
): KeepAndDrop {
  if (admins.length === 0) return {};
  const ids = admins.map(({ id }) => id);
  return { keep: ids.filter((id) => !dropped.has(id)), drop: ids.filter((id) => dropped.has(id)) };
}
