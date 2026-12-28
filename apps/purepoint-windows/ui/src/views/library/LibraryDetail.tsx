// The right side of the Agents & skills page: the item's name and actions, its fields, and its text
// in the same editor a workspace file has.
import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { useStore } from 'zustand';
import type { SkillInfo } from '../../protocol';
import { relativePath } from '../../model/fileNode.ts';
import { definitionReach, isComplete, promptNamed, type Definition } from '../../model/library.ts';
import type { AppState } from '../../state/appState.ts';
import {
  definitionFileName,
  draftOf,
  hasEdits,
  savedPromptEditor,
  type DefinitionSession,
} from '../../state/definitionSession.ts';
import type { EditorState } from '../../state/editorState.ts';
import type { LibrarySelection, LibraryState } from '../../state/libraryState.ts';
import { skillReach } from '../../state/skillsState.ts';
import { EditorNoticeBanners } from '../editor/EditorNoticeBanners.tsx';
import {
  FileEditorContent,
  FilePanePlaceholder,
  MarkdownViewPicker,
} from '../filePane/FileEditorContent.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';
import { AgentFields, PresetFields, PromptFields, SwarmFields } from './DefinitionFields.tsx';
import { Notice } from './libraryControls.tsx';

export interface DetailActions {
  onDuplicate: () => void;
  onDelete: () => void;
}

export function Header({
  name,
  reach,
  children,
}: {
  name: string;
  reach: string;
  children: ReactNode;
}) {
  return (
    <header className="library-header">
      <div className="library-header-text">
        <h2 title={name}>{name}</h2>
        <span title={reach}>{reach}</span>
      </div>
      {children}
    </header>
  );
}

const DeleteButton = ({ onDelete }: Pick<DetailActions, 'onDelete'>) => (
  <button type="button" className="library-button" data-tone="destructive" onClick={onDelete}>
    Delete
  </button>
);

export function SaveButton({
  disabled = false,
  onSave,
}: {
  disabled?: boolean;
  onSave: () => void;
}) {
  return (
    <button
      type="button"
      className="library-button"
      data-tone="primary"
      disabled={disabled}
      onClick={onSave}
    >
      Save
    </button>
  );
}

/** A text under its strip: the file's name, whether it is saved, and Code or Preview. */
export function TextEditor({
  library,
  editor,
  fileName,
  isUnsaved,
  action = null,
  lead = null,
}: {
  library: LibraryState;
  editor: EditorState;
  fileName: string;
  isUnsaved: boolean;
  /** Beside the name: where a text shown here is changed. */
  action?: ReactNode;
  /** Before the name: what else could be shown here. */
  lead?: ReactNode;
}) {
  const file = useStore(editor.store, (s) => s.currentFile);
  const showPreview = useStore(library.store, (s) => s.showPreview);
  return (
    <div className="library-editor">
      <div className="library-strip">
        {lead}
        <span className="library-strip-name" title={fileName}>
          {fileName}
        </span>
        {action}
        <span className="library-strip-state" role="status">
          {file !== null && (file.isReadOnly ? 'Read only' : isUnsaved ? 'Unsaved' : 'Saved')}
        </span>
        {file?.language === 'markdown' && (
          <MarkdownViewPicker
            showPreview={showPreview}
            onChange={(shown) => {
              library.setShowPreview(shown);
            }}
          />
        )}
      </div>
      <FileEditorContent
        editor={editor}
        emptyText="Loading…"
        preview={
          showPreview
            ? {
                onOpenFile: (path) => {
                  library.openSkillFile(path);
                },
              }
            : null
        }
      />
    </div>
  );
}

export function SkillDetail({
  library,
  skill,
  selection,
  onDuplicate,
  onDelete,
}: DetailActions & { library: LibraryState; skill: SkillInfo; selection: LibrarySelection }) {
  const files = library.files(skill);
  const path = selection.file ?? skill.path;
  const editor = files.editor(path);
  const isUnsaved = useStore(editor.store, (s) => s.currentFile?.isDirty === true);
  useEffect(() => files.watch(), [files]);
  return (
    <>
      <Header name={skill.name} reach={skillReach(skill)}>
        {isUnsaved && (
          <SaveButton
            onSave={() => {
              void editor.requestSave();
            }}
          />
        )}
        <button type="button" className="library-button" onClick={onDuplicate}>
          {skill.read_only ? 'Duplicate to edit' : 'Duplicate'}
        </button>
        {!skill.read_only && <DeleteButton onDelete={onDelete} />}
      </Header>
      <PageNotice library={library} />
      <TextEditor
        key={path}
        library={library}
        editor={editor}
        fileName={relativePath(skill.dir, path) ?? path}
        isUnsaved={isUnsaved}
      />
    </>
  );
}

/** Why Spawn or Run has to wait, null when it does not. */
function launchBlock(
  draft: Definition,
  isUnsaved: boolean,
  activeRoot: string | null,
): string | null {
  if (isUnsaved) return 'Save your changes first';
  if ((draft.projectRoot ?? activeRoot) === null) return 'Open a project first';
  return draft.kind === 'swarm' && draft.roster.length === 0 ? 'Add an agent first' : null;
}

export function DefinitionDetail({
  app,
  library,
  item,
  onDuplicate,
  onDelete,
}: DetailActions & { app: AppState; library: LibraryState; item: Definition }) {
  const session = library.session(item);
  const fields = useStore(session.store);
  const isTextUnsaved = useStore(session.editor.store, (s) => s.currentFile?.isDirty === true);
  const activeRoot = useStore(app.store, () => app.activeLocalProjectRoot);
  const [launching, setLaunching] = useState(false);
  const draft = draftOf(fields);
  const isUnsaved = isTextUnsaved || hasEdits(fields);
  useEffect(() => {
    void session.refresh();
  }, [session]);

  if (draft.kind === 'preset' && draft.error !== null) {
    return (
      <>
        <Header name={draft.name} reach={definitionReach(draft)}>
          <DeleteButton onDelete={onDelete} />
        </Header>
        <PageNotice library={library} />
        <p className="library-error library-invalid">{draft.error}</p>
      </>
    );
  }

  const block = launchBlock(draft, isUnsaved, activeRoot);
  return (
    <>
      <Header name={draft.name} reach={definitionReach(draft)}>
        {draft.kind !== 'preset' && (
          <button
            type="button"
            className="library-button"
            disabled={block !== null || launching}
            title={block ?? undefined}
            onClick={() => {
              setLaunching(true);
              void library.launch(draft, activeRoot).finally(() => {
                setLaunching(false);
              });
            }}
          >
            {draft.kind === 'swarm' ? 'Run' : 'Spawn'}
          </button>
        )}
        {isUnsaved && (
          <SaveButton
            disabled={!isComplete(draft)}
            onSave={() => {
              void session.save();
            }}
          />
        )}
        <button type="button" className="library-button" onClick={onDuplicate}>
          Duplicate
        </button>
        <DeleteButton onDelete={onDelete} />
      </Header>
      <PageNotice library={library} />
      <DefinitionBody
        app={app}
        library={library}
        session={session}
        draft={draft}
        isUnsaved={isUnsaved}
      />
    </>
  );
}

export function PageNotice({ library }: { library: LibraryState }) {
  const notice = useStore(library.store, (s) => s.notice);
  return (
    notice !== null && (
      <Notice
        {...notice}
        onDismiss={() => {
          library.dismissNotice();
        }}
      />
    )
  );
}

function DefinitionBody({
  app,
  library,
  session,
  draft,
  isUnsaved,
}: {
  app: AppState;
  library: LibraryState;
  session: DefinitionSession;
  draft: Definition;
  isUnsaved: boolean;
}) {
  const props = { app, library, session };
  if (draft.kind === 'swarm' || draft.kind === 'preset') {
    return (
      <>
        <EditorNoticeBanners editor={session.editor} />
        <QuietScroll className="library-form-host" axis="y">
          <div className="library-form">
            {draft.kind === 'swarm' ? (
              <SwarmFields {...props} swarm={draft} />
            ) : (
              <PresetFields {...props} preset={draft} />
            )}
          </div>
        </QuietScroll>
      </>
    );
  }
  const usesPrompt = draft.kind === 'agent' && draft.agentType !== 'terminal';
  return (
    <>
      <div className="library-fields">
        {draft.kind === 'prompt' ? (
          <PromptFields {...props} prompt={draft} />
        ) : (
          <AgentFields {...props} agent={draft} />
        )}
      </div>
      {draft.kind === 'agent' && !usesPrompt ? (
        // A terminal runs its command; there is no text to show, but there are its notices.
        <EditorNoticeBanners editor={session.editor} />
      ) : draft.kind === 'agent' && draft.template !== null ? (
        <>
          <EditorNoticeBanners editor={session.editor} />
          <UsedPrompt library={library} name={draft.template} projectRoot={draft.projectRoot} />
        </>
      ) : (
        <TextEditor
          library={library}
          editor={session.editor}
          fileName={definitionFileName(draft)}
          isUnsaved={isUnsaved}
        />
      )}
    </>
  );
}

/** The saved prompt an agent uses, read-only, with a link to where it is changed. */
function UsedPrompt({
  library,
  name,
  projectRoot,
}: {
  library: LibraryState;
  name: string;
  projectRoot: string | null;
}) {
  const { definitions } = library;
  const prompts = useStore(definitions.store, (s) => s.items.prompt);
  const prompt = promptNamed(prompts, name, projectRoot);
  // A reload of the list reads its text again.
  const editor = useMemo(
    () => (prompt === null ? null : savedPromptEditor(definitions, prompt)),
    [definitions, prompt],
  );
  if (prompt === null || editor === null) {
    return <FilePanePlaceholder text={`Saved prompt '${name}' not found`} icon="doc.text" />;
  }
  return (
    <TextEditor
      library={library}
      editor={editor}
      fileName={definitionFileName(prompt)}
      isUnsaved={false}
      action={
        <button
          type="button"
          className="library-link"
          onClick={() => {
            library.select({ kind: 'prompt', id: prompt.id });
          }}
        >
          {`Open ${name}`}
        </button>
      }
    />
  );
}
