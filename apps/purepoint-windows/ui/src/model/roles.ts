// What the palette and a chat say of a role (ROLE-13): which one an agent starts in, what holds it
// to that, and what changed in a role's file since the person approved it. Pure. The Mac's
// counterpart is Models/Roles.swift; `pu role approve` (crates/pu-cli/src/commands/role.rs) shows
// the same changes.
import type { AgentDefInfo, RoleInfo } from '../protocol';
import { createsWorktree } from './agentVariant.ts';
import type { CommandPaletteItem } from './commandPalette.ts';

/** The role of an agent that is started in none: it may do everything the person may. */
export const FULL_ROLE = 'full';

/** What the palette asks for the roles there are, and tells of an approval. */
export interface RoleSource {
  /** The roles of the project where it starts, or null when that computer has none to offer. */
  list(): Promise<readonly RoleInfo[] | null>;
  /** Approves `role` as it was shown; what went wrong, or null. */
  approve(role: RoleInfo): Promise<string | null>;
}

/**
 * Whether the palette asks for a role at all. Someone who has written none and starts a plain
 * agent sees nothing of them.
 */
export function rolesAreOffered(
  roles: readonly RoleInfo[],
  starts: string,
  chosen: string,
): boolean {
  return (
    starts !== FULL_ROLE || chosen !== FULL_ROLE || roles.some((role) => role.place !== 'built_in')
  );
}

/** The agent `item` starts and the role it is set up with; null when it has none. */
export function startsInRole(
  item: CommandPaletteItem,
): { readonly agent: string; readonly role: string } | null {
  if (item.kind === 'builtIn') {
    const { variant } = item;
    if (createsWorktree(variant) || variant.id === 'terminal') return null;
    return { agent: variant.id, role: FULL_ROLE };
  }
  return item.kind === 'agentDef' ? definitionRole(item.def) : null;
}

/** Whether a role can be chosen for its agents: not for a terminal or a command of its own. */
const takesRole = (def: AgentDefInfo): boolean =>
  def.agent_type !== 'terminal' && (def.command ?? '') === '';

function definitionRole(def: AgentDefInfo) {
  // One it names is never left out, even where none can be chosen: the daemon then says why the
  // agent can't be held to it.
  const role = def.role ?? (takesRole(def) ? FULL_ROLE : null);
  return role === null ? null : { agent: def.agent_type, role };
}

/** The line under the chosen role, and whether an agent can't start in it now. */
export interface RoleNote {
  readonly text: string;
  readonly blocks: boolean;
  /** It is the person's approval that is missing. */
  readonly awaitsApproval?: boolean;
}

const HELD = "Held to it by PurePoint's checks, not by a sandbox.";

/** A role that names no commands. */
const OWN_SHELL = 'It limits what the agent does through PurePoint, not its own shell and files.';

/** What holds an agent with a role to it, for a role's note and a chat's header. */
export const roleEnforcement = (name: string): string => `This agent's role is ${name}. ${HELD}`;

/** What to say of `role`, chosen for `agent`; null for Full, which needs no words. */
export function roleNote(name: string, role: RoleInfo | undefined, agent: string): RoleNote | null {
  if (name === FULL_ROLE) return null;
  if (role === undefined) return { text: `There is no role ${name} here.`, blocks: true };
  if (role.problem !== undefined) {
    return { text: `Its file can't be used: ${plainText(role.problem)}`, blocks: true };
  }
  if (role.role?.commands !== undefined && agent !== 'claude') {
    return {
      text: 'It names the commands an agent may run, and only Claude can be held to that.',
      blocks: true,
    };
  }
  if (!role.approved) {
    return {
      text:
        role.approved_before === undefined
          ? 'Nobody has approved this role yet. Read it first.'
          : 'This role changed since you approved it.',
      blocks: true,
      awaitsApproval: true,
    };
  }
  const says = plainText(role.role?.description.trim() ?? '');
  const held = role.role?.commands === undefined ? OWN_SHELL : `${ownTools(role)} ${HELD}`;
  return { text: says === '' ? held : `${says} ${held}`, blocks: false };
}

/** Which of the person's own tools a role that names its commands has. */
function ownTools({ role }: RoleInfo): string {
  const tools = (role?.tools ?? []).map(plainText);
  return tools.length === 0
    ? 'It has none of your own tools.'
    : `Of your own tools it has ${tools.join(', ')}.`;
}

/** A line of a role's file as the person reviews it. */
export interface RoleLine {
  /** A `gap` stands for lines that did not change. */
  readonly kind: 'same' | 'added' | 'removed' | 'gap';
  readonly text: string;
}

const lines = (text: string): string[] => {
  const all = text.split(/\r?\n/);
  if (all.at(-1) === '') all.pop();
  return all;
};

/** How many lines that did not change are shown around those that did. */
const CONTEXT = 2;

/** What there is to approve: the file, or what changed in it. */
export function roleReview(role: RoleInfo): RoleLine[] {
  const now = lines(role.content);
  const shown = ({ kind, text }: RoleLine): RoleLine => ({ kind, text: plainText(text) });
  if (role.approved_before === undefined) {
    return now.map((text) => shown({ kind: 'same', text }));
  }
  const all = lineChanges(lines(role.approved_before), now);
  const near = all.map((_, at) =>
    all.slice(Math.max(0, at - CONTEXT), at + CONTEXT + 1).some(({ kind }) => kind !== 'same'),
  );
  return all.flatMap((line, at) => {
    if (near[at] === true) return [shown(line)];
    return at === 0 || near[at - 1] === true ? [{ kind: 'gap' as const, text: '' }] : [];
  });
}

/** Every line of both, each once when both have it. */
function lineChanges(before: readonly string[], now: readonly string[]): RoleLine[] {
  const shorter = Math.min(before.length, now.length);
  let first = 0;
  while (first < shorter && before[first] === now[first]) first += 1;
  let last = 0;
  while (last < shorter - first && before.at(-1 - last) === now.at(-1 - last)) last += 1;
  const same = (part: readonly string[]) => part.map((text) => ({ kind: 'same' as const, text }));
  const old = before.slice(first, before.length - last);
  const fresh = now.slice(first, now.length - last);
  // How many lines both still have in common from each place on. Two files too long for that count
  // as having none.
  const width = fresh.length + 1;
  const small = old.length * width <= 4_000_000;
  const common = new Uint32Array(small ? (old.length + 1) * width : 0);
  const rest = (b: number, n: number) => common[b * width + n] ?? 0;
  if (small) {
    for (let b = old.length - 1; b >= 0; b -= 1) {
      for (let n = fresh.length - 1; n >= 0; n -= 1) {
        common[b * width + n] =
          old[b] === fresh[n] ? rest(b + 1, n + 1) + 1 : Math.max(rest(b + 1, n), rest(b, n + 1));
      }
    }
  }
  const changed: RoleLine[] = [];
  let b = 0;
  let n = 0;
  for (;;) {
    const gone = old[b];
    const added = fresh[n];
    if (gone === undefined && added === undefined) break;
    if (small && gone !== undefined && gone === added) {
      changed.push({ kind: 'same', text: gone });
      b += 1;
      n += 1;
    } else if (gone !== undefined && (added === undefined || rest(b + 1, n) >= rest(b, n + 1))) {
      changed.push({ kind: 'removed', text: gone });
      b += 1;
    } else if (added !== undefined) {
      changed.push({ kind: 'added', text: added });
      n += 1;
    }
  }
  return [...same(now.slice(0, first)), ...changed, ...same(now.slice(now.length - last))];
}

/**
 * `text` with the characters written out that show nothing or move what is shown: a role's file
 * comes with the project, and must look like what it says.
 */
export function plainText(text: string): string {
  return text.replace(
    // eslint-disable-next-line no-control-regex
    /[\u0000-\u0008\u000a-\u001f\u007f-\u009f\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g,
    (c) => `\\u{${(c.codePointAt(0) ?? 0).toString(16)}}`,
  );
}
