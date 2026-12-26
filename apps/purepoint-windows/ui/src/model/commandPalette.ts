// Port of apps/purepoint-macos/purepoint-macos/Models/CommandPaletteItem.swift (WIN-6.6),
// plus the order move from State/SettingsState.swift (`moveCommandPaletteItem`) as a pure function.
//
// Agent and swarm definitions are the daemon's `AgentDefInfo` / `SwarmDefInfo` payloads (the Mac's
// library `AgentDefinition` / `SwarmDefinition` are thin copies of them). Their ids are
// `scope:name`, as on the Mac.
import type { AgentDefInfo, SwarmDefInfo } from '../protocol';
import { type AgentVariant, createsWorktree } from './agentVariant';

/** A file that can be opened into a file pane. */
export interface PaletteFileEntry {
  readonly relativePath: string;
  readonly absolutePath: string;
}

export type CommandPaletteItem =
  | { readonly kind: 'builtIn'; readonly variant: AgentVariant }
  | { readonly kind: 'agentDef'; readonly def: AgentDefInfo }
  | { readonly kind: 'swarm'; readonly swarm: SwarmDefInfo }
  /** Opens the file navigator in a pane. */
  | { readonly kind: 'addProject' }
  | { readonly kind: 'files' }
  | { readonly kind: 'browser' }
  /** Shows a simulator of the project's machine (the pane offers them). */
  | { readonly kind: 'simulator' }
  /** Opens a specific file in a pane. Only offered once the user types a query. */
  | { readonly kind: 'file'; readonly file: PaletteFileEntry };

export type CommandPaletteResult =
  | {
      readonly kind: 'spawnBuiltIn';
      readonly variant: AgentVariant;
      readonly prompt: string | null;
      /** The role it starts in; absent for Full. */
      readonly role?: string;
    }
  | {
      readonly kind: 'spawnAgentDef';
      readonly def: AgentDefInfo;
      readonly prompt: string | null;
      /** The role it starts in; absent for Full. */
      readonly role?: string;
    }
  | { readonly kind: 'runSwarm'; readonly def: SwarmDefInfo }
  /**
   * `nested` creates the worktree under the worktree the palette captured when it opened.
   * Otherwise the worktree is created at the project level.
   */
  | { readonly kind: 'createWorktree'; readonly name: string | null; readonly nested: boolean }
  /** Show the file navigator in the pane, optionally opened on `path`. */
  | { readonly kind: 'openFilePane'; readonly path: string | null }
  | { readonly kind: 'openBrowserPane' }
  | { readonly kind: 'openSimulatorPane' }
  | { readonly kind: 'addProject' };

/**
 * Whether the palette's Location (MESH-FOUNDATION) says where `item` starts: a new agent or a
 * project-level worktree. A Child Worktree grows where its parent is.
 */
export function itemStartsAtLocation(item: CommandPaletteItem): boolean {
  if (item.kind === 'builtIn') return item.variant.kind !== 'childWorktree';
  return item.kind === 'agentDef';
}

/** Whether `result` starts where the palette's Location says (see {@link itemStartsAtLocation}). */
export function startsAtLocation(result: CommandPaletteResult): boolean {
  switch (result.kind) {
    case 'spawnBuiltIn':
    case 'spawnAgentDef':
      return true;
    case 'createWorktree':
      return !result.nested;
    default:
      return false;
  }
}

export const builtInItem = (variant: AgentVariant): CommandPaletteItem => ({
  kind: 'builtIn',
  variant,
});
export const agentDefItem = (def: AgentDefInfo): CommandPaletteItem => ({ kind: 'agentDef', def });
export const swarmItem = (swarm: SwarmDefInfo): CommandPaletteItem => ({ kind: 'swarm', swarm });
export const FILES_ITEM: CommandPaletteItem = { kind: 'files' };
export const BROWSER_ITEM: CommandPaletteItem = { kind: 'browser' };
export const SIMULATOR_ITEM: CommandPaletteItem = { kind: 'simulator' };
export const fileItem = (file: PaletteFileEntry): CommandPaletteItem => ({ kind: 'file', file });

/** `AgentDefinition.id` / `SwarmDefinition.id` on the Mac. */
export const definitionId = (def: { scope: string; name: string }): string =>
  `${def.scope}:${def.name}`;

/** Total agents a swarm launches: its roster (quantity defaults to 1) in every worktree. */
export function swarmTotalAgents(swarm: SwarmDefInfo): number {
  return swarm.worktree_count * swarm.roster.reduce((sum, r) => sum + (r.quantity ?? 1), 0);
}

function lastPathComponent(path: string): string {
  const parts = path.split(/[\\/]/).filter((p) => p !== '');
  return parts.at(-1) ?? path;
}

export function itemId(item: CommandPaletteItem): string {
  switch (item.kind) {
    case 'builtIn':
      return `builtin:${item.variant.id}:${item.variant.kind}`;
    case 'agentDef':
      return `agentdef:${definitionId(item.def)}`;
    case 'swarm':
      return `swarm:${definitionId(item.swarm)}`;
    case 'files':
      return 'files';
    case 'browser':
      return 'browser';
    case 'simulator':
      return 'simulator';
    case 'addProject':
      return 'add-project';
    case 'file':
      return `file:${item.file.absolutePath}`;
  }
}

export function displayName(item: CommandPaletteItem): string {
  switch (item.kind) {
    case 'builtIn':
      return item.variant.displayName;
    case 'agentDef':
      return item.def.name;
    case 'swarm':
      return item.swarm.name;
    case 'files':
      return 'Files';
    case 'browser':
      return 'Browser';
    case 'simulator':
      return 'Simulator';
    case 'addProject':
      return 'Add Project…';
    case 'file':
      return lastPathComponent(item.file.relativePath);
  }
}

/**
 * SF Symbol name for the row. File rows take their icon from the editor language, which lands
 * with `EditorTab` (WIN-8.5); until then the caller may pass `fileIcon`, else `doc`.
 */
export function itemIcon(
  item: CommandPaletteItem,
  fileIcon: (fileName: string) => string = () => 'doc',
): string {
  switch (item.kind) {
    case 'builtIn':
      return item.variant.icon;
    case 'agentDef':
      return item.def.icon ?? 'cpu';
    case 'swarm':
      return 'person.3';
    case 'files':
      return 'folder';
    case 'browser':
      return 'globe';
    case 'simulator':
      return 'iphone';
    case 'addProject':
      return 'folder';
    case 'file':
      return fileIcon(lastPathComponent(item.file.relativePath));
  }
}

const plural = (n: number, word: string): string => `${String(n)} ${word}${n === 1 ? '' : 's'}`;

export function subtitle(item: CommandPaletteItem): string {
  switch (item.kind) {
    case 'builtIn':
      return item.variant.subtitle;
    case 'agentDef':
      if (item.def.template !== null) return `Template: ${item.def.template}`;
      if (item.def.inline_prompt !== null) return 'Inline prompt';
      return item.def.agent_type;
    case 'swarm':
      return `${plural(swarmTotalAgents(item.swarm), 'agent')} across ${plural(item.swarm.worktree_count, 'worktree')}`;
    case 'files':
      return 'Browse and edit files';
    case 'browser':
      return 'Browse the web';
    case 'simulator':
      return 'Watch and drive an iOS simulator or Android emulator';
    case 'addProject':
      return 'Choose a folder on this machine';
    case 'file':
      return item.file.relativePath;
  }
}

export function promptPlaceholder(item: CommandPaletteItem): string {
  switch (item.kind) {
    case 'builtIn':
      return item.variant.promptPlaceholder;
    case 'agentDef':
      return item.def.template !== null ? 'Override prompt (optional)...' : 'Enter prompt...';
    default:
      return '';
  }
}

export function categoryLabel(item: CommandPaletteItem): string | null {
  switch (item.kind) {
    case 'agentDef':
      return 'Agent';
    case 'swarm':
      return 'Swarm';
    case 'file':
      return 'File';
    default:
      return null;
  }
}

/** Text blob used for fuzzy-filtering in the palette. */
export function searchableText(item: CommandPaletteItem): string {
  switch (item.kind) {
    case 'builtIn':
      return `${item.variant.id} ${item.variant.displayName} ${item.variant.subtitle}`;
    case 'agentDef':
      return `${item.def.name} ${item.def.agent_type} ${item.def.tags.join(' ')}`;
    case 'swarm':
      return item.swarm.name;
    case 'files':
      return 'files file browser explorer navigator editor markdown';
    case 'browser':
      return 'browser web url page site';
    case 'simulator':
      return 'simulator emulator ios iphone ipad android phone app mobile';
    case 'addProject':
      return 'add project folder git initialize';
    case 'file':
      return item.file.relativePath;
  }
}

/** Whether selecting this item should skip the prompt phase and execute immediately. */
export function skipsPromptPhase(item: CommandPaletteItem): boolean {
  switch (item.kind) {
    case 'builtIn':
      return false;
    case 'agentDef':
      // A saved prompt is what it runs, and can be typed over.
      return (item.def.template ?? '') === '' && item.def.inline_prompt !== null;
    default:
      return true;
  }
}

/** Only shown when the user has typed a query (one per file would flood the default list). */
export const isQueryOnly = (item: CommandPaletteItem): boolean => item.kind === 'file';

/** The worktree-style name field should be shown in the prompt phase. */
export const showsNameField = (item: CommandPaletteItem): boolean =>
  item.kind === 'builtIn' && createsWorktree(item.variant);

/** Whether the prompt field shows in the prompt phase. Worktree items only need a name. */
export function showsPromptField(item: CommandPaletteItem): boolean {
  switch (item.kind) {
    case 'builtIn':
      return !createsWorktree(item.variant);
    case 'agentDef':
      return true;
    default:
      return false;
  }
}

export interface BuildItemsInput {
  readonly builtInVariants: readonly AgentVariant[];
  readonly agents: readonly AgentDefInfo[];
  readonly swarms: readonly SwarmDefInfo[];
  readonly includeFiles?: boolean;
  readonly includeBrowser?: boolean;
  readonly includeSimulator?: boolean;
  readonly files?: readonly PaletteFileEntry[];
  /** Item ids in the user's order; unknown and repeated ids are ignored. */
  readonly preferredOrder?: readonly string[];
  /** Where Worktree creates, which is always the project level. */
  readonly worktreeSubtitle?: string | null;
  /**
   * Where Child Worktree creates under. Null (the default) means no worktree is selected, so there
   * is nothing to create a child under and the row is not offered.
   */
  readonly childWorktreeSubtitle?: string | null;
}

/** Swift `AgentVariant.withSubtitle`: the same item, saying where it will create. */
function withSubtitle(variant: AgentVariant, subtitle: string): AgentVariant {
  return { ...variant, subtitle };
}

/**
 * Built-ins, then Files, Browser and Simulator when offered, then agents shown in the dialog, then swarms,
 * stably re-sorted so ids in `preferredOrder` come first in that order.
 */
export function buildItems(input: BuildItemsInput): CommandPaletteItem[] {
  const {
    includeFiles = false,
    includeBrowser = false,
    includeSimulator = false,
    files = [],
    preferredOrder = [],
  } = input;
  const items: CommandPaletteItem[] = [
    ...input.builtInVariants.flatMap((variant) => {
      if (variant.kind === 'childWorktree') {
        // A child needs a selected worktree to create under.
        return input.childWorktreeSubtitle == null
          ? []
          : [builtInItem(withSubtitle(variant, input.childWorktreeSubtitle))];
      }
      if (variant.kind === 'worktree' && input.worktreeSubtitle != null) {
        return [builtInItem(withSubtitle(variant, input.worktreeSubtitle))];
      }
      return [builtInItem(variant)];
    }),
    ...(includeFiles ? [FILES_ITEM] : []),
    ...(includeBrowser ? [BROWSER_ITEM] : []),
    ...(includeSimulator ? [SIMULATOR_ITEM] : []),
    ...(includeFiles ? files.map(fileItem) : []),
    ...input.agents.filter((d) => d.available_in_command_dialog).map(agentDefItem),
    ...input.swarms.map(swarmItem),
  ];
  const ranks = new Map<string, number>();
  preferredOrder.forEach((id, index) => {
    if (!ranks.has(id)) ranks.set(id, index);
  });
  const rank = (item: CommandPaletteItem): number =>
    ranks.get(itemId(item)) ?? Number.MAX_SAFE_INTEGER;
  // Projects can each have one of the same name: the first listed is the one offered.
  return [...new Map(items.toReversed().map((item) => [itemId(item), item])).values()]
    .toReversed()
    .map((item, offset) => ({ item, offset, rank: rank(item) }))
    .sort((a, b) => (a.rank === b.rank ? a.offset - b.offset : a.rank - b.rank))
    .map((entry) => entry.item);
}

/**
 * Swaps `id` with its visible neighbour `offset` away, keeping preferences for entries this
 * project doesn't show. Returns `order` itself when the move is out of range.
 */
export function moveCommandPaletteItem(
  order: readonly string[],
  id: string,
  offset: number,
  items: readonly CommandPaletteItem[],
): readonly string[] {
  const visibleIds = items.map(itemId);
  const index = visibleIds.indexOf(id);
  const neighbour = visibleIds[index + offset];
  if (index < 0 || neighbour === undefined) return order;
  const next = [...new Set([...order, ...visibleIds])];
  const source = next.indexOf(id);
  const destination = next.indexOf(neighbour);
  next[source] = neighbour;
  next[destination] = id;
  return next;
}
