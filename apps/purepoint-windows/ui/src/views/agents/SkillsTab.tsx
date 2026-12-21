// Port of apps/purepoint-macos/purepoint-macos/Views/Agents/SkillsTabView.swift (WIN-8.7).
//
// The Agents hub's Skills tab: every skill an agent gets, whatever its harness, grouped
// PurePoint / Yours / each project, beside the selected skill open in the file editor.
// PurePoint's built-ins open read-only; "Duplicate to edit" makes the person's own copy.
import { useState } from 'react';
import { useStore } from 'zustand';
import type { SkillConflict, SkillCopy, SkillInfo } from '../../protocol';
import { projectNameOf } from '../../model/agentsHubModels.ts';
import { pickFolder } from '../../services/dialog.ts';
import { localFileHost, type FileHost } from '../../services/fileHost.ts';
import { revealInExplorer } from '../../services/opener.ts';
import {
  duplicateSkillName,
  selectedSkillOf,
  showsFirstRunOf,
  skillGroups,
  skillReach,
  skillSourceTitle,
  type SkillGroup,
  type SkillsState,
} from '../../state/skillsState.ts';
import { Icon } from '../../theme/Icon.tsx';
import { FilePaneView } from '../filePane/FilePaneView.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';
import { Field, Select, Sheet, TextInput } from './hubComponents.tsx';

export function SkillsTab({
  state,
  projectRoots,
  host = localFileHost,
}: {
  state: SkillsState;
  projectRoots: readonly string[];
  /** Where skill files are read and saved: this PC (the daemon keeps skills locally). */
  host?: FileHost;
}) {
  const skills = useStore(state.store, (s) => s.skills);
  const conflicts = useStore(state.store, (s) => s.conflicts);
  const selectedId = useStore(state.store, (s) => s.selectedSkillId);
  const selected = useStore(state.store, selectedSkillOf);
  const showsFirstRun = useStore(state.store, showsFirstRunOf);
  const hasLoaded = useStore(state.store, (s) => s.hasLoaded);
  const loadFailed = useStore(state.store, (s) => s.loadFailed);
  const error = useStore(state.store, (s) => s.error);
  const notice = useStore(state.store, (s) => s.notice);
  const showingCreate = useStore(state.store, (s) => s.showingCreate);
  const duplicating = useStore(state.store, (s) => s.duplicating);
  const showingConflicts = useStore(state.store, (s) => s.showingConflicts);
  const [deleting, setDeleting] = useState<SkillInfo | null>(null);

  const chooseImportFolder = () => {
    void (async () => {
      const path = await pickFolder({
        title: "Choose a skill's folder, or a folder of skills (such as .claude\\skills)",
      });
      if (path !== null) await state.importSkills(path, null, projectRoots);
    })();
  };

  return (
    <div className="hub-master-detail" data-testid="skills-tab">
      <div className="hub-list" aria-label="Skills">
        <div className="hub-list-header">
          <span className="hub-list-title">Skills</span>
          <button
            type="button"
            className="hub-icon-button"
            aria-label="New skill"
            title="New skill"
            onClick={() => {
              state.setShowingCreate(true);
            }}
          >
            <Icon name="plus" size={14} />
          </button>
        </div>
        {conflicts.length > 0 && (
          <div className="skills-conflict-banner" role="status">
            <Icon name="exclamationmark.triangle.fill" size={13} className="skills-warn" />
            <span>
              {conflicts.length === 1
                ? '1 skill had different copies'
                : `${String(conflicts.length)} skills had different copies`}
            </span>
            <button
              type="button"
              className="hub-button"
              onClick={() => {
                state.setShowingConflicts(true);
              }}
            >
              Choose
            </button>
          </div>
        )}
        {notice !== null && (
          <Banner
            text={notice}
            onDismiss={() => {
              state.dismissNotice();
            }}
          />
        )}
        {error !== null && !showingCreate && duplicating === null && (
          <Banner
            text={error}
            isError
            onDismiss={() => {
              state.dismissError();
            }}
          />
        )}
        <QuietScroll className="hub-list-items-host" axis="y">
          <div className="skills-list">
            {!hasLoaded && (
              <div className="skills-none" data-testid="skills-loading">
                Loading...
              </div>
            )}
            {hasLoaded &&
              skillGroups(skills).map((group) => (
                <div key={group.id} className="skills-group">
                  <GroupHeader group={group} />
                  {group.kind === 'user' && showsFirstRun ? (
                    <EmptyState
                      onWrite={() => {
                        state.setShowingCreate(true);
                      }}
                      onImport={chooseImportFolder}
                    />
                  ) : (
                    group.skills.length === 0 &&
                    !loadFailed && <div className="skills-none">None yet</div>
                  )}
                  <ul className="skills-rows" role="listbox" aria-label={group.title}>
                    {group.skills.map((skill) => {
                      const isSelected = skill.dir === selectedId;
                      return (
                        <li key={skill.dir} role="presentation">
                          <button
                            type="button"
                            role="option"
                            aria-selected={isSelected}
                            className={isSelected ? 'skills-row skills-row-selected' : 'skills-row'}
                            data-testid="skill-row"
                            data-name={skill.name}
                            onClick={() => {
                              state.select(skill.dir);
                            }}
                          >
                            <span className="skills-row-name">
                              {skill.name}
                              {skill.read_only && <span className="skills-builtin">built in</span>}
                            </span>
                            <span className="skills-row-description">
                              {skill.description === '' ? 'No description' : skill.description}
                            </span>
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              ))}
          </div>
        </QuietScroll>
      </div>
      <div className="hub-detail">
        {selected !== null ? (
          <SkillDetail
            key={selected.dir}
            state={state}
            skill={selected}
            host={host}
            onDuplicate={() => {
              state.setDuplicating(selected);
            }}
            onDelete={() => {
              setDeleting(selected);
            }}
          />
        ) : (
          <div className="hub-empty hub-empty-detail">
            {hasLoaded ? 'Select a skill' : 'Loading...'}
          </div>
        )}
      </div>
      {showingCreate && (
        <SkillFormSheet
          state={state}
          projectRoots={projectRoots}
          source={null}
          onDismiss={() => {
            state.setShowingCreate(false);
          }}
        />
      )}
      {duplicating !== null && (
        <SkillFormSheet
          state={state}
          projectRoots={projectRoots}
          source={duplicating}
          onDismiss={() => {
            state.setDuplicating(null);
          }}
        />
      )}
      {showingConflicts && (
        <SkillConflictsSheet
          state={state}
          conflicts={conflicts}
          projectRoots={projectRoots}
          onDismiss={() => {
            state.setShowingConflicts(false);
          }}
        />
      )}
      {deleting !== null && (
        <Sheet
          title={`Delete ${deleting.name}?`}
          canSubmit
          submitTitle="Delete"
          onCancel={() => {
            setDeleting(null);
          }}
          onSubmit={() => {
            const skill = deleting;
            setDeleting(null);
            void state.delete(skill, projectRoots);
          }}
        >
          <p className="skills-sheet-text">
            {deleting.scope === 'project'
              ? "Its folder is removed from the project's .agents/skills. Commit the change to share it."
              : 'Its folder is removed from ~/.agents/skills, and no agent gets it any more.'}
          </p>
        </Sheet>
      )}
    </div>
  );
}

function GroupHeader({ group }: { group: SkillGroup }) {
  return (
    <div className="skills-group-header">
      <span>{group.kind === 'project' ? `Project · ${group.title}` : group.title}</span>
      {group.kind === 'builtin' && <span className="skills-group-note">updates with the app</span>}
    </div>
  );
}

function Banner({
  text,
  isError = false,
  onDismiss,
}: {
  text: string;
  isError?: boolean;
  onDismiss: () => void;
}) {
  return (
    <div className={isError ? 'skills-banner skills-banner-error' : 'skills-banner'} role="status">
      <span>{text}</span>
      <button
        type="button"
        className="hub-icon-button"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={onDismiss}
      >
        <Icon name="xmark" size={12} />
      </button>
    </div>
  );
}

/** First run: the person has no skill of their own yet. */
function EmptyState({ onWrite, onImport }: { onWrite: () => void; onImport: () => void }) {
  return (
    <div className="skills-empty" data-testid="skills-empty">
      <strong>No skills yet</strong>
      <p>
        Skills teach agents how you work. Write one once and every agent can use it, whichever
        harness it runs in.
      </p>
      <button type="button" className="skills-suggestion" onClick={onWrite}>
        <b>Write a skill</b>
        <small>Start from a blank SKILL.md</small>
      </button>
      <button type="button" className="skills-suggestion" onClick={onImport}>
        <b>Bring in existing skills</b>
        <small>From Claude, Codex or OpenCode folders</small>
      </button>
    </div>
  );
}

function SkillDetail({
  state,
  skill,
  host,
  onDuplicate,
  onDelete,
}: {
  state: SkillsState;
  skill: SkillInfo;
  host: FileHost;
  onDuplicate: () => void;
  onDelete: () => void;
}) {
  return (
    <div className="skills-detail" data-testid="skill-detail">
      <div className="skills-detail-header">
        <div className="skills-detail-title">
          <h3>{skill.name}</h3>
          <span className="hub-spacer" />
          {skill.read_only ? (
            <button type="button" className="hub-button" onClick={onDuplicate}>
              Duplicate to edit
            </button>
          ) : (
            <>
              <button type="button" className="hub-button" onClick={onDuplicate}>
                Duplicate
              </button>
              <button type="button" className="hub-button hub-destructive" onClick={onDelete}>
                Delete
              </button>
            </>
          )}
        </div>
        {skill.description !== '' && (
          <p className="skills-detail-description">{skill.description}</p>
        )}
        <span className="skills-detail-reach">{skillReach(skill)}</span>
      </div>
      <FilePaneView
        rootPath={skill.dir}
        host={host}
        initialPath={skill.path}
        readOnly={skill.read_only}
        session={state.session(skill)}
        isFocused={false}
        onPathChange={() => {}}
      />
    </div>
  );
}

/** A new skill (`source` null) or a copy of `source`, for the person or one project. */
function SkillFormSheet({
  state,
  projectRoots,
  source,
  onDismiss,
}: {
  state: SkillsState;
  projectRoots: readonly string[];
  source: SkillInfo | null;
  onDismiss: () => void;
}) {
  const skills = useStore(state.store, (s) => s.skills);
  const error = useStore(state.store, (s) => s.error);
  const [name, setName] = useState(() =>
    source === null ? '' : duplicateSkillName(source.name, new Set(skills.map((s) => s.name))),
  );
  const [description, setDescription] = useState('');
  /** Empty for the person's own skills. */
  const [projectRoot, setProjectRoot] = useState(source?.project_root ?? '');
  const [saving, setSaving] = useState(false);
  const trimmedName = name.trim();

  const save = () => {
    setSaving(true);
    const root = projectRoot === '' ? null : projectRoot;
    void (async () => {
      const saved =
        source === null
          ? await state.create(trimmedName, description, root, projectRoots)
          : await state.duplicate(source, trimmedName, root, projectRoots);
      setSaving(false);
      if (saved) onDismiss();
    })();
  };

  return (
    <Sheet
      title={source === null ? 'New Skill' : `Duplicate ${source.name}`}
      canSubmit={trimmedName !== '' && !saving}
      submitTitle={source === null ? 'Create' : 'Duplicate'}
      onCancel={onDismiss}
      onSubmit={save}
      footerNote={error !== null ? <p className="skills-sheet-error">{error}</p> : undefined}
    >
      <TextInput label="Name" value={name} onChange={setName} />
      {source === null && (
        <TextInput
          label="Description"
          placeholder="When an agent should use it"
          value={description}
          onChange={setDescription}
        />
      )}
      <Field label="For">
        <Select
          label="For"
          value={projectRoot}
          options={[
            { value: '', title: 'Every agent (yours)' },
            ...projectRoots.map((root) => ({
              value: root,
              title: `Agents in ${projectNameOf(root)}`,
            })),
          ]}
          onChange={setProjectRoot}
        />
      </Field>
      <p className="skills-sheet-text">Lowercase letters, digits and hyphens, like review-pr.</p>
    </Sheet>
  );
}

/**
 * The skills the merge of the harness folders found in differing copies: agents use the newest
 * for now; the person keeps one and the others are deleted.
 */
function SkillConflictsSheet({
  state,
  conflicts,
  projectRoots,
  onDismiss,
}: {
  state: SkillsState;
  conflicts: readonly SkillConflict[];
  projectRoots: readonly string[];
  onDismiss: () => void;
}) {
  const error = useStore(state.store, (s) => s.error);
  /** The choice waiting for its confirmation: keeping one copy deletes the others. */
  const [confirming, setConfirming] = useState<{
    conflict: SkillConflict;
    source: string;
    title: string;
  } | null>(null);
  const keep = (conflict: SkillConflict, source: string, title: string) => {
    if (copiesDeletedBy(conflict, source).length === 0) {
      void state.resolve(conflict, source, projectRoots);
      return;
    }
    setConfirming({ conflict, source, title });
  };
  return (
    <Sheet
      title="Choose which copy to keep"
      canSubmit
      submitTitle="Done"
      onCancel={onDismiss}
      onSubmit={onDismiss}
      footerNote={error !== null ? <p className="skills-sheet-error">{error}</p> : undefined}
    >
      <p className="skills-sheet-text">
        These skills had different copies in Claude&apos;s, Codex&apos;s or the shared skills
        folder. Agents use the newest copy for now. Keep one and the others are deleted.
      </p>
      {conflicts.map((conflict) => (
        <div key={conflict.id} className="skills-conflict" data-testid="skill-conflict">
          <div className="skills-conflict-name">
            <strong>{conflict.name}</strong>
            {conflict.project_root !== undefined && (
              <span> in {projectNameOf(conflict.project_root)}</span>
            )}
          </div>
          {conflict.builtin && (
            <p className="skills-sheet-text">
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
                keep(conflict, copy.source, copyTitle(conflict, copy.source));
              }}
            />
          ))}
          {conflict.builtin && (
            <CopyOption
              title={skillSourceTitle('purepoint')}
              copy={null}
              onKeep={() => {
                keep(conflict, 'purepoint', skillSourceTitle('purepoint'));
              }}
            />
          )}
          {confirming?.conflict.id === conflict.id && (
            <div className="skills-confirm" role="alertdialog" aria-label="Confirm keep">
              <p className="skills-sheet-text">
                Keep {confirming.title.toLowerCase()}? This deletes{' '}
                {copiesDeletedBy(conflict, confirming.source)
                  .map(
                    (copy) =>
                      `${copyTitle(conflict, copy.source).toLowerCase()} (${copy.found_at ?? copy.path})`,
                  )
                  .join(' and ')}
                . It cannot be undone.
              </p>
              <div className="skills-confirm-buttons">
                <button
                  type="button"
                  className="hub-button"
                  onClick={() => {
                    setConfirming(null);
                  }}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="hub-button hub-destructive"
                  onClick={() => {
                    const { source } = confirming;
                    setConfirming(null);
                    void state.resolve(conflict, source, projectRoots);
                  }}
                >
                  {copiesDeletedBy(conflict, confirming.source).length === 1
                    ? 'Delete the other copy'
                    : 'Delete the other copies'}
                </button>
              </div>
            </div>
          )}
        </div>
      ))}
    </Sheet>
  );
}

/** What the prompt calls a conflict's copy. */
function copyTitle(conflict: SkillConflict, source: string): string {
  return conflict.builtin && source === 'current' ? 'Your skill' : skillSourceTitle(source);
}

/** The copies keeping `source` deletes: every other copy (PurePoint's is never a file to delete). */
export function copiesDeletedBy(conflict: SkillConflict, source: string): SkillCopy[] {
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
    <div className="skills-copy">
      <div className="skills-copy-text">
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
          className="hub-button"
          onClick={() => {
            revealInExplorer(copy.path);
          }}
        >
          Show
        </button>
      )}
      <button type="button" className="hub-button" onClick={onKeep}>
        Keep this
      </button>
    </div>
  );
}
