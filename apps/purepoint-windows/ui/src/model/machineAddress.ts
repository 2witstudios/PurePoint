// Port of the C28 parts of apps/purepoint-macos/purepoint-macos/Models/MeshModels.swift, itself a
// port of pu_core::mesh::machine_address (MESH-ISSUE.31): the `<machine>:<id>` address the apps
// parse when an ID is pasted (C43 Labels), and the roster-name rule. All three are checked against
// docs/reference/fixtures/machine-address/addresses.json; keep them identical.
//
// - Grammar: an argument is an address only when it splits at its first `:` into a non-empty
//   machine and an agent (`ag-…`) or worktree (`wt-…`) ID. Anything else, a path or a `C:\…`
//   drive letter included, is not an address.
// - Resolution, in order: this machine (`local`, or its own member ID or roster name); a roster
//   machine by member ID or roster name (exact, no case folding; never a device); otherwise
//   `UNKNOWN_MACHINE`, naming where it looked.

/** The machine name that always means this computer. */
export const LOCAL = 'local';
/** The error code for a machine that resolves nowhere. */
export const UNKNOWN_MACHINE = 'UNKNOWN_MACHINE';

export type MachineAddressKind = 'agent' | 'worktree';

export interface MachineAddress {
  readonly machine: string;
  readonly id: string;
  readonly kind: MachineAddressKind;
}

export interface MeshRosterMember {
  readonly id: string;
  readonly kind: 'computer' | 'device';
  readonly name: string;
}

/** This machine's mesh: its own member ID and the roster. */
export interface MachineMesh {
  readonly me: string;
  readonly roster: readonly MeshRosterMember[];
}

export type MachineTarget =
  | { readonly target: 'local' }
  | {
      readonly target: 'mesh';
      readonly member_id: string;
      readonly name: string;
    };

export interface MachineUnresolved {
  readonly error: typeof UNKNOWN_MACHINE;
  readonly message: string;
}

// Unicode White_Space (Rust's `char::is_whitespace`; JS `\s` adds U+FEFF, which is not) and the
// C0/C1 controls (`char::is_control`).
const WS =
  '\\u0009-\\u000d\\u0020\\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000';
const CONTROL = '\\u0000-\\u001f\\u007f-\\u009f';
const WHITESPACE_OR_CONTROL = new RegExp(`[${WS}${CONTROL}]`, 'u');
const WHITESPACE = new RegExp(`[${WS}]`, 'u');
const HAS_CONTROL = new RegExp(`[${CONTROL}]`, 'u');
const EDGE_WHITESPACE = new RegExp(`^[${WS}]+|[${WS}]+$`, 'gu');
const ID_REST = /^[A-Za-z0-9_-]+$/;

/** `arg` as an address, or null when it is not one. */
export function parseMachineAddress(arg: string): MachineAddress | null {
  const colon = arg.indexOf(':');
  if (colon < 0) return null;
  const machine = arg.slice(0, colon);
  const id = arg.slice(colon + 1);
  if (machine === '' || WHITESPACE_OR_CONTROL.test(machine)) return null;
  const kind: MachineAddressKind | null = id.startsWith('ag-')
    ? 'agent'
    : id.startsWith('wt-')
      ? 'worktree'
      : null;
  if (kind === null || !ID_REST.test(id.slice(3))) return null;
  return { machine, id, kind };
}

/** Resolve `machine` in `mesh` (C28's order); null when this machine is in none. */
export function resolveMachine(
  machine: string,
  mesh: MachineMesh | null,
): MachineTarget | MachineUnresolved {
  if (machine === LOCAL) return { target: 'local' };
  if (mesh) {
    const computers = mesh.roster.filter((member) => member.kind === 'computer');
    const byId = computers.find((member) => member.id === machine);
    const byName = computers.filter((member) => member.name === machine);
    if (!byId && byName.length > 1) {
      const ids = byName.map((member) => member.id).join(', ');
      return {
        error: UNKNOWN_MACHINE,
        message: `${machine} names more than one machine in the mesh roster; use its member ID (${ids})`,
      };
    }
    const entry = byId ?? byName[0];
    if (entry) {
      return entry.id === mesh.me
        ? { target: 'local' }
        : { target: 'mesh', member_id: entry.id, name: entry.name };
    }
  }
  const list = (names: readonly string[]) => (names.length === 0 ? 'none' : names.join(', '));
  const looked = mesh
    ? `the mesh roster (${list(mesh.roster.filter((m) => m.kind === 'computer').map((m) => m.name))})`
    : 'no mesh (this machine is not in one)';
  return {
    error: UNKNOWN_MACHINE,
    message: `no machine is called ${quoted(machine)}: looked in ${looked}; \`${LOCAL}\` means this machine`,
  };
}

/** `text` in double quotes with `"` and `\\` escaped, as the CLI's message prints it. */
function quoted(text: string): string {
  return `"${text.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
}

/** `--machine <flag>` beside an address is allowed only when both name the same computer. */
export function machineFlagConflict(flag: string, address: MachineAddress): string | null {
  return flag === address.machine
    ? null
    : `--machine ${flag} and the address ${address.machine}:${address.id} name different machines; use one of them`;
}

export type MeshMemberNameProblem = 'empty' | 'reserved' | 'colon' | 'whitespace';

/**
 * Why `name` can't be a roster name (C28 rulings 10 and 12), or null: printable and not empty, not
 * `local` in any case, and without `:` or whitespace, so `<name>:<id>` is one word. Mirrors
 * `pu_core::mesh::join::check_member_name`.
 */
export function meshMemberNameProblem(name: string): MeshMemberNameProblem | null {
  const trimmed = name.replace(EDGE_WHITESPACE, '');
  if (trimmed === '' || HAS_CONTROL.test(name)) return 'empty';
  if (/^local$/i.test(trimmed)) return 'reserved';
  if (name.includes(':')) return 'colon';
  if (WHITESPACE.test(name)) return 'whitespace';
  return null;
}
