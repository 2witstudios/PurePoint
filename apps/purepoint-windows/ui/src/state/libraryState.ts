// The Agents & skills page while the app runs: the item selected, what is typed in Find, Code or
// Preview, and an editing session for every item opened, so unsaved edits stay with their item when
// another is chosen, the page closes or a list loads again. The Mac's counterpart is
// State/LibraryState.swift.
//
// It has a DefinitionsState of its own: the command palette's lists follow the project it opens for.
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { SkillConflict, SkillInfo } from '../protocol';
import { relativePath, type FileNode } from '../model/fileNode.ts';
import {
  isNameTaken,
  LIBRARY_KINDS,
  newDefinition,
  placement,
  type Definition,
  type DefinitionKind,
  type Definitions,
  type LibraryKind,
  type PresetDefinition,
} from '../model/library.ts';
import { type ListedTool } from '../model/ownTools.ts';
import { describeRequestError } from '../services/daemonConnection.ts';
import { localFileHost, type FileHost } from '../services/fileHost.ts';
import { DefinitionSession } from './definitionSession.ts';
import { DefinitionsState, NO_PROJECT } from './definitionsState.ts';
import { SkillFiles } from './skillFiles.ts';
import { SkillsState } from './skillsState.ts';
import { ToolSession } from './toolSession.ts';
import { ToolsState } from './toolsState.ts';

/** An item by kind and id; a skill's id is its folder. */
export interface LibrarySelection {
  readonly kind: LibraryKind;
  readonly id: string;
  /** The skill's file shown, when it is not its SKILL.md. */
  readonly file?: string;
}

export interface LibraryNotice {
  readonly text: string;
  readonly isError: boolean;
}

export interface LibraryFields {
  /** The item last chosen; `selectedItem` says which is shown. */
  readonly selection: LibrarySelection | null;
  readonly query: string;
  readonly showPreview: boolean;
  /** The ids of items, and the paths of skill files, with unsaved edits. */
  readonly unsaved: ReadonlySet<string>;
  /** What the last action did, or why it failed. */
  readonly notice: LibraryNotice | null;
}

const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name);

export class LibraryState {
  readonly store: StoreApi<LibraryFields>;
  readonly definitions: DefinitionsState;
  readonly skills: SkillsState;
  readonly tools: ToolsState;
  /** Where the skills' files are: this PC, as the daemon keeps them there. */
  readonly host: FileHost;
  private readonly sessions = new Map<string, DefinitionSession>();
  private readonly toolSessions = new Map<string, ToolSession>();
  private readonly skillFiles = new Map<string, SkillFiles>();
  private roots: readonly string[] = [];

  constructor(
    options: {
      definitions?: DefinitionsState;
      skills?: SkillsState;
      tools?: ToolsState;
      host?: FileHost;
    } = {},
  ) {
    this.definitions = options.definitions ?? new DefinitionsState();
    this.skills = options.skills ?? new SkillsState();
    this.tools = options.tools ?? new ToolsState();
    this.host = options.host ?? localFileHost;
    this.store = createStore<LibraryFields>()(() => ({
      selection: null,
      query: '',
      showPreview: false,
      unsaved: new Set(),
      notice: null,
    }));
  }

  // MARK: Lists

  /** The items of a list, with any that went from it while they had unsaved edits. */
  listed<K extends DefinitionKind>(kind: K): readonly Definitions[K][] {
    const items: readonly Definitions[K][] = this.definitions.items[kind];
    const kept = [...this.sessions.values()].filter(
      ({ saved, isUnsaved }) =>
        saved.kind === kind && isUnsaved && !items.some(({ id }) => id === saved.id),
    );
    if (kept.length === 0) return items;
    return [...items, ...kept.map(({ saved }) => saved as Definitions[K])].sort(byName);
  }

  listedSkills(): readonly SkillInfo[] {
    const { skills } = this.skills;
    const kept = [...this.skillFiles.values()].filter(
      (files) =>
        files.unsavedPaths.length > 0 && !skills.some(({ dir }) => dir === files.skill.dir),
    );
    return kept.length === 0 ? skills : [...skills, ...kept.map(({ skill }) => skill)];
  }

  /** Every computer's tools, with any that went while it had unsaved edits. */
  listedTools(): readonly ListedTool[] {
    const { tools } = this.tools;
    const kept = [...this.toolSessions.values()].filter(
      ({ saved, isUnsaved }) => isUnsaved && !tools.some(({ id }) => id === saved.id),
    );
    return kept.length === 0 ? tools : [...tools, ...kept.map(({ saved }) => saved)];
  }

  async load(roots: readonly string[]): Promise<void> {
    this.roots = roots;
    await Promise.all([
      this.definitions.loadAll(roots),
      this.skills.load(roots).then(() => {
        this.prune();
      }),
    ]);
    this.prune();
  }

  private async reload(kind: 'skill' | DefinitionKind): Promise<void> {
    if (kind === 'skill') await this.skills.load(this.roots);
    else await this.definitions.load(kind, this.roots);
    this.prune();
  }

  /** Let go of what is no longer listed and has nothing unsaved. */
  private prune(): void {
    const { definitions, skills } = this;
    for (const [id, session] of this.sessions) {
      const listed = definitions.items[session.saved.kind].some((item) => item.id === id);
      if (!listed && !session.isUnsaved) this.sessions.delete(id);
    }
    for (const [dir, files] of this.skillFiles) {
      const skill = skills.skills.find((listed) => listed.dir === dir);
      if (skill !== undefined) files.setSkill(skill);
      else if (files.unsavedPaths.length === 0) this.dropSkill(dir);
    }
    this.noteUnsaved();
  }

  private noteUnsaved(): void {
    const unsaved = new Set([
      ...[...this.sessions].filter(([, session]) => session.isUnsaved).map(([id]) => id),
      ...[...this.toolSessions].filter(([, session]) => session.isUnsaved).map(([id]) => id),
      ...[...this.skillFiles.values()].flatMap((files) => files.unsavedPaths),
    ]);
    const before = this.store.getState().unsaved;
    if (unsaved.size === before.size && [...unsaved].every((id) => before.has(id))) return;
    this.store.setState({ unsaved });
  }

  // MARK: Selection

  select(selection: LibrarySelection): void {
    this.store.setState({ selection, notice: null });
  }

  /** Show a section: its first item, unless one of it is selected already. */
  selectSection(kind: LibraryKind): void {
    this.setQuery('');
    if (this.selected()?.kind === kind) return;
    const [id] = this.idsOf(kind);
    if (id !== undefined) this.select({ kind, id });
  }

  private idsOf(kind: LibraryKind): readonly string[] {
    if (kind === 'skill') return this.listedSkills().map(({ dir }) => dir);
    return (kind === 'tool' ? this.listedTools() : this.listed(kind)).map(({ id }) => id);
  }

  /** The item shown: the one chosen while it is listed, else the person's first skill, else any. */
  selected(): LibrarySelection | null {
    const { selection } = this.store.getState();
    const { hasLoaded } = this.skills.store.getState();
    const skills = this.listedSkills();
    if (selection !== null) {
      if (this.idsOf(selection.kind).includes(selection.id)) return selection;
    }
    if (!hasLoaded) return null;
    const own = skills.find((skill) => !skill.read_only) ?? skills[0];
    if (own !== undefined) return { kind: 'skill', id: own.dir };
    for (const kind of LIBRARY_KINDS) {
      const [id] = this.idsOf(kind);
      if (id !== undefined) return { kind, id };
    }
    return null;
  }

  /** Show the file at `path`, when it is in a listed skill's folder; a skill's text links to them. */
  openSkillFile(path: string): void {
    const skill = this.listedSkills().find(({ dir }) => relativePath(dir, path) !== null);
    if (skill === undefined) return;
    const isMain = relativePath(skill.path, path) === '';
    this.select({ kind: 'skill', id: skill.dir, ...(!isMain && { file: path }) });
  }

  /** A skill's file was renamed to `target`, or deleted (null): the page keeps showing it, or its SKILL.md. */
  async skillFileMoved(skill: SkillInfo, node: FileNode, target: string | null): Promise<void> {
    const shown = this.selected()?.file === node.absolutePath;
    await this.files(skill).moved(node, target);
    if (shown)
      this.select({ kind: 'skill', id: skill.dir, ...(target !== null && { file: target }) });
  }

  setQuery(query: string): void {
    this.store.setState({ query });
  }

  setShowPreview(showPreview: boolean): void {
    this.store.setState({ showPreview });
  }

  dismissNotice(): void {
    this.store.setState({ notice: null });
  }

  private say(text: string, isError = false): void {
    this.store.setState({ notice: { text, isError } });
  }

  // MARK: Editing

  session(item: Definition): DefinitionSession {
    const existing = this.sessions.get(item.id);
    if (existing !== undefined) return existing;
    const session = new DefinitionSession(this.definitions, item, () => {
      void this.reload(item.kind);
    });
    const note = () => {
      this.noteUnsaved();
    };
    session.store.subscribe(note);
    session.editor.store.subscribe(note);
    this.sessions.set(item.id, session);
    return session;
  }

  toolSession(tool: ListedTool): ToolSession {
    const existing = this.toolSessions.get(tool.id);
    if (existing !== undefined) return existing;
    const session = new ToolSession(this.tools, tool);
    const note = () => {
      this.noteUnsaved();
    };
    session.store.subscribe(note);
    session.editor.store.subscribe(note);
    this.toolSessions.set(tool.id, session);
    return session;
  }

  files(skill: SkillInfo): SkillFiles {
    const existing = this.skillFiles.get(skill.dir);
    if (existing !== undefined) return existing;
    const files = new SkillFiles(skill, this.host, {
      unsavedChange: () => {
        this.noteUnsaved();
      },
      mainSaved: () => {
        void this.reload('skill');
      },
    });
    this.skillFiles.set(skill.dir, files);
    return files;
  }

  hasUnsavedFiles(skill: SkillInfo): boolean {
    return (this.skillFiles.get(skill.dir)?.unsavedPaths.length ?? 0) > 0;
  }

  private dropSkill(dir: string): void {
    this.skillFiles.get(dir)?.stop();
    this.skillFiles.delete(dir);
  }

  // MARK: Actions

  /**
   * Make an item, or a copy of `source`, and show it. Resolves with why it could not be made, null
   * when it was.
   */
  async create(
    kind: 'skill' | DefinitionKind,
    fields: {
      name: string;
      /** For a skill. */
      description: string;
      /** Null: for every project, or a skill for every agent. */
      projectRoot: string | null;
      source: Definition | SkillInfo | null;
    },
  ): Promise<string | null> {
    try {
      const id =
        kind === 'skill'
          ? await this.createSkill(fields)
          : await this.createDefinition(kind, fields);
      this.select({ kind, id });
      return null;
    } catch (error) {
      return describeRequestError(error);
    }
  }

  private async createSkill({
    name,
    description,
    projectRoot,
    source,
  }: Parameters<LibraryState['create']>[1]): Promise<string> {
    const dir =
      source !== null && 'dir' in source
        ? await this.skills.duplicate(source, name, projectRoot, this.roots)
        : await this.skills.create(name, description, projectRoot, this.roots);
    if (dir !== null) return dir;
    const reason = this.skills.error ?? 'The skill was not made.';
    this.skills.dismissError();
    throw new Error(reason);
  }

  private async createDefinition(
    kind: DefinitionKind,
    { name, projectRoot, source }: Parameters<LibraryState['create']>[1],
  ): Promise<string> {
    const { definitions } = this;
    // The daemon saves over an item of the same name, so look at what is there now. An item for every
    // project may share its name with none in any of them.
    const everywhere = this.roots.length === 0 ? [NO_PROJECT] : this.roots;
    const roots = projectRoot === null ? everywhere : [projectRoot];
    const there = await Promise.all(roots.map((root) => definitions.list(kind, root)));
    if (isNameTaken(there.flat(), name, projectRoot)) {
      throw new Error(`${name} already exists.`);
    }
    const copied = source !== null && 'kind' in source ? await definitions.read(source) : null;
    if (source !== null && copied === null) throw new Error(`${source.name} is no longer there.`);
    const scope = projectRoot === null ? 'global' : 'local';
    const root = projectRoot ?? copied?.root ?? this.roots[0] ?? NO_PROJECT;
    const item: Definition =
      copied === null
        ? newDefinition(kind, name, scope, root)
        : ({ ...copied, ...placement(copied.kind, name, scope, root) } as Definition);
    await definitions.save(item);
    await this.reload(kind);
    return item.id;
  }

  /** Delete an item and its unsaved edits, then show the one that takes its place. */
  async delete(item: Definition | SkillInfo): Promise<void> {
    const isSkill = 'dir' in item;
    const kind = isSkill ? 'skill' : item.kind;
    const index = this.idsOf(kind).indexOf(isSkill ? item.dir : item.id);
    try {
      if (isSkill) {
        await this.skills.delete(item, this.roots);
        // The list says why it is still there.
        if (this.skills.error !== null) return;
        this.dropSkill(item.dir);
      } else {
        const listed = this.definitions.items[item.kind].some(({ id }) => id === item.id);
        if (listed) await this.definitions.delete(item);
        this.sessions.delete(item.id);
        await this.definitions.load(item.kind, this.roots);
      }
      this.prune();
      this.selectNear(kind, index);
    } catch (error) {
      this.say(`Could not delete ${item.name}: ${describeRequestError(error)}`, true);
    }
  }

  /** Show what took the place of an item that went. */
  private selectNear(kind: LibraryKind, index: number): void {
    const left = this.idsOf(kind);
    const next = left[Math.min(index, left.length - 1)];
    if (next !== undefined) this.select({ kind, id: next });
  }

  async removeTool(tool: ListedTool): Promise<void> {
    const index = this.idsOf('tool').indexOf(tool.id);
    await this.toolAction(`Could not remove ${tool.info.tool.name}`, async () => {
      // Kept here only for its unsaved edits, it is gone there already.
      if (this.tools.tools.some(({ id }) => id === tool.id)) await this.tools.remove(tool);
      this.toolSessions.delete(tool.id);
      this.noteUnsaved();
      this.selectNear('tool', index);
    });
  }

  /** Do `work` with a tool, and say why it failed. */
  async toolAction(failed: string, work: () => Promise<void>): Promise<void> {
    this.dismissNotice();
    try {
      await work();
    } catch (error) {
      this.say(`${failed}: ${describeRequestError(error)}`, true);
    }
  }

  /** Bring in skills from a folder: one skill's, or a folder of them. */
  async importSkills(path: string): Promise<void> {
    await this.skills.importSkills(path, null, this.roots);
    this.prune();
  }

  /** Keep one copy of a conflicting skill: `current`, a parked copy's source, or `purepoint`. */
  async resolveConflict(conflict: SkillConflict, keep: string): Promise<void> {
    await this.skills.resolve(conflict, keep, this.roots);
    this.prune();
  }

  /** Start a prompt or an agent, or run a swarm, in its project, else in `activeRoot`. */
  async launch(
    item: Exclude<Definition, PresetDefinition>,
    activeRoot: string | null,
  ): Promise<void> {
    const root = item.projectRoot ?? activeRoot ?? item.root;
    const { started, error } = await this.definitions.launch(item, root);
    const start = started.length === 0 ? null : `Started ${started.join(', ')}`;
    this.say([start, error].filter((part) => part !== null).join('. '), error !== null);
  }
}

const states = new WeakMap<object, LibraryState>();

/** The page of one app window, made on first use. */
export function libraryStateFor(owner: object): LibraryState {
  let state = states.get(owner);
  if (state === undefined) {
    state = new LibraryState();
    states.set(owner, state);
  }
  return state;
}
