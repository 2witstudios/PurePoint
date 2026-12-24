// A skill's folder on the Agents & skills page: its files, and an editor for each one opened. The
// editors live as long as the page's state, so unsaved edits wait for the person to come back.
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { SkillInfo } from '../protocol';
import { pathName, relativePath, type FileNode } from '../model/fileNode.ts';
import type { FileHost } from '../services/fileHost.ts';
import { EditorState } from './editorState.ts';
import { visibleEntry } from './fileTreeState.ts';

/** More files than this are not listed: a skill is a page of text and a few helpers. */
const MAX_FILES = 500;
const BUILT_IN_REASON =
  'Built in, read-only: PurePoint updates this skill with the app. Duplicate it to edit.';

export interface SkillFilesEvents {
  /** A file gained or lost unsaved edits. */
  unsavedChange(): void;
  mainSaved(): void;
}

export class SkillFiles {
  /** The files beside its SKILL.md, by relative path. */
  readonly store: StoreApi<{ readonly files: readonly FileNode[] }>;
  private skillValue: SkillInfo;
  private readonly host: FileHost;
  private readonly on: SkillFilesEvents;
  private readonly editors = new Map<string, EditorState>();
  private listing = 0;

  constructor(skill: SkillInfo, host: FileHost, on: SkillFilesEvents) {
    this.skillValue = skill;
    this.host = host;
    this.on = on;
    this.store = createStore(() => ({ files: [] as readonly FileNode[] }));
  }

  get skill(): SkillInfo {
    return this.skillValue;
  }

  get unsavedPaths(): string[] {
    return [...this.editors].filter(([, e]) => e.hasUnsavedChanges).map(([path]) => path);
  }

  /** The skill as it is listed now: settling a conflict can make its folder the built-in. */
  setSkill(skill: SkillInfo): void {
    this.skillValue = skill;
    for (const editor of this.editors.values()) this.limit(editor);
  }

  private limit(editor: EditorState): void {
    editor.setReadOnlyRoot(this.skill.read_only ? this.skill.dir : null, BUILT_IN_REASON);
  }

  editor(path: string): EditorState {
    const existing = this.editors.get(path);
    if (existing !== undefined) return existing;
    const editor = new EditorState();
    editor.setHost(this.host);
    this.limit(editor);
    this.editors.set(path, editor);
    editor.store.subscribe(({ currentFile }, before) => {
      const isDirty = currentFile?.isDirty === true;
      if (isDirty === (before.currentFile?.isDirty === true)) return;
      this.on.unsavedChange();
      // The list shows the name and description SKILL.md gives.
      if (path === this.skill.path && !isDirty) this.on.mainSaved();
    });
    void editor.openFile(path, pathName(path));
    return editor;
  }

  /** List the files, and again whenever the folder changes, until the returned call. */
  watch(): () => void {
    void this.list();
    return this.host.watch(this.skill.dir, () => {
      void this.list();
    });
  }

  private async list(): Promise<void> {
    const listing = ++this.listing;
    const { dir, path: main } = this.skill;
    const files: FileNode[] = [];
    const visit = async (directory: string): Promise<void> => {
      const entries = await this.host.list(directory, dir).catch(() => []);
      for (const entry of entries.filter(visibleEntry)) {
        if (files.length >= MAX_FILES) return;
        if (entry.isDirectory) await visit(entry.path);
        else if (relativePath(main, entry.path) !== '') {
          files.push({
            name: entry.name,
            absolutePath: entry.path,
            relativePath: relativePath(dir, entry.path) ?? entry.name,
            isDirectory: false,
            children: [],
          });
        }
      }
    };
    await visit(dir);
    if (listing !== this.listing) return;
    files.sort((a, b) => a.relativePath.localeCompare(b.relativePath));
    this.store.setState({ files });
  }

  /** `node` was renamed to `target`, or deleted (null): unsaved edits go with a rename. */
  async moved(node: FileNode, target: string | null): Promise<void> {
    const editor = this.editors.get(node.absolutePath);
    this.drop(node.absolutePath);
    if (target !== null && editor?.currentFile?.isDirty === true) {
      const { content } = editor.currentFile;
      const next = this.editor(target);
      await next.openFile(target, pathName(target));
      next.updateContent(content);
    }
    this.on.unsavedChange();
    await this.list();
  }

  private drop(path: string): void {
    this.editors.get(path)?.stopWatching();
    this.editors.delete(path);
  }

  stop(): void {
    for (const path of [...this.editors.keys()]) this.drop(path);
  }
}
