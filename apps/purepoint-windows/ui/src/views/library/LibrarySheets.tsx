// The sheets of the Agents & skills page: a new item or a copy of one, deleting one, and choosing
// between the differing copies of a skill.
import { useState } from 'react';
import { useStore } from 'zustand';
import type { SkillConflict, SkillCopy, SkillInfo } from '../../protocol';
import {
  duplicateName,
  libraryKindTitle,
  projectNameOf,
  type Definition,
  type DefinitionKind,
} from '../../model/library.ts';
import type { ListedTool } from '../../model/ownTools.ts';
import { revealInExplorer } from '../../services/opener.ts';
import type { LibraryState } from '../../state/libraryState.ts';
import { skillSourceTitle } from '../../state/skillsState.ts';
import { Select, Sheet, TextInput } from './libraryControls.tsx';

const projectRootOf = (item: Definition | SkillInfo): string | null =>
  'dir' in item ? (item.project_root ?? null) : item.projectRoot;

/** A new item (`source` null) or a copy of `source`: its name, and who it is for. */
export function ItemSheet({
  library,
  kind,
  source,
  projectRoots,
  onDismiss,
}: {
  library: LibraryState;
  kind: 'skill' | DefinitionKind;
  source: Definition | SkillInfo | null;
  projectRoots: readonly string[];
  onDismiss: () => void;
}) {
  const [name, setName] = useState(() => {
    if (source === null) return '';
    const items = kind === 'skill' ? library.listedSkills() : library.listed(kind);
    return duplicateName(
      source.name,
      items.map((item) => item.name),
    );
  });
  const [description, setDescription] = useState('');
  /** Empty for every project, or a skill for every agent. */
  const [projectRoot, setProjectRoot] = useState(
    (source === null ? null : projectRootOf(source)) ?? '',
  );
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const isSkill = kind === 'skill';

  const save = () => {
    setSaving(true);
    void library
      .create(kind, {
        name: name.trim(),
        description: description.trim(),
        projectRoot: projectRoot === '' ? null : projectRoot,
        source,
      })
      .then((refusal) => {
        setSaving(false);
        if (refusal === null) onDismiss();
        else setError(refusal);
      });
  };

  return (
    <Sheet
      title={
        source === null ? `New ${libraryKindTitle(kind).toLowerCase()}` : `Duplicate ${source.name}`
      }
      canSubmit={name.trim() !== '' && !saving}
      submitTitle={source === null ? 'Create' : 'Duplicate'}
      error={error}
      onCancel={onDismiss}
      onSubmit={save}
    >
      <TextInput label="Name" value={name} onChange={setName} />
      {isSkill && <p>Lowercase letters, digits and hyphens, like review-pr.</p>}
      {isSkill && source === null && (
        <TextInput
          label="Description"
          placeholder="When an agent should use it"
          value={description}
          onChange={setDescription}
        />
      )}
      <Select
        label="For"
        value={projectRoot}
        options={[
          { value: '', title: isSkill ? 'Every agent (yours)' : 'Every project' },
          ...projectRoots.map((root) => ({
            value: root,
            title: isSkill ? `Agents in ${projectNameOf(root)}` : projectNameOf(root),
          })),
        ]}
        onChange={setProjectRoot}
      />
    </Sheet>
  );
}

function deletionText(item: Definition | SkillInfo): string | null {
  if ('dir' in item) {
    return item.scope === 'project'
      ? "Its folder is removed from the project's .agents/skills. Commit the change to share it."
      : 'Its folder is removed from ~/.agents/skills, and no agent gets it any more.';
  }
  return item.kind === 'preset' ? 'Chats that already added it keep their triggers.' : null;
}

export function DeleteSheet({
  library,
  item,
  onDismiss,
}: {
  library: LibraryState;
  item: Definition | SkillInfo;
  onDismiss: () => void;
}) {
  const text = deletionText(item);
  return (
    <Sheet
      title={`Delete ${item.name}?`}
      submitTitle="Delete"
      isDestructive
      onCancel={onDismiss}
      onSubmit={() => {
        onDismiss();
        void library.delete(item);
      }}
    >
      {text === null ? undefined : <p>{text}</p>}
    </Sheet>
  );
}

export function RemoveToolSheet({
  library,
  tool,
  onDismiss,
}: {
  library: LibraryState;
  tool: ListedTool;
  onDismiss: () => void;
}) {
  return (
    <Sheet
      title={`Remove ${tool.info.tool.name}?`}
      submitTitle="Remove"
      isDestructive
      onCancel={onDismiss}
      onSubmit={() => {
        onDismiss();
        void library.removeTool(tool);
      }}
    >
      <p>
        {`No agent has it any more, and ${tool.place.name} forgets its keys and its sign-in. The program itself stays.`}
      </p>
    </Sheet>
  );
}

/**
 * The skills the merge of the harness folders found in differing copies: agents use the newest
 * for now; the person keeps one and the others are deleted.
 */
export function SkillConflictsSheet({
  library,
  onDismiss,
}: {
  library: LibraryState;
  onDismiss: () => void;
}) {
  const conflicts = useStore(library.skills.store, (s) => s.conflicts);
  const error = useStore(library.skills.store, (s) => s.error);
  /** The choice waiting for its confirmation: keeping one copy deletes the others. */
  const [confirming, setConfirming] = useState<{ id: string; source: string } | null>(null);
  const resolve = (conflict: SkillConflict, source: string) => {
    setConfirming(null);
    void library.resolveConflict(conflict, source).then(() => {
      if (library.skills.conflicts.length === 0) onDismiss();
    });
  };
  const keep = (conflict: SkillConflict, source: string) => {
    if (copiesDeletedBy(conflict, source).length === 0) resolve(conflict, source);
    else setConfirming({ id: conflict.id, source });
  };
  return (
    <Sheet
      title="Choose which copy to keep"
      submitTitle="Done"
      error={error}
      onCancel={null}
      onSubmit={onDismiss}
    >
      <p>
        These skills had different copies in Claude&apos;s, Codex&apos;s or the shared skills
        folder. Agents use the newest copy for now. Keep one and the others are deleted.
      </p>
      {conflicts.map((conflict) => (
        <section key={conflict.id} className="library-conflict" data-testid="skill-conflict">
          <h3>
            {conflict.name}
            {conflict.project_root !== undefined && ` in ${projectNameOf(conflict.project_root)}`}
          </h3>
          {conflict.builtin && (
            <p>
              Your skill has the name of one built into PurePoint. Keep yours, or use
              PurePoint&apos;s instead.
            </p>
          )}
          {[conflict.current, ...conflict.parked].map((copy) => (
            <CopyOption
              key={copy.source}
              title={copyTitle(conflict, copy.source)}
              copy={copy}
              onKeep={() => {
                keep(conflict, copy.source);
              }}
            />
          ))}
          {conflict.builtin && (
            <CopyOption
              title={skillSourceTitle('purepoint')}
              copy={null}
              onKeep={() => {
                keep(conflict, 'purepoint');
              }}
            />
          )}
          {confirming?.id === conflict.id && (
            <KeepConfirmation
              conflict={conflict}
              source={confirming.source}
              onCancel={() => {
                setConfirming(null);
              }}
              onConfirm={() => {
                resolve(conflict, confirming.source);
              }}
            />
          )}
        </section>
      ))}
    </Sheet>
  );
}

function KeepConfirmation({
  conflict,
  source,
  onCancel,
  onConfirm,
}: {
  conflict: SkillConflict;
  source: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const deleted = copiesDeletedBy(conflict, source);
  const names = deleted.map(
    (copy) => `${copyTitle(conflict, copy.source).toLowerCase()} (${copy.found_at ?? copy.path})`,
  );
  return (
    <div className="library-confirm" role="alertdialog" aria-label="Confirm keep">
      <p>
        {`Keep ${copyTitle(conflict, source).toLowerCase()}? This deletes ${names.join(' and ')}. It cannot be undone.`}
      </p>
      <div className="library-sheet-actions">
        <button type="button" className="library-button" onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className="library-button"
          data-tone="destructive"
          onClick={onConfirm}
        >
          {deleted.length === 1 ? 'Delete the other copy' : 'Delete the other copies'}
        </button>
      </div>
    </div>
  );
}

/** What the sheet calls a conflict's copy. */
function copyTitle(conflict: SkillConflict, source: string): string {
  return conflict.builtin && source === 'current' ? 'Your skill' : skillSourceTitle(source);
}

/** The copies keeping `source` deletes: every other copy (PurePoint's is never a file to delete). */
function copiesDeletedBy(conflict: SkillConflict, source: string): SkillCopy[] {
  return [conflict.current, ...conflict.parked].filter((copy) => copy.source !== source);
}

function CopyOption({
  title,
  copy,
  onKeep,
}: {
  title: string;
  copy: SkillCopy | null;
  onKeep: () => void;
}) {
  const description =
    copy === null ? 'Installed and updated with the app; read-only.' : copy.description;
  return (
    <div className="library-copy">
      <div className="library-copy-text">
        <b>{title}</b>
        {description !== '' && <span>{description}</span>}
        {copy !== null && (
          <>
            <code>{copy.found_at ?? copy.path}</code>
            <small>Changed {new Date(copy.modified_ms).toLocaleString()}</small>
          </>
        )}
      </div>
      {copy !== null && (
        <button
          type="button"
          className="library-button"
          onClick={() => {
            revealInExplorer(copy.path);
          }}
        >
          Show
        </button>
      )}
      <button type="button" className="library-button" onClick={onKeep}>
        Keep this
      </button>
    </div>
  );
}
