// The Triggers tab of the Agents hub: trigger presets merged across the library's project roots,
// the selection and the creation sheet. A preset that can't be read is listed with its reason.
//
// Shape (DEC-14): published values live in a Zustand store. As in AgentsHubState, a daemon `error`
// reply sets `error`.
import { createStore, type StoreApi } from 'zustand/vanilla';
import { projectNameOf } from '../model/agentsHubModels.ts';
import type { TriggerDraft } from '../model/agentChatTriggers.ts';
import { refusalText } from '../model/meshErrors.ts';
import type { Request, Response, TriggerPreset } from '../protocol';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../services/daemonConnection.ts';

export type PresetScope = TriggerPreset['scope'];

export interface PlacedPreset extends TriggerPreset {
  readonly id: string;
  /** The project it belongs to; null for a global preset. */
  readonly projectRoot: string | null;
  readonly projectName: string | null;
}

export interface TriggerPresetsFields {
  readonly presets: readonly PlacedPreset[];
  readonly selectedId: string | null;
  readonly creating: boolean;
  readonly error: string | null;
}

const INITIAL: TriggerPresetsFields = {
  presets: [],
  selectedId: null,
  creating: false,
  error: null,
};

export const selectedPresetOf = (s: TriggerPresetsFields): PlacedPreset | null =>
  s.presets.find((preset) => preset.id === s.selectedId) ?? null;

/** Global presets come from every root; the first root to list one wins. */
function placed(info: TriggerPreset, root: string): PlacedPreset {
  const projectRoot = info.scope === 'global' ? null : root;
  return {
    ...info,
    id: [info.scope, projectRoot, info.name].filter((part) => part !== null).join(':'),
    projectRoot,
    projectName: projectRoot === null ? null : projectNameOf(projectRoot),
  };
}

export class TriggerPresetsState {
  readonly store: StoreApi<TriggerPresetsFields>;
  private readonly client: DaemonRequester;

  constructor(client: DaemonRequester = localDaemonClient) {
    this.client = client;
    this.store = createStore<TriggerPresetsFields>()(() => INITIAL);
  }

  select(id: string | null): void {
    this.store.setState({ selectedId: id });
  }

  setCreating(creating: boolean): void {
    this.store.setState({ creating, error: null });
  }

  dismissError(): void {
    this.store.setState({ error: null });
  }

  async load(roots: readonly string[]): Promise<void> {
    await this.attempt('load presets', async () => {
      const lists = await Promise.all(
        roots.map(async (root) => {
          const response = await this.send({ type: 'list_trigger_presets', project_root: root });
          return response.type === 'trigger_presets'
            ? response.presets.map((info) => placed(info, root))
            : [];
        }),
      );
      const byId = new Map<string, PlacedPreset>();
      for (const preset of lists.flat()) if (!byId.has(preset.id)) byId.set(preset.id, preset);
      const presets = [...byId.values()].sort((a, b) => a.name.localeCompare(b.name));
      this.store.setState({ presets });
    });
  }

  /** Save a preset and list again; false when the daemon refused it. */
  save(
    roots: readonly string[],
    preset: {
      projectRoot: string;
      name: string;
      description: string;
      scope: PresetScope;
      triggers: TriggerDraft[];
    },
  ): Promise<boolean> {
    return this.attempt('save preset', async () => {
      const { projectRoot, ...fields } = preset;
      await this.send({ type: 'save_trigger_preset', project_root: projectRoot, ...fields });
      await this.load(roots);
    });
  }

  delete(roots: readonly string[], preset: PlacedPreset): Promise<boolean> {
    return this.attempt('delete preset', async () => {
      await this.send({
        type: 'delete_trigger_preset',
        project_root: preset.projectRoot ?? roots[0] ?? '',
        name: preset.name,
        scope: preset.scope,
      });
      await this.load(roots);
    });
  }

  private async send(request: Request): Promise<Response> {
    const response = await this.client.send(request);
    if (response.type === 'error') throw new Error(refusalText(response));
    return response;
  }

  private async attempt(what: string, action: () => Promise<void>): Promise<boolean> {
    try {
      this.store.setState({ error: null });
      await action();
      return true;
    } catch (error) {
      this.store.setState({ error: `Failed to ${what}: ${describeRequestError(error)}` });
      return false;
    }
  }
}

const states = new WeakMap<object, TriggerPresetsState>();

/** The presets of one app window, made on first use. */
export function triggerPresetsStateFor(owner: object): TriggerPresetsState {
  let state = states.get(owner);
  if (state === undefined) {
    state = new TriggerPresetsState();
    states.set(owner, state);
  }
  return state;
}
