// One of the person's own tools being edited on the Agents & skills page: its fields, the values
// typed for its secrets, and its guide in the same editor a workspace file has. One draft with one
// save, as a DefinitionSession has.
import { createStore, type StoreApi } from 'zustand/vanilla';
import {
  draftSecrets,
  isToolComplete,
  ownValue,
  toolDraft,
  toolVersion,
  withDraft,
  type ListedTool,
  type ToolDraft,
} from '../model/ownTools.ts';
import { FileNotFoundError, FileWriteConflictError } from '../services/fileHost.ts';
import { textHost, VersionStamp } from './definitionSession.ts';
import { EditorState } from './editorState.ts';
import type { ToolsState } from './toolsState.ts';

export interface ToolSessionFields {
  /** The tool as it was last read or saved. */
  readonly saved: ListedTool;
  /** What was changed since; null when nothing was. */
  readonly changed: ToolDraft | null;
}

const guideOf = ({ info }: ListedTool): string => info.tool.guide ?? '';

export const GUIDE_FILE = 'guide.md';

export class ToolSession {
  readonly store: StoreApi<ToolSessionFields>;
  readonly editor = new EditorState();
  private readonly tools: ToolsState;
  private readonly stamp = new VersionStamp();

  constructor(tools: ToolsState, tool: ListedTool) {
    this.tools = tools;
    this.store = createStore<ToolSessionFields>()(() => ({ saved: tool, changed: null }));
    this.editor.setHost(
      textHost(tool.id, {
        read: async () => {
          const now = await this.tools.read(this.saved);
          if (now === null) throw new FileNotFoundError(this.saved.info.tool.name);
          // Reload gives up the fields with the text.
          const { saveConflict } = this.editor.store.getState();
          this.store.setState({ saved: now, ...(saveConflict && { changed: null }) });
          return { content: guideOf(now), isBinary: false, modifiedMs: this.stampOf(now) };
        },
        stat: async () => {
          const now = await this.tools.read(this.saved);
          return now === null ? null : this.stampOf(now);
        },
        write: (path, text, expected) => this.write(path, text, expected),
      }),
    );
  }

  get saved(): ListedTool {
    return this.store.getState().saved;
  }

  get draft(): ToolDraft {
    return toolDraftOf(this.store.getState());
  }

  get isUnsaved(): boolean {
    return this.editor.hasUnsavedChanges || this.store.getState().changed !== null;
  }

  /** Change fields; a draft put back to what is saved is no change. */
  edit(changes: Partial<ToolDraft>): void {
    const next = { ...this.draft, ...changes };
    const isSame = JSON.stringify(next) === JSON.stringify(toolDraft(this.saved.info.tool));
    this.store.setState({ changed: isSame ? null : next });
  }

  /**
   * Drop the value for `secret` that `then` had, when its command was sent: a later save would put it
   * in place of the command. What was typed since stays.
   */
  forgetTyped(secret: string, then: ToolDraft): void {
    const { named, values } = this.draft;
    const had = new Map(then.named.map(({ key, value }) => [key, value]));
    this.edit({
      named: named.map((row) =>
        row.name.trim() === secret && had.get(row.key) === row.value ? { ...row, value: '' } : row,
      ),
      values: Object.fromEntries(
        Object.entries(values).filter(
          ([name, value]) => name !== secret || value !== ownValue(then.values, name),
        ),
      ),
    });
  }

  async refresh(): Promise<void> {
    if (this.editor.currentFile === null) await this.editor.openFile(this.saved.id, GUIDE_FILE);
    else if (!this.isUnsaved) await this.editor.checkForExternalChanges();
  }

  async save(): Promise<void> {
    if (!this.isUnsaved || !isToolComplete(this.draft)) return;
    if (this.editor.currentFile === null) await this.refresh();
    await this.editor.requestSave();
  }

  private stampOf = ({ info }: ListedTool): number => this.stamp.of(toolVersion(info.tool));

  private async write(path: string, text: string, expected: number | null): Promise<number> {
    const before = await this.tools.read(this.saved);
    if ((before === null ? null : this.stampOf(before)) !== expected) {
      throw new FileWriteConflictError(path);
    }
    const sent = this.store.getState().changed;
    const draft = this.draft;
    const { tool } = (before ?? this.saved).info;
    const saved = await this.tools.save(
      this.saved.place,
      withDraft(tool, draft, text),
      draftSecrets(draft),
      before === null ? undefined : tool.name,
    );
    this.store.setState(({ changed }) => ({
      saved,
      // What was typed while the save was in flight stays unsaved.
      changed: changed === sent ? null : changed,
    }));
    return this.stampOf(saved);
  }
}

export const toolDraftOf = ({ saved, changed }: ToolSessionFields): ToolDraft =>
  changed ?? toolDraft(saved.info.tool);
