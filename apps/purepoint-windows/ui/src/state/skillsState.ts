// Port of apps/purepoint-macos/purepoint-macos/State/SkillsState.swift (WIN-8.7).
//
// The Agents hub's Skills tab: the skills every agent gets, whatever its harness, grouped
// PurePoint / Yours / each project; the conflicts the merge of the harness folders left; and the
// create, duplicate, import, delete and resolve actions. The selected skill opens in the file
// editor, whose session per skill lives here so switching back finds it as it was left.
//
// Shape (DEC-14): what Swift's `@Observable` publishes lives in a Zustand store (`skills.store`).

import { createStore, type StoreApi } from 'zustand/vanilla';
import type { Request, SkillConflict, SkillInfo } from '../protocol';
import { projectNameOf } from '../model/agentsHubModels';
import { localDaemonClient, type DaemonRequester } from '../services/daemonConnection';
import { FileTabSession } from './fileTabStore';

/** One heading in the skills list: PurePoint's, the person's, or one project's. */
export interface SkillGroup {
  readonly id: string;
  readonly kind: 'builtin' | 'user' | 'project';
  readonly title: string;
  readonly projectRoot: string | null;
  readonly skills: readonly SkillInfo[];
}

export interface SkillsStateFields {
  readonly skills: readonly SkillInfo[];
  readonly conflicts: readonly SkillConflict[];
  /** A skill is known by its folder: a name repeats across projects. */
  readonly selectedSkillId: string | null;
  readonly hasLoaded: boolean;
  /** The last load failed: what the person has is unknown, so no first-run card. */
  readonly loadFailed: boolean;
  readonly error: string | null;
  /** What the last import brought in, shown until dismissed. */
  readonly notice: string | null;
  readonly showingCreate: boolean;
  /** The skill the Duplicate sheet copies. */
  readonly duplicating: SkillInfo | null;
  readonly showingConflicts: boolean;
}

const INITIAL: SkillsStateFields = {
  skills: [],
  conflicts: [],
  selectedSkillId: null,
  hasLoaded: false,
  loadFailed: false,
  error: null,
  notice: null,
  showingCreate: false,
  duplicating: null,
  showingConflicts: false,
};

export const selectedSkillOf = (s: SkillsStateFields): SkillInfo | null =>
  s.skills.find((skill) => skill.dir === s.selectedSkillId) ?? null;

/** Whether the person has any skill of their own. */
export const hasOwnSkillsOf = (s: SkillsStateFields): boolean =>
  s.skills.some((skill) => skill.scope !== 'builtin');

/**
 * The first-run card shows only once a load has listed the person's skills and found none: not
 * before the first load, and not when loading failed (their skills may just be unreachable).
 */
export const showsFirstRunOf = (s: SkillsStateFields): boolean =>
  s.hasLoaded && !s.loadFailed && !hasOwnSkillsOf(s);

const byName = (a: SkillInfo, b: SkillInfo): number =>
  a.name < b.name ? -1 : a.name > b.name ? 1 : 0;

/**
 * PurePoint's first, in the order it ships them; then the person's (listed even when empty);
 * then each project's, by project name. Within a group, by name.
 */
export function skillGroups(skills: readonly SkillInfo[]): SkillGroup[] {
  const groups: SkillGroup[] = [];
  const builtins = skills.filter((skill) => skill.scope === 'builtin');
  if (builtins.length > 0) {
    groups.push({
      id: 'builtin',
      kind: 'builtin',
      title: 'PurePoint',
      projectRoot: null,
      skills: builtins,
    });
  }
  groups.push({
    id: 'user',
    kind: 'user',
    title: 'Yours',
    projectRoot: null,
    skills: skills.filter((skill) => skill.scope === 'user').sort(byName),
  });
  const roots = [
    ...new Set(
      skills.flatMap((skill) =>
        skill.scope === 'project' && skill.project_root !== undefined ? [skill.project_root] : [],
      ),
    ),
  ].sort((a, b) => projectNameOf(a).localeCompare(projectNameOf(b)));
  for (const root of roots) {
    groups.push({
      id: `project:${root}`,
      kind: 'project',
      title: projectNameOf(root),
      projectRoot: root,
      skills: skills
        .filter((skill) => skill.scope === 'project' && skill.project_root === root)
        .sort(byName),
    });
  }
  return groups;
}

/** The name a duplicate starts with: `<name>-copy`, then `-copy-2`, … until it is free. */
export function duplicateSkillName(name: string, taken: ReadonlySet<string>): string {
  let candidate = `${name}-copy`;
  for (let n = 2; taken.has(candidate); n += 1) candidate = `${name}-copy-${String(n)}`;
  return candidate;
}

/** Where a conflicting copy came from, as the prompt names it. */
export function skillSourceTitle(source: string): string {
  switch (source) {
    case 'current':
      return 'The copy agents use now';
    case 'agents':
      return 'From ~/.agents/skills';
    case 'claude':
      return "From Claude's skills folder";
    case 'codex':
      return "From Codex's skills folder";
    case 'purepoint':
      return "PurePoint's built-in";
    default:
      return `From ${source}`;
  }
}

export function skillImportNotice(
  imported: readonly string[],
  skipped: readonly string[],
  failed: readonly string[] = [],
): string {
  const parts: string[] = [];
  if (imported.length === 0) parts.push('No new skills to bring in.');
  else {
    const noun = imported.length === 1 ? 'skill' : 'skills';
    parts.push(`Brought in ${String(imported.length)} ${noun}: ${imported.join(', ')}.`);
  }
  if (skipped.length > 0) {
    parts.push(`Skipped ${skipped.join(', ')}: the name is taken or not a skill name.`);
  }
  if (failed.length > 0) {
    parts.push(`Could not copy ${failed.join(', ')}.`);
  }
  return parts.join(' ');
}

/** Who gets a skill: every agent, or a project's. */
export function skillReach(skill: SkillInfo): string {
  const who =
    skill.project_root === undefined
      ? 'Every agent'
      : `Agents in ${projectNameOf(skill.project_root)}`;
  const reach = `${who} · Claude, Codex and OpenCode all get it`;
  return skill.read_only ? `${reach} · Built in, read-only` : reach;
}

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export class SkillsState {
  readonly store: StoreApi<SkillsStateFields>;
  private readonly client: DaemonRequester;
  private readonly sessions = new Map<string, FileTabSession>();
  /** The latest load: an older reply must not replace what a later one listed. */
  private loadGeneration = 0;

  constructor(client: DaemonRequester = localDaemonClient) {
    this.client = client;
    this.store = createStore<SkillsStateFields>()(() => INITIAL);
  }

  private get s(): SkillsStateFields {
    return this.store.getState();
  }

  private set(partial: Partial<SkillsStateFields>): void {
    this.store.setState(partial);
  }

  get skills(): readonly SkillInfo[] {
    return this.s.skills;
  }
  get conflicts(): readonly SkillConflict[] {
    return this.s.conflicts;
  }
  get error(): string | null {
    return this.s.error;
  }
  get notice(): string | null {
    return this.s.notice;
  }
  get selectedSkill(): SkillInfo | null {
    return selectedSkillOf(this.s);
  }

  // Event handlers call these (React's rules keep views from assigning to a hook value).
  select(id: string | null): void {
    this.set({ selectedSkillId: id });
  }
  setShowingCreate(shown: boolean): void {
    this.set({ showingCreate: shown, error: null });
  }
  setDuplicating(skill: SkillInfo | null): void {
    this.set({ duplicating: skill, error: null });
  }
  setShowingConflicts(shown: boolean): void {
    this.set({ showingConflicts: shown });
  }
  dismissError(): void {
    this.set({ error: null });
  }
  dismissNotice(): void {
    this.set({ notice: null });
  }

  /** The editor session for a skill's folder, kept while the skill is listed. */
  session(skill: SkillInfo): FileTabSession {
    let session = this.sessions.get(skill.dir);
    if (session === undefined) {
      session = new FileTabSession(true);
      session.treeWidth = 170;
      this.sessions.set(skill.dir, session);
    }
    return session;
  }

  // MARK: Loading

  /** The person's skills and PurePoint's, plus each project's. */
  async load(projectRoots: readonly string[]): Promise<void> {
    const generation = ++this.loadGeneration;
    try {
      const skills: SkillInfo[] = [];
      const conflicts: SkillConflict[] = [];
      for (const root of [null, ...projectRoots]) {
        const request: Request =
          root === null ? { type: 'skills_list' } : { type: 'skills_list', project_root: root };
        const response = await this.client.send(request);
        if (response.type === 'error') {
          // A project the daemon has not opened yet lists nothing of its own.
          if (root === null) throw new Error(response.message);
          continue;
        }
        if (response.type !== 'skill_list') continue;
        // Every listing repeats PurePoint's and the person's: take them once.
        skills.push(
          ...(root === null
            ? response.skills
            : response.skills.filter((skill) => skill.scope === 'project')),
        );
        for (const conflict of response.conflicts) {
          if (!conflicts.some((c) => c.id === conflict.id)) conflicts.push(conflict);
        }
      }
      if (generation !== this.loadGeneration) return;
      this.apply(skills, conflicts);
      this.set({ loadFailed: false });
    } catch (error) {
      if (generation !== this.loadGeneration) return;
      this.set({ error: `Could not load skills: ${describeError(error)}`, loadFailed: true });
    }
    this.set({ hasLoaded: true });
  }

  private apply(skills: SkillInfo[], conflicts: SkillConflict[]): void {
    const dirs = new Set(skills.map((skill) => skill.dir));
    for (const [dir, session] of this.sessions) {
      if (!dirs.has(dir)) {
        session.stopWatching();
        this.sessions.delete(dir);
      }
    }
    const kept = this.s.selectedSkillId !== null && dirs.has(this.s.selectedSkillId);
    const selectedSkillId = kept
      ? this.s.selectedSkillId
      : ((skills.find((skill) => skill.scope !== 'builtin') ?? skills[0])?.dir ?? null);
    this.set({
      skills,
      conflicts,
      selectedSkillId,
      ...(conflicts.length === 0 ? { showingConflicts: false } : {}),
    });
  }

  // MARK: Actions

  /** A new skill from a blank `SKILL.md`: the person's, or the project's at `projectRoot`. */
  create(
    name: string,
    description: string,
    projectRoot: string | null,
    projectRoots: readonly string[],
  ): Promise<boolean> {
    return this.perform(
      {
        type: 'skill_create',
        name,
        description,
        ...(projectRoot === null ? {} : { project_root: projectRoot }),
      },
      projectRoots,
    );
  }

  /** Copy `skill` (PurePoint's included) under a new name, as the person's or a project's. */
  duplicate(
    skill: SkillInfo,
    newName: string,
    projectRoot: string | null,
    projectRoots: readonly string[],
  ): Promise<boolean> {
    return this.perform(
      {
        type: 'skill_duplicate',
        name: skill.name,
        new_name: newName,
        ...(skill.project_root === undefined ? {} : { from_project_root: skill.project_root }),
        ...(projectRoot === null ? {} : { project_root: projectRoot }),
      },
      projectRoots,
    );
  }

  async delete(skill: SkillInfo, projectRoots: readonly string[]): Promise<void> {
    if (this.s.selectedSkillId === skill.dir) this.set({ selectedSkillId: null });
    await this.perform(
      {
        type: 'skill_delete',
        name: skill.name,
        ...(skill.project_root === undefined ? {} : { project_root: skill.project_root }),
      },
      projectRoots,
    );
  }

  /** Bring in skills from a folder: one skill's, or a folder of them. */
  async importSkills(
    path: string,
    projectRoot: string | null,
    projectRoots: readonly string[],
  ): Promise<void> {
    await this.perform(
      {
        type: 'skill_import',
        path,
        ...(projectRoot === null ? {} : { project_root: projectRoot }),
      },
      projectRoots,
    );
  }

  /** Keep one copy of a conflicting skill: `current`, a parked copy's source, or `purepoint`. */
  async resolve(
    conflict: SkillConflict,
    keep: string,
    projectRoots: readonly string[],
  ): Promise<void> {
    await this.perform({ type: 'skill_resolve_conflict', id: conflict.id, keep }, projectRoots);
  }

  /** Send one change, then reload; a created or copied skill becomes the selection. */
  private async perform(request: Request, projectRoots: readonly string[]): Promise<boolean> {
    this.set({ error: null });
    let succeeded = false;
    try {
      const response = await this.client.send(request);
      switch (response.type) {
        case 'skill_detail':
          this.set({ selectedSkillId: response.skill.dir });
          succeeded = true;
          break;
        case 'skill_import_result':
          this.set({
            notice: skillImportNotice(response.imported, response.skipped, response.failed),
          });
          succeeded = true;
          break;
        case 'ok':
          succeeded = true;
          break;
        case 'error':
          this.set({ error: response.message });
          break;
        default:
          this.set({ error: 'Unexpected reply from the daemon' });
      }
    } catch (error) {
      this.set({ error: describeError(error) });
    }
    await this.load(projectRoots);
    return succeeded;
  }
}

const states = new WeakMap<object, SkillsState>();

/** The app's skills state (one per app, like the hub's). */
export function skillsStateFor(owner: object): SkillsState {
  let state = states.get(owner);
  if (state === undefined) {
    state = new SkillsState();
    states.set(owner, state);
  }
  return state;
}
