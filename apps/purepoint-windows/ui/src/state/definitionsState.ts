// The saved prompts, agents, swarms and trigger presets of a set of projects, merged into one list
// of each, and the requests that read, save, delete and start them. The Mac's counterpart is
// State/DefinitionsState.swift.
//
// Shape (DEC-14): the lists live in a Zustand store (`store`) the views subscribe to; requests go
// through a `DaemonRequester`. Each list loads and fails on its own, and so does each project in
// it: one that can't be read keeps what it listed before.

import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Request, Response } from '../protocol';
import { spawnMode } from '../model/conversation.ts';
import {
  agentDefinition,
  DEFINITION_KINDS,
  deleteRequest,
  listRequest,
  presetDefinition,
  savedPrompt,
  saveRequest,
  swarmDefinition,
  type AgentDefinition,
  type Definition,
  type DefinitionKind,
  type Definitions,
  type PresetDefinition,
  type SavedPrompt,
} from '../model/library.ts';
import { refusalText } from '../model/meshErrors.ts';
import { FULL_ROLE } from '../model/roles.ts';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../services/daemonConnection';

export type DefinitionLists = { readonly [K in DefinitionKind]: readonly Definitions[K][] };

/** Asked for in place of a project where there is none: the items of every project. */
export const NO_PROJECT = '';

export interface DefinitionsFields {
  readonly items: DefinitionLists;
  /** Whether each list has been read, or tried, once. */
  readonly loaded: Readonly<Record<DefinitionKind, boolean>>;
  /** Why each list, or part of it, could not be read. */
  readonly failures: Readonly<Record<DefinitionKind, string | null>>;
}

const INITIAL: DefinitionsFields = {
  items: { prompt: [], agent: [], swarm: [], preset: [] },
  loaded: { prompt: false, agent: false, swarm: false, preset: false },
  failures: { prompt: null, agent: null, swarm: null, preset: null },
};

/** What a launch started, and why it stopped part way. */
export interface LaunchResult {
  readonly started: readonly string[];
  readonly error: string | null;
}

/** The daemon's `error` reply. */
class RequestError extends Error {
  constructor(
    message: string,
    readonly code: string,
  ) {
    super(message);
  }
}

async function send(client: DaemonRequester, request: Request): Promise<Response> {
  const response = await client.send(request);
  if (response.type === 'error') throw new RequestError(refusalText(response), response.code);
  return response;
}

function listedItems(response: Response, root: string): Definition[] {
  switch (response.type) {
    case 'template_list':
      return response.templates.map((info) => savedPrompt(info, root));
    case 'agent_def_list':
      return response.agent_defs.map((info) => agentDefinition(info, root));
    case 'swarm_def_list':
      return response.swarm_defs.map((info) => swarmDefinition(info, root));
    case 'trigger_presets':
      return response.presets.map((info) => presetDefinition(info, root));
    default:
      throw new Error('Unexpected reply from the daemon');
  }
}

/** A prompt's list entry carries no text, so that one is asked for by name. */
async function savedPromptNamed(
  client: DaemonRequester,
  root: string,
  name: string,
): Promise<SavedPrompt | null> {
  try {
    const response = await send(client, { type: 'get_template', project_root: root, name });
    return response.type === 'template_detail' ? savedPrompt(response, root) : null;
  } catch (error) {
    if (error instanceof RequestError && error.code === 'NOT_FOUND') return null;
    throw error;
  }
}

/**
 * The prompt and command an agent definition starts with, as `run_swarm` finds them: its saved
 * prompt's text when it names one, else its own; its own command, else the saved prompt's.
 */
export async function agentLaunch(
  client: DaemonRequester,
  root: string,
  def: Pick<AgentDefinition, 'template' | 'inlinePrompt' | 'command'>,
): Promise<{ prompt: string; command: string | null }> {
  if (def.template === null || def.template === '') {
    return { prompt: def.inlinePrompt ?? '', command: def.command };
  }
  const prompt = await savedPromptNamed(client, root, def.template);
  if (prompt === null) throw new Error(`its saved prompt ${def.template} was not found.`);
  return { prompt: prompt.body, command: def.command ?? prompt.command };
}

export class DefinitionsState {
  readonly store: StoreApi<DefinitionsFields>;
  private readonly client: DaemonRequester;
  /**
   * The latest load of each list. An earlier one can reply after a save's own reload, and its older
   * list must not drop what the save added.
   */
  private readonly loads: Record<DefinitionKind, number> = {
    prompt: 0,
    agent: 0,
    swarm: 0,
    preset: 0,
  };

  constructor(client: DaemonRequester = localDaemonClient) {
    this.client = client;
    this.store = createStore<DefinitionsFields>()(() => INITIAL);
  }

  get items(): DefinitionLists {
    return this.store.getState().items;
  }

  async loadAll(
    roots: readonly string[],
    kinds: readonly DefinitionKind[] = DEFINITION_KINDS,
  ): Promise<void> {
    await Promise.all(kinds.map((kind) => this.load(kind, roots)));
  }

  /** A project's items of `kind` as they are now, with those of every project it does not hide. */
  async list(kind: DefinitionKind, root: string): Promise<readonly Definition[]> {
    return listedItems(await send(this.client, listRequest(kind, root)), root);
  }

  /**
   * An item of every project is listed from each: the first to list it wins. With no project, those
   * are asked for alone.
   */
  async load(kind: DefinitionKind, projectRoots: readonly string[]): Promise<void> {
    const roots = projectRoots.length === 0 ? [NO_PROJECT] : projectRoots;
    const load = ++this.loads[kind];
    let failure: string | null = null;
    const lists = await Promise.all(
      roots.map(async (root) => {
        try {
          return await this.list(kind, root);
        } catch (error) {
          failure ??= describeRequestError(error);
          return this.items[kind].filter((item) => item.root === root);
        }
      }),
    );
    if (load !== this.loads[kind]) return;
    const byId = new Map<string, Definition>();
    for (const item of lists.flat()) if (!byId.has(item.id)) byId.set(item.id, item);
    const items = [...byId.values()].sort((a, b) => a.name.localeCompare(b.name));
    this.store.setState((s) => ({
      items: { ...s.items, [kind]: items },
      loaded: { ...s.loaded, [kind]: true },
      failures: { ...s.failures, [kind]: failure },
    }));
  }

  /** `item` as it is saved now; null when it is gone, or a project's own item hides it. */
  async read(item: Definition): Promise<Definition | null> {
    if (item.kind === 'prompt') {
      const prompt = await savedPromptNamed(this.client, item.root, item.name);
      return prompt?.id === item.id ? prompt : null;
    }
    const listed = await this.list(item.kind, item.root);
    return listed.find(({ id }) => id === item.id) ?? null;
  }

  async save(item: Definition): Promise<void> {
    await send(this.client, saveRequest(item));
  }

  async delete(item: Definition): Promise<void> {
    await send(this.client, deleteRequest(item));
  }

  private async launchOf(
    item: SavedPrompt | AgentDefinition,
    root: string,
  ): Promise<{ agent: string; prompt: string; command: string | null; role: string | null }> {
    if (item.kind === 'agent') {
      const { agentType: agent, role } = item;
      return { agent, ...(await agentLaunch(this.client, root, item)), role };
    }
    const saved = await this.read(item);
    if (saved?.kind !== 'prompt') throw new Error('it is no longer there');
    return { agent: saved.agent, prompt: saved.body, command: saved.command, role: null };
  }

  /** Start a prompt or an agent at the project's root, or run a swarm. */
  async launch(item: Exclude<Definition, PresetDefinition>, root: string): Promise<LaunchResult> {
    if (item.kind === 'swarm') return this.runSwarm(root, item.name);
    try {
      const { agent, prompt, command, role } = await this.launchOf(item, root);
      const response = await send(this.client, {
        type: 'spawn',
        project_root: root,
        prompt,
        agent: agent === '' ? 'claude' : agent,
        root: true,
        command,
        mode: spawnMode(),
        // Without one the daemon starts it as Full. One it can't be held to, it refuses and says why.
        ...(role === null || role === FULL_ROLE ? {} : { role }),
      });
      return { started: response.type === 'spawn_result' ? [response.agent_id] : [], error: null };
    } catch (error) {
      return { started: [], error: `Could not start ${item.name}: ${describeRequestError(error)}` };
    }
  }

  /** The agents a swarm started, also when it stopped part way. */
  async runSwarm(root: string, name: string): Promise<LaunchResult> {
    const failed = (message: string) => `Could not run ${name}: ${message}`;
    try {
      const response = await send(this.client, {
        type: 'run_swarm',
        project_root: root,
        swarm_name: name,
        vars: {},
      });
      switch (response.type) {
        case 'run_swarm_result':
          return { started: response.spawned_agents, error: null };
        case 'run_swarm_partial':
          return { started: response.spawned_agents, error: failed(response.error_message) };
        default:
          return { started: [], error: failed('unexpected reply from the daemon') };
      }
    } catch (error) {
      return { started: [], error: failed(describeRequestError(error)) };
    }
  }
}

const states = new WeakMap<object, DefinitionsState>();

/** The command palette's definitions in one app window, made on first use. */
export function definitionsStateFor(owner: object): DefinitionsState {
  let state = states.get(owner);
  if (state === undefined) {
    state = new DefinitionsState();
    states.set(owner, state);
  }
  return state;
}
