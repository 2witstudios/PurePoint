// The person's own tools (TOOL-7): MCP servers and programs that every agent gets, each kept and
// run by one computer. What the Agents & skills page shows of one, and what is typed to change it.
// Pure. The Mac's counterpart is Models/OwnTools.swift; the daemon's rules are in
// crates/pu-core/src/protocol/own_tools.rs.
import type { FoundTool, OwnTool, OwnToolInfo, Runs } from '../protocol';

/** A computer that can keep tools. */
export interface ToolPlace {
  /** The machine's ID; null for this PC. */
  readonly machineId: string | null;
  readonly name: string;
  readonly isHub: boolean;
  readonly isReachable: boolean;
}

export interface ListedTool {
  readonly id: string;
  readonly place: ToolPlace;
  readonly info: OwnToolInfo;
}

const placeId = ({ machineId }: ToolPlace): string => machineId ?? 'local';

export const isSamePlace = (a: ToolPlace, b: ToolPlace): boolean => a.machineId === b.machineId;

export const listedTool = (place: ToolPlace, info: OwnToolInfo): ListedTool => ({
  id: `tool:${placeId(place)}:${info.tool.name}`,
  place,
  info,
});

export const placeNote = ({ machineId, isHub, isReachable }: ToolPlace): string => {
  if (!isReachable) return 'not reachable';
  if (machineId === null) return isHub ? 'this computer · hub' : 'this computer';
  return isHub ? 'hub' : '';
};

/** Where a new tool goes unless the person says otherwise: one on the web runs once, on the hub. */
export function placeFor(kind: Runs['kind'], places: readonly ToolPlace[]): ToolPlace | undefined {
  const reachable = places.filter(({ isReachable }) => isReachable);
  const here = reachable.find(({ machineId }) => machineId === null) ?? reachable[0];
  return kind === 'web' ? (reachable.find(({ isHub }) => isHub) ?? here) : here;
}

// MARK: - Words

export const TOOL_KINDS: readonly { readonly value: Runs['kind']; readonly title: string }[] = [
  { value: 'web', title: 'MCP server (web)' },
  { value: 'server', title: 'MCP server (command)' },
  { value: 'program', title: 'Program' },
];

/** What a list row says at its right, and whether it waits for the person. */
export function toolNote({ state, missing = [], type_again = [] }: OwnToolInfo): {
  readonly text: string;
  readonly needsPerson: boolean;
} | null {
  switch (state) {
    case 'off':
      return { text: 'Off', needsPerson: false };
    case 'needs_sign_in':
      return { text: 'Sign in', needsPerson: true };
    case 'failed':
      return {
        text: missing.length + type_again.length > 0 ? 'Needs a value' : 'Not working',
        needsPerson: true,
      };
    case 'starting':
      return { text: 'Starting…', needsPerson: false };
    case 'ready':
    case 'running':
      return null;
  }
}

/** What the person has to do before agents can use a tool; null when nothing is wrong. */
export interface ToolTrouble {
  readonly text: string;
  readonly fix: 'sign-in' | 'value' | 'try';
}

export function toolTrouble({
  tool,
  info,
}: {
  tool: string;
  info: OwnToolInfo;
}): ToolTrouble | null {
  const { state, missing = [], type_again = [], problem, sign_in } = info;
  if (state === 'needs_sign_in') {
    const ended = sign_in?.state === 'expired';
    return {
      text: ended
        ? `Your sign-in to ${tool} has ended. Sign in again in your browser.`
        : `${tool} asks you to sign in. Your browser opens, and agents never see the sign-in.`,
      fix: 'sign-in',
    };
  }
  if (state !== 'failed') return null;
  if (missing.length > 0) {
    return {
      text:
        problem ??
        `Agents can’t use it until ${missing.join(' and ')} ${missing.length > 1 ? 'have values' : 'has a value'}.`,
      fix: 'value',
    };
  }
  if (type_again.length > 0) return { text: problem ?? 'Type it again.', fix: 'value' };
  return { text: problem ?? 'It could not be started.', fix: 'try' };
}

const day = (seconds: number): string =>
  new Date(seconds * 1000).toLocaleDateString(undefined, {
    day: 'numeric',
    month: 'long',
    year: 'numeric',
  });

export const toolOrigin = ({ added_by, added_at }: OwnToolInfo): string =>
  `Added by ${added_by === undefined ? 'you' : `the agent “${added_by.name}”`} on ${day(added_at)}`;

/** How the sign-in stands; null when there is none. */
export function signedInText({ sign_in }: OwnToolInfo): string | null {
  if (sign_in?.state !== 'signed_in') return null;
  return sign_in.until === undefined
    ? 'Signed in.'
    : `Signed in until ${new Date(sign_in.until * 1000).toLocaleString()}.`;
}

export const toolReach = ({ place }: ListedTool): string =>
  `Runs on ${place.name}, for every agent on all your computers`;

/** What a tool runs, in one line. */
export function runsText(runs: Runs): string {
  if (runs.kind === 'web') return runs.url;
  return [runs.command, ...runs.args]
    .map((part) => (/[\s"']|^$/.test(part) ? JSON.stringify(part) : part))
    .join(' ');
}

export function foundNote({ tool, from, already, problem }: FoundTool): string {
  const parts = [runsText(tool.runs), from.join(', ')];
  if (already !== undefined) parts.push(`already here as ${already}`);
  if (problem !== undefined) parts.push(problem);
  return parts.join(' · ');
}

// MARK: - Changing one

/** A name whose value is a secret: an environment variable or a header. */
export interface NamedRow {
  readonly key: number;
  readonly name: string;
  /** What was typed for it. Empty leaves it as it is. */
  readonly value: string;
}

/** A tool as its fields show it. */
export interface ToolDraft {
  readonly kind: Runs['kind'];
  readonly url: string;
  readonly command: string;
  /** One on each line. */
  readonly args: string;
  readonly folder: string;
  readonly named: readonly NamedRow[];
  /** The same for each secret that is part of a longer text, by its name. */
  readonly values: Readonly<Record<string, string>>;
  readonly timeLimit: number | null;
  readonly perChat: boolean;
  readonly bound: boolean;
}

/** The daemon's own limit for a call without one, in seconds. */
export const TIME_LIMIT = 300;

export const TIME_LIMITS = [30, 60, 120, TIME_LIMIT, 600, 1800, 3600] as const;

export function timeLimitTitle(seconds: number): string {
  if (seconds % 60 !== 0 || seconds === 0) return `${String(seconds)} seconds`;
  if (seconds === 60) return '1 minute';
  return seconds === 3600 ? '1 hour' : `${String(seconds / 60)} minutes`;
}

export function toolDraft(tool: OwnTool): ToolDraft {
  const { runs } = tool;
  const names = runs.kind === 'web' ? runs.headers : runs.env;
  return {
    kind: runs.kind,
    url: runs.kind === 'web' ? runs.url : '',
    command: runs.kind === 'web' ? '' : runs.command,
    args: runs.kind === 'web' ? '' : runs.args.join('\n'),
    folder: runs.kind === 'server' ? (runs.folder ?? '') : '',
    named: names.map((name, key) => ({ key, name, value: '' })),
    values: {},
    timeLimit: tool.time_limit ?? null,
    perChat: tool.per_chat ?? false,
    bound: tool.bound ?? false,
  };
}

function draftRuns(draft: ToolDraft, before: OwnTool): Runs {
  const names = [...new Set(draft.named.map(({ name }) => name.trim()))]
    .filter((name) => name !== '')
    // The daemon keeps them in this order.
    .sort((a, b) => (a < b ? -1 : 1));
  if (draft.kind === 'web') return { kind: 'web', url: draft.url.trim(), headers: names };
  const command = draft.command.trim();
  // An argument can hold a line break of its own, which the field can't show.
  const isSame = before.runs.kind !== 'web' && draft.args === toolDraft(before).args;
  const typed = draft.args === '' ? [] : draft.args.split(/\r?\n/);
  const args = before.runs.kind !== 'web' && isSame ? before.runs.args : typed;
  if (draft.kind === 'program') return { kind: 'program', command, args, env: names };
  const folder = draft.folder.trim();
  return { kind: 'server', command, args, env: names, ...(folder !== '' && { folder }) };
}

/** `tool` with what `draft` says of it. */
export function withDraft(tool: OwnTool, draft: ToolDraft, guide: string): OwnTool {
  return {
    name: tool.name,
    runs: draftRuns(draft, tool),
    ...(guide.trim() !== '' && { guide }),
    ...(draft.timeLimit !== null && { time_limit: draft.timeLimit }),
    ...(draft.perChat && { per_chat: true }),
    ...(draft.bound && { bound: true }),
    ...(tool.off === true && { off: true }),
  };
}

/** What `all` has of its own for `name`: a secret can be called `constructor`. */
export const ownValue = <T>(all: Readonly<Record<string, T>> | undefined, name: string) =>
  all !== undefined && Object.hasOwn(all, name) ? all[name] : undefined;

/** Each `${NAME}` in what a tool runs: a secret that is part of a longer text. */
export function referencedSecrets(draft: ToolDraft): string[] {
  const texts = draft.kind === 'web' ? [draft.url] : [draft.command, draft.args, draft.folder];
  const named = new Set(draft.named.map(({ name }) => name.trim()));
  const found = texts.flatMap((text) =>
    [...text.matchAll(/\$\{([^}\n]+)\}/g)].map((match) => match[1] ?? ''),
  );
  return [...new Set(found)].filter((name) => !named.has(name));
}

/** The typed values that the tool uses. */
export function draftSecrets(draft: ToolDraft): Record<string, string> {
  const parts = referencedSecrets(draft).map(
    (name) => [name, ownValue(draft.values, name) ?? ''] as const,
  );
  const named = draft.named.map(({ name, value }) => [name.trim(), value] as const);
  return Object.fromEntries(
    [...parts, ...named].filter(([name, value]) => name !== '' && value !== ''),
  );
}

/** Whether the daemon has a value for the secret `name`, as far as `info` says. */
export function hasSecret({ tool, missing = [] }: OwnToolInfo, name: string): boolean {
  const saved = toolDraft(tool);
  const isUsed =
    saved.named.some((row) => row.name === name) || referencedSecrets(saved).includes(name);
  return isUsed && !missing.includes(name);
}

/** What the empty field of the secret `name` says, and the longer text for its tip and screen readers. */
export function secretHint(info: OwnToolInfo, name: string): { text: string; help?: string } {
  if (info.type_again?.includes(name) === true) return { text: 'Type it again' };
  return hasSecret(info, name)
    ? { text: 'Saved', help: 'Saved. Type to replace it' }
    : { text: 'Needs a value' };
}

/** `parts` as a line that `splitCommand` reads as the same. */
export const commandLine = (parts: readonly string[]): string =>
  parts
    .map((part) =>
      /[\s"']|^$/.test(part)
        ? part
            .split('"')
            .map((piece) => `"${piece}"`)
            .join(`'"'`)
        : part,
    )
    .join(' ');

/** The command that fetches the secret `name` each time the tool starts; null without one. */
export function fetchCommand({ fetched }: OwnToolInfo, name: string): string | null {
  const from = ownValue(fetched, name);
  return from === undefined ? null : commandLine(from.run);
}

// As `pu_core::roles::hidden` and `pu_tools::ops::role::plain` have them.
const UNSEEN =
  /[\p{Cc}\u{ad}\u{61c}\u{115f}\u{1160}\u{180e}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{206f}\u{2800}\u{3164}\u{feff}\u{ffa0}\u{fff0}-\u{fffb}\u{13430}-\u{1343f}\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]|\u{34f}|\u{17b4}|\u{17b5}|[\u{180b}-\u{180d}]|\u{180f}|[\u{13440}-\u{1345f}]|[\u{fe00}-\u{fe0f}]/gu;

/** `text` with what nobody would see, or what reorders it, written out: `\u{202e}`. */
export const writtenOut = (text: string): string =>
  text.replace(UNSEEN, (char) => `\\u{${(char.codePointAt(0) ?? 0).toString(16)}}`);

/** What `runs` runs, and in which folder, in one line, for who says yes to it. */
export function runsLine(runs: Runs): string {
  if (runs.kind === 'web') return writtenOut(runs.url);
  const line = commandLine([runs.command, ...runs.args]);
  const folder = runs.kind === 'server' ? runs.folder : undefined;
  return writtenOut(folder === undefined ? line : `${line}, in ${folder}`);
}

/**
 * Whether `name` can be fetched by a command: a secret that is saved with the tool, which runs what
 * `draft` says, on this computer. Not one in an address: a sign-in is good for one address.
 */
export function canFetch({ place, info }: ListedTool, draft: ToolDraft, name: string): boolean {
  if (place.machineId !== null) return false;
  const saved = toolDraft(info.tool);
  const isNamed = saved.named.some((row) => row.name === name);
  const isPart = referencedSecrets({ ...saved, named: [] }).includes(name);
  const isIn = saved.kind === 'web' ? isNamed && !isPart : isNamed || isPart;
  return isIn && JSON.stringify(draftRuns(draft, info.tool)) === runsKey(info.tool);
}

/** What `tool` runs, as `draftRuns` writes it. */
const runsKey = (tool: OwnTool): string => JSON.stringify(draftRuns(toolDraft(tool), tool));

export const isToolComplete = (draft: ToolDraft): boolean =>
  (draft.kind === 'web' ? draft.url : draft.command).trim() !== '';

/** What two reads of a tool must agree on to be the same version: not whether it is on. */
export const toolVersion = (tool: OwnTool): string =>
  JSON.stringify([tool.name, tool.guide ?? null, toolDraft(tool)]);

// MARK: - A new one

/**
 * A command line as its command and arguments: spaces part them, and quotes keep them together. A
 * backslash is only itself, as in a Windows path.
 */
export function splitCommand(line: string): string[] {
  const parts: string[] = [];
  let part: string | null = null;
  let quote: string | null = null;
  for (const char of line) {
    if (quote !== null) {
      if (char === quote) quote = null;
      else part = (part ?? '') + char;
    } else if (char === '"' || char === "'") {
      quote = char;
      part ??= '';
    } else if (/\s/.test(char)) {
      if (part !== null) parts.push(part);
      part = null;
    } else {
      part = (part ?? '') + char;
    }
  }
  return part === null ? parts : [...parts, part];
}

/** A tool that runs `what`: an address, or a command line. */
export function newTool(name: string, kind: Runs['kind'], what: string): OwnTool {
  if (kind === 'web') return { name, runs: { kind, url: what.trim(), headers: [] } };
  const [command = '', ...args] = splitCommand(what);
  return { name, runs: { kind, command, args, env: [] } };
}

/** A name for what an address or a command line runs: `linear` for `https://mcp.linear.app/mcp`. */
export function suggestedName(kind: Runs['kind'], what: string): string {
  let word: string;
  if (kind === 'web') {
    const host = /^https?:\/\/([^/:?#]+)/.exec(what.trim())?.[1] ?? '';
    const labels = host.split('.').filter((label) => !['www', 'mcp', 'api'].includes(label));
    word = labels[Math.max(0, labels.length - 2)] ?? '';
  } else {
    const parts = splitCommand(what);
    const runners = /^(npx|uvx|bunx|pnpx|node|python3?|uv|docker|cmd)(\.exe|\.cmd)?$/i;
    const own = parts.find(
      (part, at) => !part.startsWith('-') && !(at === 0 && runners.test(part)),
    );
    word = (own ?? '').split(/[\\/]/).at(-1) ?? '';
    word = word.replace(/(.)@.*$/, '$1').replace(/\.(exe|cmd|js|py|sh)$/i, '');
    word = word.replace(/^(mcp-)?server-|^mcp-|-mcp(-server)?$/g, '');
  }
  return word
    .replace(/[^A-Za-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32);
}
