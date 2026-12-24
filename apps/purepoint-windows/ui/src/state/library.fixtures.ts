// An in-memory daemon for the Agents & skills page's tests: saved prompts, agents, swarms and
// trigger presets by project (and those of every project), and the skills of this PC.
import type {
  AgentDefInfo,
  Request,
  Response,
  SkillConflict,
  SkillInfo,
  SwarmDefInfo,
  TemplateInfo,
  TriggerPreset,
} from '../protocol';
import { memoryFileHost, type MemoryFileHost } from '../services/fileHost.fixtures.ts';

export const ATLAS = 'C:\\code\\atlas';
export const HARBOR = 'C:\\code\\harbor';
const HOME = 'C:\\Users\\me';

type StoredPrompt = TemplateInfo & { body: string };

export const storedPrompt = (name: string, extra: Partial<StoredPrompt> = {}): StoredPrompt => ({
  name,
  description: '',
  agent: '',
  source: 'local',
  variables: [],
  command: null,
  body: '',
  ...extra,
});

export const storedAgent = (name: string, extra: Partial<AgentDefInfo> = {}): AgentDefInfo => ({
  name,
  agent_type: 'claude',
  template: null,
  inline_prompt: null,
  tags: [],
  scope: 'local',
  available_in_command_dialog: true,
  icon: null,
  command: null,
  ...extra,
});

export const storedSwarm = (name: string, extra: Partial<SwarmDefInfo> = {}): SwarmDefInfo => ({
  name,
  worktree_count: 2,
  worktree_template: '',
  roster: [],
  include_terminal: false,
  scope: 'local',
  ...extra,
});

export const storedPreset = (name: string, extra: Partial<TriggerPreset> = {}): TriggerPreset => ({
  name,
  description: '',
  scope: 'local',
  triggers: [
    {
      event: 'turn_finished',
      action: { kind: 'send', message: { text: 'Keep going' } },
      repeat: 'until_done',
      limit: 20,
    },
  ],
  error: null,
  ...extra,
});

export function storedSkill(
  name: string,
  scope: SkillInfo['scope'] = 'user',
  extra: Partial<SkillInfo> = {},
): SkillInfo {
  const dir = `${extra.project_root ?? HOME}\\.agents\\skills\\${name}`;
  return {
    name,
    description: '',
    scope,
    dir,
    path: `${dir}\\SKILL.md`,
    read_only: scope === 'builtin',
    ...extra,
  };
}

interface Shelf<Item> {
  readonly [root: string]: Item[];
}

export interface LibraryDaemon {
  /** By project root, or `global`. */
  prompts: Record<string, StoredPrompt[]>;
  agents: Record<string, AgentDefInfo[]>;
  swarms: Record<string, SwarmDefInfo[]>;
  presets: Record<string, TriggerPreset[]>;
  skills: SkillInfo[];
  conflicts: SkillConflict[];
  readonly host: MemoryFileHost;
  readonly sent: Request[];
  /** Answer a request in place of the daemon; undefined leaves it to the daemon. */
  intercept: ((request: Request) => Promise<Response> | undefined) | null;
  send(request: Request): Promise<Response>;
  /** The requests of one type, in order. */
  of<T extends Request['type']>(type: T): Extract<Request, { type: T }>[];
}

const OK: Response = { type: 'ok' };
const refusal = (code: string, message: string): Response => ({ type: 'error', code, message });

export function libraryDaemon(
  initial: Partial<
    Pick<LibraryDaemon, 'prompts' | 'agents' | 'swarms' | 'presets' | 'skills' | 'conflicts'>
  > & { files?: Record<string, string> } = {},
): LibraryDaemon {
  const { files = {}, ...stored } = initial;
  /** A project's own items, then those of every project it does not hide. */
  const listed = <Item extends { name: string }>(shelf: Shelf<Item>, root: string): Item[] => {
    const own = shelf[root] ?? [];
    const names = new Set(own.map(({ name }) => name));
    return [...own, ...(shelf['global'] ?? []).filter(({ name }) => !names.has(name))];
  };
  const place = (request: { project_root: string; scope: string }) =>
    request.scope === 'global' ? 'global' : request.project_root;
  const put = <Item extends { name: string }>(
    shelf: Record<string, Item[]>,
    at: string,
    item: Item,
  ): Response => {
    shelf[at] = [...(shelf[at] ?? []).filter(({ name }) => name !== item.name), item];
    return OK;
  };
  const drop = <Item extends { name: string }>(
    shelf: Record<string, Item[]>,
    request: { project_root: string; scope: string; name: string },
  ): Response => {
    const at = place(request);
    shelf[at] = (shelf[at] ?? []).filter(({ name }) => name !== request.name);
    return OK;
  };
  const addSkill = (skill: SkillInfo): Response => {
    daemon.skills = [...daemon.skills, skill];
    daemon.host.files.set(skill.path, {
      content: `---\nname: ${skill.name}\n---\n`,
      modifiedMs: 1,
      binary: false,
    });
    return { type: 'skill_detail', skill, content: '', files: ['SKILL.md'] };
  };
  const taken = (name: string, root: string | null | undefined) =>
    daemon.skills.some(
      (skill) => skill.name === name && (skill.project_root ?? null) === (root ?? null),
    );

  const answer = (request: Request): Response => {
    switch (request.type) {
      case 'list_templates':
        return { type: 'template_list', templates: listed(daemon.prompts, request.project_root) };
      case 'get_template': {
        const found = listed(daemon.prompts, request.project_root).find(
          ({ name }) => name === request.name,
        );
        return found === undefined
          ? refusal('NOT_FOUND', 'no template')
          : { type: 'template_detail', ...found };
      }
      case 'save_template':
        return put(
          daemon.prompts,
          place(request),
          storedPrompt(request.name, {
            description: request.description,
            agent: request.agent,
            source: request.scope,
            body: request.body,
            command: request.command ?? null,
          }),
        );
      case 'delete_template':
        return drop(daemon.prompts, request);
      case 'list_agent_defs':
        return { type: 'agent_def_list', agent_defs: listed(daemon.agents, request.project_root) };
      case 'save_agent_def':
        return put(
          daemon.agents,
          place(request),
          storedAgent(request.name, {
            agent_type: request.agent_type,
            template: request.template ?? null,
            inline_prompt: request.inline_prompt ?? null,
            tags: request.tags ?? [],
            scope: request.scope,
            available_in_command_dialog: request.available_in_command_dialog ?? true,
            icon: request.icon ?? null,
            command: request.command ?? null,
          }),
        );
      case 'delete_agent_def':
        return drop(daemon.agents, request);
      case 'list_swarm_defs':
        return { type: 'swarm_def_list', swarm_defs: listed(daemon.swarms, request.project_root) };
      case 'save_swarm_def':
        return put(
          daemon.swarms,
          place(request),
          storedSwarm(request.name, {
            worktree_count: request.worktree_count ?? 1,
            worktree_template: request.worktree_template ?? '',
            roster: request.roster ?? [],
            include_terminal: request.include_terminal ?? false,
            scope: request.scope,
          }),
        );
      case 'delete_swarm_def':
        return drop(daemon.swarms, request);
      case 'list_trigger_presets':
        return { type: 'trigger_presets', presets: listed(daemon.presets, request.project_root) };
      case 'save_trigger_preset':
        return put(
          daemon.presets,
          place(request),
          storedPreset(request.name, {
            description: request.description ?? '',
            triggers: request.triggers,
            scope: request.scope,
          }),
        );
      case 'delete_trigger_preset':
        return drop(daemon.presets, request);
      case 'spawn':
        return { type: 'spawn_result', worktree_id: null, agent_id: 'ag-1', status: 'running' };
      case 'run_swarm':
        return { type: 'run_swarm_result', spawned_agents: ['ag-2', 'ag-3'] };
      case 'skills_list':
        return {
          type: 'skill_list',
          skills: daemon.skills.filter(
            ({ project_root }) =>
              project_root === undefined || project_root === request.project_root,
          ),
          conflicts: daemon.conflicts,
        };
      case 'skill_create':
      case 'skill_duplicate': {
        const name = request.type === 'skill_create' ? request.name : request.new_name;
        const root = request.project_root ?? undefined;
        if (taken(name, root)) {
          return refusal('ALREADY_EXISTS', `a skill named "${name}" already exists`);
        }
        return addSkill(
          storedSkill(name, root === undefined ? 'user' : 'project', {
            ...(root !== undefined && { project_root: root }),
          }),
        );
      }
      case 'skill_delete':
        daemon.skills = daemon.skills.filter(({ name }) => name !== request.name);
        return OK;
      case 'skill_resolve_conflict':
        daemon.conflicts = daemon.conflicts.filter(({ id }) => id !== request.id);
        return OK;
      case 'skill_import':
        return {
          type: 'skill_import_result',
          imported: ['deploy'],
          skipped: [],
          failed: [],
        };
      default:
        return OK;
    }
  };

  const daemon: LibraryDaemon = {
    prompts: {},
    agents: {},
    swarms: {},
    presets: {},
    skills: [],
    conflicts: [],
    ...stored,
    host: memoryFileHost({
      ...Object.fromEntries(
        (stored.skills ?? []).map(({ name, path }) => [path, `---\nname: ${name}\n---\n`]),
      ),
      ...files,
    }),
    sent: [],
    intercept: null,
    send(request) {
      daemon.sent.push(request);
      return daemon.intercept?.(request) ?? Promise.resolve(answer(request));
    },
    of: (type) =>
      daemon.sent.filter(
        (request): request is Extract<Request, { type: typeof type }> => request.type === type,
      ),
  };
  return daemon;
}
