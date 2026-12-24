// The admins the daemon lists (`mesh_status`, and the `detail` of a refusal), and how a sentence
// names several machines.

/** An admin in force. */
export interface MeshAdminEntry {
  readonly memberId: string;
  /** The recovery key made it one, so it can make others and only the key ends its role. */
  readonly founding: boolean;
  /** The founding admin that added it; null for a founding one. It may have left the mesh since. */
  readonly addedBy: string | null;
  /**
   * It is an admin only on the other side of a conflict that the recovery key settles, by this name
   * there: this machine's roster may not have it. Null for an admin in force here.
   */
  readonly rivalName: string | null;
  /** The other side of that conflict removed it from the mesh; it may still be an admin here. */
  readonly removedThere: boolean;
}

/** A wire list of admins; an entry that can't be read is skipped. */
export function adminsFrom(value: unknown): MeshAdminEntry[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((entry: unknown) => {
    if (typeof entry !== 'object' || entry === null) return [];
    const { member_id, founding, added_by, rival_name, removed_there } = entry as Record<
      string,
      unknown
    >;
    if (typeof member_id !== 'string') return [];
    return [
      {
        memberId: member_id,
        founding: founding === true,
        addedBy: typeof added_by === 'string' ? added_by : null,
        rivalName: typeof rival_name === 'string' ? rival_name : null,
        removedThere: removed_there === true,
      },
    ];
  });
}

export function idsFrom(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string') : [];
}

/** "attic", "attic and den", "attic, den and studio". */
export function nameList(names: readonly string[], word: 'and' | 'or'): string {
  const last = names.at(-1);
  if (last === undefined || names.length === 1) return last ?? '';
  return `${names.slice(0, -1).join(', ')} ${word} ${last}`;
}
