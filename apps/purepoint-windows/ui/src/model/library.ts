// What the Agents & skills page holds besides skills and tools: saved prompts, agent definitions, swarm
// definitions and trigger presets, one shape each, and the requests that read, save and delete
// them. Pure. The Mac's counterpart is Models/Definitions.swift.
//
// Each project lists its own items and those of every project ("global"). An item is known by the
// project it belongs to and its name, so two projects can each have a `review`.
import type {
  AgentDefInfo,
  MessageDraft,
  Request,
  SwarmDefInfo,
  TemplateInfo,
  TriggerPreset,
  TriggerSpec,
} from '../protocol';
import type { AgentVariant } from './agentVariant.ts';
import {
  newTriggerForm,
  specForm,
  triggerDraft,
  type TriggerDraft,
  type TriggerForm,
} from './agentChatTriggers.ts';

/** The page's sections, in order. */
export const LIBRARY_KINDS = ['skill', 'tool', 'prompt', 'agent', 'swarm', 'preset'] as const;
export type LibraryKind = (typeof LIBRARY_KINDS)[number];
/** Every kind the daemon keeps as a named definition: a skill is a folder of files, and a tool
 * belongs to a computer (model/ownTools.ts). */
export type DefinitionKind = Exclude<LibraryKind, 'skill' | 'tool'>;
export const DEFINITION_KINDS = [
  'prompt',
  'agent',
  'swarm',
  'preset',
] as const satisfies readonly DefinitionKind[];

const SECTION_TITLES: Readonly<Record<LibraryKind, string>> = {
  skill: 'Skills',
  tool: 'Tools',
  prompt: 'Prompts',
  agent: 'Agents',
  swarm: 'Swarms',
  preset: 'Trigger presets',
};
const KIND_TITLES: Readonly<Record<LibraryKind, string>> = {
  skill: 'Skill',
  tool: 'Tool',
  prompt: 'Prompt',
  agent: 'Agent',
  swarm: 'Swarm',
  preset: 'Trigger preset',
};

export const librarySectionTitle = (kind: LibraryKind): string => SECTION_TITLES[kind];
export const libraryKindTitle = (kind: LibraryKind): string => KIND_TITLES[kind];

/** The daemon's scope of an item one project has, and of one every project has. */
export type DefinitionScope = 'local' | 'global';

/** Where an item is kept. */
export interface Placement {
  readonly id: string;
  readonly name: string;
  readonly scope: DefinitionScope;
  /** The project whose folder holds it; null for one of every project. */
  readonly projectRoot: string | null;
  /**
   * The project it was listed for. An item of every project is read and saved through it: another
   * project may have its own item of the same name, which hides this one there.
   */
  readonly root: string;
}

export interface SavedPrompt extends Placement {
  readonly kind: 'prompt';
  readonly description: string;
  /** Empty: any agent. */
  readonly agent: string;
  /** Empty in a list, which carries no bodies. */
  readonly body: string;
  /** What the saved text asks for. */
  readonly variables: readonly string[];
  readonly command: string | null;
}

export interface AgentDefinition extends Placement {
  readonly kind: 'agent';
  readonly agentType: string;
  /** The saved prompt it uses, which wins over a prompt of its own; null for its own. */
  readonly template: string | null;
  readonly inlinePrompt: string | null;
  readonly tags: readonly string[];
  readonly availableInCommandDialog: boolean;
  readonly icon: string | null;
  readonly command: string | null;
  /** The role its agents start in; null for Full. */
  readonly role: string | null;
}

export interface SwarmRosterItem {
  /** Keeps a row's place while it is edited. */
  readonly key: number;
  readonly agentDef: string;
  readonly role: string;
  readonly quantity: number;
}

/** Worktrees, each running the whole roster. */
export interface SwarmDefinition extends Placement {
  readonly kind: 'swarm';
  readonly worktreeCount: number;
  readonly worktreeTemplate: string;
  readonly roster: readonly SwarmRosterItem[];
  readonly includeTerminal: boolean;
}

/** One trigger of a preset: what is stored, and the form that edits it. */
export interface PresetTrigger {
  readonly key: number;
  readonly form: TriggerForm;
  /** As stored until the form changes it; null while the form misses something. */
  readonly draft: TriggerDraft | null;
}

export interface PresetDefinition extends Placement {
  readonly kind: 'preset';
  readonly description: string;
  readonly triggers: readonly PresetTrigger[];
  /** Why its file can't be used; it then has no triggers. */
  readonly error: string | null;
}

export interface Definitions {
  readonly prompt: SavedPrompt;
  readonly agent: AgentDefinition;
  readonly swarm: SwarmDefinition;
  readonly preset: PresetDefinition;
}
export type Definition = Definitions[DefinitionKind];

/** The name of the project at `root`: its folder, for either separator. */
export function projectNameOf(root: string): string {
  const parts = root.split(/[\\/]/).filter((part) => part !== '');
  return parts.at(-1) ?? root;
}

export function placement<K extends DefinitionKind>(
  kind: K,
  name: string,
  scope: string,
  root: string,
): Placement & { readonly kind: K } {
  const projectRoot = scope === 'global' ? null : root;
  return {
    kind,
    id: `${kind}:${projectRoot ?? 'global'}:${name}`,
    name,
    scope: projectRoot === null ? 'global' : 'local',
    projectRoot,
    root,
  };
}

let lastKey = 0;
/** A key for a new roster or trigger row. */
export function nextRowKey(): number {
  lastKey += 1;
  return lastKey;
}

/**
 * `item`, read again, with the row keys `shown` has: a row keeps its place, and the field in it the
 * focus.
 */
export function keepRowKeys(item: Definition, shown: Definition): Definition {
  const keep = <Row extends { readonly key: number }>(rows: readonly Row[], had: readonly Row[]) =>
    rows.map((row, index) => ({ ...row, key: had[index]?.key ?? row.key }));
  if (item.kind === 'swarm' && shown.kind === 'swarm') {
    return { ...item, roster: keep(item.roster, shown.roster) };
  }
  if (item.kind === 'preset' && shown.kind === 'preset') {
    return { ...item, triggers: keep(item.triggers, shown.triggers) };
  }
  return item;
}

// MARK: - From the daemon

export function savedPrompt(info: TemplateInfo & { body?: string }, root: string): SavedPrompt {
  return {
    ...placement('prompt', info.name, info.source, root),
    description: info.description,
    agent: info.agent,
    body: info.body ?? '',
    variables: info.variables,
    command: info.command ?? null,
  };
}

export function agentDefinition(info: AgentDefInfo, root: string): AgentDefinition {
  return {
    ...placement('agent', info.name, info.scope, root),
    agentType: info.agent_type,
    template: info.template === '' ? null : info.template,
    inlinePrompt: info.inline_prompt,
    tags: info.tags,
    availableInCommandDialog: info.available_in_command_dialog,
    icon: info.icon,
    command: info.command ?? null,
    role: info.role ?? null,
  };
}

/** A roster entry without a quantity launches one agent. */
export function swarmDefinition(info: SwarmDefInfo, root: string): SwarmDefinition {
  return {
    ...placement('swarm', info.name, info.scope, root),
    worktreeCount: info.worktree_count,
    worktreeTemplate: info.worktree_template,
    roster: info.roster.map((entry) => ({
      key: nextRowKey(),
      agentDef: entry.agent_def,
      role: entry.role,
      quantity: entry.quantity ?? 1,
    })),
    includeTerminal: info.include_terminal,
  };
}

const storedTrigger = (spec: TriggerSpec<MessageDraft>): PresetTrigger => ({
  key: nextRowKey(),
  form: specForm(spec),
  draft: spec,
});

export function presetDefinition(info: TriggerPreset, root: string): PresetDefinition {
  return {
    ...placement('preset', info.name, info.scope, root),
    description: info.description,
    triggers: info.triggers.map(storedTrigger),
    error: info.error,
  };
}

// MARK: - A new item

/** What a new item of `kind` starts with. */
export function newDefinition(
  kind: DefinitionKind,
  name: string,
  scope: DefinitionScope,
  root: string,
): Definition {
  switch (kind) {
    case 'prompt':
      return {
        ...placement(kind, name, scope, root),
        description: '',
        agent: '',
        body: '',
        variables: [],
        command: null,
      };
    case 'agent':
      return {
        ...placement(kind, name, scope, root),
        agentType: 'claude',
        template: null,
        inlinePrompt: null,
        tags: [],
        availableInCommandDialog: true,
        icon: null,
        command: null,
        role: null,
      };
    case 'swarm':
      return {
        ...placement(kind, name, scope, root),
        worktreeCount: 2,
        worktreeTemplate: '',
        roster: [],
        includeTerminal: false,
      };
    case 'preset':
      return {
        ...placement(kind, name, scope, root),
        description: '',
        triggers: [newPresetTrigger()],
        error: null,
      };
  }
}

/** The trigger a new preset, and Add trigger, starts with. */
export function newPresetTrigger(): PresetTrigger {
  const form = newTriggerForm('turn_finished');
  return { key: nextRowKey(), form, draft: triggerDraft(form, []) };
}

// MARK: - Text

/** The text the editor shows for an item: a prompt's, or an agent's own. */
export function definitionText(item: Definition): string {
  if (item.kind === 'prompt') return item.body;
  return item.kind === 'agent' ? (item.inlinePrompt ?? '') : '';
}

/** `item` with the editor's text; an agent whose own prompt was cleared has none. */
export function withDefinitionText(item: Definition, text: string): Definition {
  if (text === definitionText(item)) return item;
  if (item.kind === 'prompt') return { ...item, body: text };
  return item.kind === 'agent' ? { ...item, inlinePrompt: text === '' ? null : text } : item;
}

/** What a prompt asks for, as the daemon finds it: each `{{NAME}}` once, in order. */
export function promptTextVariables(text: string): string[] {
  const names = [...text.matchAll(/\{\{(.*?)\}\}/gs)].map((match) => (match[1] ?? '').trim());
  return [...new Set(names)].filter((name) => name !== '');
}

/** The comma-separated tag field as the tags it names. */
export function parseTags(text: string): string[] {
  return text
    .split(',')
    .map((tag) => tag.trim())
    .filter((tag) => tag !== '');
}

// MARK: - Requests

export function listRequest(kind: DefinitionKind, root: string): Request {
  switch (kind) {
    case 'prompt':
      return { type: 'list_templates', project_root: root };
    case 'agent':
      return { type: 'list_agent_defs', project_root: root };
    case 'swarm':
      return { type: 'list_swarm_defs', project_root: root };
    case 'preset':
      return { type: 'list_trigger_presets', project_root: root };
  }
}

/** Every value the item has, so a save changes nothing the page does not show. */
export function saveRequest(item: Definition): Request {
  const at = { project_root: item.root, name: item.name, scope: item.scope };
  switch (item.kind) {
    case 'prompt':
      return {
        type: 'save_template',
        ...at,
        description: item.description,
        agent: item.agent,
        body: item.body,
        command: item.command,
      };
    case 'agent':
      return {
        type: 'save_agent_def',
        ...at,
        agent_type: item.agentType,
        template: item.template,
        inline_prompt: item.inlinePrompt,
        tags: [...item.tags],
        available_in_command_dialog: item.availableInCommandDialog,
        icon: item.icon,
        command: item.command,
        ...(item.role === null ? {} : { role: item.role }),
      };
    case 'swarm':
      return {
        type: 'save_swarm_def',
        ...at,
        worktree_count: item.worktreeCount,
        worktree_template: item.worktreeTemplate,
        roster: item.roster.map(({ agentDef, role, quantity }) => ({
          agent_def: agentDef,
          role,
          quantity,
        })),
        include_terminal: item.includeTerminal,
      };
    case 'preset':
      return {
        type: 'save_trigger_preset',
        ...at,
        description: item.description,
        triggers: item.triggers.flatMap(({ draft }) => (draft === null ? [] : [draft])),
      };
  }
}

export function deleteRequest(item: Definition): Request {
  const at = { project_root: item.root, name: item.name, scope: item.scope };
  switch (item.kind) {
    case 'prompt':
      return { type: 'delete_template', ...at };
    case 'agent':
      return { type: 'delete_agent_def', ...at };
    case 'swarm':
      return { type: 'delete_swarm_def', ...at };
    case 'preset':
      return { type: 'delete_trigger_preset', ...at };
  }
}

/** Whether nothing the item needs is missing. */
export function isComplete(item: Definition): boolean {
  if (item.kind !== 'preset') return true;
  return item.triggers.length > 0 && item.triggers.every(({ draft }) => draft !== null);
}

// MARK: - Words

/** The badge a list row shows: Global, or the name of its project. */
export const scopeBadge = ({ projectRoot }: Placement): string =>
  projectRoot === null ? 'Global' : projectNameOf(projectRoot);

/** Who an item is for, beside its name. */
export function definitionReach(item: Definition): string {
  const what = item.kind === 'prompt' ? 'Saved prompt' : KIND_TITLES[item.kind];
  const who = item.projectRoot === null ? 'every project' : projectNameOf(item.projectRoot);
  return `${what} for ${who}`;
}

/** Whether `query` is in any of `texts`, ignoring case. */
export function matchesQuery(query: string, ...texts: readonly string[]): boolean {
  const needle = query.trim().toLowerCase();
  return needle === '' || texts.some((text) => text.toLowerCase().includes(needle));
}

/** Whether two items' files could be one: Windows and macOS ignore the case of a file's name. */
const isSameName = (a: string, b: string): boolean => a.toLowerCase() === b.toLowerCase();

/** The name a duplicate starts with: `<name>-copy`, then `-copy-2`, … until it is free. */
export function duplicateName(name: string, taken: readonly string[]): string {
  let candidate = `${name}-copy`;
  const isTaken = (other: string) => isSameName(other, candidate);
  for (let n = 2; taken.some(isTaken); n += 1) candidate = `${name}-copy-${String(n)}`;
  return candidate;
}

/**
 * Whether `name` is taken where a new item would go. A project may have its own item of a name
 * every project has; one for every project may not share a name with any that is listed.
 */
export function isNameTaken(
  items: readonly Placement[],
  name: string,
  projectRoot: string | null,
): boolean {
  return items.some(
    (item) =>
      isSameName(item.name, name) && (projectRoot === null || item.projectRoot === projectRoot),
  );
}

/** The saved prompt an agent's `template` names: its project's, else every project's. */
export function promptNamed(
  prompts: readonly SavedPrompt[],
  name: string,
  projectRoot: string | null,
): SavedPrompt | null {
  const named = prompts.filter((prompt) => prompt.name === name);
  return (
    named.find((prompt) => prompt.projectRoot === projectRoot) ??
    named.find((prompt) => prompt.projectRoot === null) ??
    null
  );
}

/** The prompts an item may name: every project's, and its own project's. */
export function promptsFor(
  prompts: readonly SavedPrompt[],
  projectRoot: string | null,
): SavedPrompt[] {
  const byName = new Map<string, SavedPrompt>();
  for (const prompt of prompts) {
    const own = projectRoot !== null && prompt.projectRoot === projectRoot;
    if (own || (prompt.projectRoot === null && !byName.has(prompt.name))) {
      byName.set(prompt.name, prompt);
    }
  }
  return [...byName.values()];
}

/** The types a prompt or agent can name; `''` is "Any". */
export const AgentTypes = {
  all: (added: readonly AgentVariant[]): readonly string[] => [
    'claude',
    'codex',
    'opencode',
    ...added.map((agent) => agent.id),
    'terminal',
  ],
  withAny: (added: readonly AgentVariant[]): readonly string[] => ['', ...AgentTypes.all(added)],
} as const;
