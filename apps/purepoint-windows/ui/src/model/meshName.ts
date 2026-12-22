// A machine's name (MESH-NAME): the one its mesh roster entry holds, the same on every machine and
// in `<name>:<id>` addresses. Outside a mesh, this PC goes by its host name. Rename… checks a new
// name as the daemon will (`check_member_name` and the roster's uniqueness): the words are the
// shared fixture's (`docs/reference/fixtures/mesh-grants`, `nameCases`).
import { MESH_ADMIN_TEXTS, meshAdminText } from './meshGrants.ts';
import type { MeshRoster } from './meshMachines.ts';

/** The address word that always means this machine; no member may be called it. */
const RESERVED = 'local';

/** The name this PC goes by when no roster or host name is known yet. */
export const THIS_PC = 'This PC';

/** This PC's name: its roster entry's in a mesh, else its host name. */
export function localMachineName(roster: MeshRoster | null, hostName: string | null): string {
  const own = roster?.members.find((member) => member.id === roster.thisMember)?.name;
  return own ?? (hostName !== null && hostName.trim() !== '' ? hostName.trim() : THIS_PC);
}

/**
 * Why `name` can't be `member`'s new name, as the dialog says it; null when it can (its own
 * name included). `roster` is every member, by ID and name.
 */
export function meshNameProblem(
  name: string,
  member: string,
  roster: readonly { readonly id: string; readonly name: string }[],
): string | null {
  const trimmed = name.trim();
  if (trimmed === '') return MESH_ADMIN_TEXTS.nameEmpty;
  if (trimmed.toLowerCase() === RESERVED) return MESH_ADMIN_TEXTS.nameReserved;
  if (trimmed.includes(':')) return MESH_ADMIN_TEXTS.nameColon;
  if (/\s/.test(trimmed)) return MESH_ADMIN_TEXTS.nameSpace;
  const holder = roster.find(
    (other) => other.id !== member && other.name.toLowerCase() === trimmed.toLowerCase(),
  );
  return holder === undefined ? null : meshAdminText(MESH_ADMIN_TEXTS.nameTaken, holder.name);
}
