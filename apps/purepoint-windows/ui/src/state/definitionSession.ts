// One saved prompt, agent, swarm or trigger preset being edited on the Agents & skills page: the
// item as it was read, the fields changed since, and its text in the same editor a workspace file
// has. Fields and text are one draft with one save.
//
// The editor reads and saves through a FileHost of one "file": reading asks the daemon for the item,
// writing reads it again and, if it changed since, refuses as it does for a file changed on disk
// (Reload or Overwrite), else sends the whole item back. A swarm and a preset have no text; their
// editor saves and reports for them all the same.
import { createStore, type StoreApi } from 'zustand/vanilla';
import {
  definitionText,
  isComplete,
  keepRowKeys,
  saveRequest,
  withDefinitionText,
  type Definition,
  type Definitions,
} from '../model/library.ts';
import { FileNotFoundError, FileWriteConflictError, type FileHost } from '../services/fileHost.ts';
import type { DefinitionsState } from './definitionsState.ts';
import { EditorState } from './editorState.ts';

type Fields<K extends keyof Definitions> = Partial<Omit<Definitions[K], 'kind'>>;
/** Changed fields; a view sets only those its kind has. */
export type DefinitionEdits = Fields<'prompt'> &
  Fields<'agent'> &
  Fields<'swarm'> &
  Fields<'preset'>;

export interface DefinitionSessionFields {
  /** The item as it was last read or saved. */
  readonly saved: Definition;
  readonly edits: DefinitionEdits;
}

/** A host of one text that is not a file: nothing beside it, and nothing to watch. */
export function textHost(
  identity: string,
  text: Pick<FileHost, 'read' | 'stat' | 'write'>,
): FileHost {
  return {
    ...text,
    isLocal: true,
    identity,
    list: () => Promise.resolve([]),
    rename: null,
    remove: () => Promise.reject(new Error('Only its text can be changed here.')),
    watch: () => () => undefined,
  };
}

/** The name the strip over the text shows. */
export const definitionFileName = ({ kind, name }: Definition): string =>
  kind === 'prompt' || kind === 'agent' ? `${name}.md` : name;

/** What a save would send: two reads that agree on it are the same version. */
const versionOf = (item: Definition): string => JSON.stringify(saveRequest(item));

const sameValue = (a: unknown, b: unknown): boolean =>
  a === b || JSON.stringify(a) === JSON.stringify(b);

/** Stands in for a file's modification time: it moves when what was read differs. */
export class VersionStamp {
  private version = '';
  private at = 0;

  of(version: string): number {
    if (version !== this.version) {
      this.version = version;
      this.at += 1;
    }
    return this.at;
  }
}

export class DefinitionSession {
  readonly store: StoreApi<DefinitionSessionFields>;
  readonly editor = new EditorState();
  private readonly definitions: DefinitionsState;
  private readonly onSaved: () => void;
  private readonly stamp = new VersionStamp();

  constructor(definitions: DefinitionsState, item: Definition, onSaved: () => void) {
    this.definitions = definitions;
    this.onSaved = onSaved;
    this.store = createStore<DefinitionSessionFields>()(() => ({ saved: item, edits: {} }));
    this.editor.setHost(
      textHost(item.id, {
        read: async () => {
          const read = await this.definitions.read(this.saved);
          if (read === null) throw new FileNotFoundError(this.saved.name);
          const now = keepRowKeys(read, this.draft);
          // Reload gives up the fields with the text; reading a clean item again finds none.
          const { saveConflict } = this.editor.store.getState();
          this.store.setState({ saved: now, ...(saveConflict && { edits: {} }) });
          return {
            content: definitionText(now),
            isBinary: false,
            modifiedMs: this.stampOf(now),
          };
        },
        stat: async () => {
          const now = await this.definitions.read(this.saved);
          return now === null ? null : this.stampOf(now);
        },
        write: (path, text, expected) => this.write(path, text, expected),
      }),
    );
  }

  get saved(): Definition {
    return this.store.getState().saved;
  }

  /** The item with the changed fields; its text is the editor's. */
  get draft(): Definition {
    return draftOf(this.store.getState());
  }

  get isUnsaved(): boolean {
    return this.editor.hasUnsavedChanges || hasEdits(this.store.getState());
  }

  /** Change fields; one put back to what is saved is no change. */
  edit(changes: DefinitionEdits): void {
    this.store.setState(({ saved, edits }) => ({
      edits: Object.fromEntries(
        Object.entries({ ...edits, ...changes }).filter(
          ([field, value]) => !sameValue(value, saved[field as keyof Definition]),
        ),
      ),
    }));
  }

  /** Read the item the first time, and again whenever it is shown without unsaved edits. */
  async refresh(): Promise<void> {
    if (this.editor.currentFile === null) {
      await this.editor.openFile(this.saved.id, definitionFileName(this.saved));
    } else if (!this.isUnsaved) {
      await this.editor.checkForExternalChanges();
    }
  }

  async save(): Promise<void> {
    if (!this.isUnsaved || !isComplete(this.draft)) return;
    // It could not be read before: a save is checked against what is there.
    if (this.editor.currentFile === null) await this.refresh();
    await this.editor.requestSave();
  }

  private stampOf(item: Definition): number {
    return this.stamp.of(versionOf(item));
  }

  private async write(path: string, text: string, expected: number | null): Promise<number> {
    const before = await this.definitions.read(this.saved);
    if ((before === null ? null : this.stampOf(before)) !== expected) {
      throw new FileWriteConflictError(path);
    }
    const sent = this.store.getState().edits;
    const item = withDefinitionText(this.draft, text);
    await this.definitions.save(item);
    // The daemon may keep it in its own form (a prompt's leading blank lines go).
    const read = await this.definitions.read(item).catch(() => null);
    const saved = read === null ? item : keepRowKeys(read, item);
    this.store.setState(({ edits }) => ({
      saved,
      // A field changed while the save was in flight stays unsaved.
      edits: Object.fromEntries(
        Object.entries(edits).filter(
          ([field, value]) => value !== sent[field as keyof DefinitionEdits],
        ),
      ),
    }));
    this.onSaved();
    return this.stampOf(saved);
  }
}

export const draftOf = ({ saved, edits }: DefinitionSessionFields): Definition => ({
  ...saved,
  ...edits,
});

export const hasEdits = ({ edits }: DefinitionSessionFields): boolean =>
  Object.keys(edits).length > 0;

/** A saved prompt where an agent uses it: its text, read-only. */
export function savedPromptEditor(definitions: DefinitionsState, prompt: Definition): EditorState {
  const editor = new EditorState();
  editor.setHost(
    textHost(prompt.id, {
      read: async () => {
        const now = await definitions.read(prompt);
        if (now === null) throw new FileNotFoundError(prompt.name);
        return { content: definitionText(now), isBinary: false, modifiedMs: 0 };
      },
      stat: () => Promise.resolve(0),
      write: () => Promise.reject(new Error('It is changed on its own page.')),
    }),
  );
  editor.setReadOnlyRoot(prompt.id);
  void editor.openFile(prompt.id, definitionFileName(prompt));
  return editor;
}
