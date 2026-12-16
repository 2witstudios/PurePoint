// Port of the C28 parts of apps/purepoint-macos/purepoint-macos/Models/MeshModels.swift, itself a
// port of pu_core::mesh::machine_address (MESH-ISSUE.31): the `<machine>:<id>` address the apps
// parse when an ID is pasted (C43 Labels), and the roster-name rule. All three are checked against
// docs/reference/fixtures/machine-address/addresses.json; keep them identical.
//
// - Grammar: an argument is an address only when it splits at its first `:` into a non-empty
//   machine and an agent (`ag-…`) or worktree (`wt-…`) ID. Anything else, a path or a `C:\…`
//   drive letter included, is not an address.
// - Resolution, in order: this computer (`local`, or its own member ID or roster name); a roster
//   computer by member ID or roster name (exact, no case folding; never a device); an SSH machine
//   of that name in any case, which is its raw forward when trusted, the roster computer it was
//   enrolled as, or else `NOT_ENROLLED` (MESH-SSH); otherwise `UNKNOWN_MACHINE`, naming where it
//   looked. A roster computer wins over an SSH machine of the same name.

/** The machine name that always means this computer. */
export const LOCAL = 'local';
/** The error code for a machine that resolves nowhere. */
export const UNKNOWN_MACHINE = 'UNKNOWN_MACHINE';
/** The error code for an SSH machine neither in the mesh nor trusted (MESH-SSH). */
export const NOT_ENROLLED = 'NOT_ENROLLED';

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

/** A registered SSH machine: the member it was enrolled as, if it was, and trusted SSH. */
export interface SshMachinePlace {
  readonly name: string;
  readonly member_id?: string | null;
  readonly trusted?: boolean;
}

/** Where an address can lead from this computer: its mesh, when it is in one, and its SSH machines. */
export interface MachinePlaces {
  readonly mesh: { readonly me: string; readonly roster: readonly MeshRosterMember[] } | null;
  readonly ssh: readonly SshMachinePlace[];
}

export type MachineTarget =
  | { readonly target: 'local' }
  | {
      readonly target: 'mesh';
      readonly member_id: string;
      readonly name: string;
      readonly shadows_ssh: boolean;
    }
  | { readonly target: 'ssh'; readonly name: string };

export interface MachineUnresolved {
  readonly error: typeof UNKNOWN_MACHINE | typeof NOT_ENROLLED;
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

/** Resolve `machine` in `places` (C28's order). */
export function resolveMachine(
  machine: string,
  places: MachinePlaces,
): MachineTarget | MachineUnresolved {
  if (machine === LOCAL) return { target: 'local' };
  const ssh = places.ssh.find((m) => m.name.toLowerCase() === machine.toLowerCase());
  const mesh = places.mesh;
  if (mesh) {
    const computers = mesh.roster.filter((member) => member.kind === 'computer');
    const byId = computers.find((member) => member.id === machine);
    const byName = computers.filter((member) => member.name === machine);
    if (!byId && byName.length > 1) {
      const ids = byName.map((member) => member.id).join(', ');
      return {
        error: UNKNOWN_MACHINE,
        message: `${machine} names more than one computer in the mesh roster; use its member ID (${ids})`,
      };
    }
    const entry = byId ?? byName[0];
    // The same computer under both names is one computer (R14).
    if (entry) return member(entry, mesh.me, ssh !== undefined && ssh.member_id !== entry.id);
  }
  if (ssh) return sshTarget(ssh, mesh);
  const list = (names: readonly string[]) => (names.length === 0 ? 'none' : names.join(', '));
  const looked = mesh
    ? `the mesh roster (${list(mesh.roster.filter((m) => m.kind === 'computer').map((m) => m.name))})`
    : 'no mesh (this computer is not in one)';
  return {
    error: UNKNOWN_MACHINE,
    message: `no computer is called ${quoted(machine)}: looked in ${looked} and the SSH machines (${list(places.ssh.map((m) => m.name))}); \`${LOCAL}\` means this computer`,
  };
}

function member(entry: MeshRosterMember, me: string, shadowsSsh: boolean): MachineTarget {
  if (entry.id === me) return { target: 'local' };
  return { target: 'mesh', member_id: entry.id, name: entry.name, shadows_ssh: shadowsSsh };
}

/**
 * An SSH machine (MESH-SSH): trusted, its raw forward; enrolled, the roster computer it is;
 * otherwise not reachable until it is one of them.
 */
function sshTarget(
  machine: SshMachinePlace,
  mesh: MachinePlaces['mesh'],
): MachineTarget | MachineUnresolved {
  const name = machine.name;
  if (machine.trusted) return { target: 'ssh', name };
  const choices =
    `enrol it with \`pu mesh join --ssh ${name}\` (its requests then run under the mesh policy), ` +
    `or turn on trusted SSH with \`pu machine trust ${name}\` (a raw forward with full authority)`;
  const memberId = machine.member_id;
  if (!memberId) {
    return { error: NOT_ENROLLED, message: `SSH machine ${name} is not in the mesh: ${choices}` };
  }
  const entry = mesh?.roster.find((m) => m.kind === 'computer' && m.id === memberId);
  if (mesh && entry) return member(entry, mesh.me, false);
  return {
    error: NOT_ENROLLED,
    message: `SSH machine ${name} was enrolled as ${memberId}, which is not in this computer's mesh roster: ${choices}`,
  };
}

/** `text` in double quotes with `"` and `\\` escaped, as the CLI's message prints it. */
function quoted(text: string): string {
  return `"${text.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"`;
}

/** The one line a mesh-over-SSH tie gets, or null. */
export function machineTargetNote(target: MachineTarget): string | null {
  if (target.target !== 'mesh' || !target.shadows_ssh) return null;
  return `note: ${target.name} is both a mesh computer (${target.member_id}) and an SSH machine that is another computer; using the mesh computer`;
}

/** `--machine <flag>` beside an address is allowed only when both name the same computer. */
export function machineFlagConflict(flag: string, address: MachineAddress): string | null {
  return flag === address.machine
    ? null
    : `--machine ${flag} and the address ${address.machine}:${address.id} name different computers; use one of them`;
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
