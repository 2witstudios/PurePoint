// New preset: a name, where it is kept, and its triggers in the order they run.
import { useState } from 'react';
import { useStore } from 'zustand';
import {
  eventGroups,
  eventTitle,
  newTriggerForm,
  triggerDraft,
  type TriggerForm,
} from '../../model/agentChatTriggers.ts';
import type { TriggerEvent } from '../../protocol';
import { agentsHubStateFor } from '../../state/agentsHubState.ts';
import type { PresetScope, TriggerPresetsState } from '../../state/triggerPresetsState.ts';
import { Icon } from '../../theme/Icon.tsx';
import {
  Field,
  ProjectPicker,
  Segmented,
  Select,
  Sheet,
  TextInput,
  useSheetProjectRoot,
} from '../agents/hubComponents.tsx';
import { useAppState } from '../shell/appContext.ts';
import { TriggerFields } from './TriggerFields.tsx';

const EVENTS = eventGroups(null).flatMap((group) => group.events);
const SCOPES: readonly PresetScope[] = ['global', 'local'];

interface Entry {
  readonly key: number;
  readonly form: TriggerForm;
}

export function PresetCreationSheet({ state }: { state: TriggerPresetsState }) {
  const app = useAppState();
  const allPrompts = useStore(agentsHubStateFor(app).store, (s) => s.prompts);
  const error = useStore(state.store, (s) => s.error);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [scope, setScope] = useState<PresetScope>('global');
  const [projectRoot, setProjectRoot] = useSheetProjectRoot(app);
  const [entries, setEntries] = useState<readonly Entry[]>([
    { key: 0, form: newTriggerForm('turn_finished') },
  ]);

  // A global preset can only name prompts every project has.
  const prompts = allPrompts.filter(
    (prompt) =>
      prompt.projectRoot === null || (scope === 'local' && prompt.projectRoot === projectRoot),
  );
  const drafts = entries.map(({ form }) => triggerDraft(form, prompts));
  const triggers = drafts.filter((draft) => draft !== null);
  const trimmedName = name.trim();

  const setForm = (key: number, form: TriggerForm) => {
    setEntries((all) => all.map((entry) => (entry.key === key ? { key, form } : entry)));
  };
  const create = () => {
    void state
      .save(app.libraryProjectRoots, {
        projectRoot: scope === 'local' ? projectRoot : (app.projects[0]?.projectRoot ?? ''),
        name: trimmedName,
        description: description.trim(),
        scope,
        triggers,
      })
      .then((saved) => {
        if (saved) state.setCreating(false);
      });
  };

  return (
    <Sheet
      title="New Preset"
      canSubmit={trimmedName !== '' && triggers.length === entries.length}
      onCancel={() => {
        state.setCreating(false);
      }}
      onSubmit={create}
      footerNote={
        error !== null && (
          <p className="trigger-error" role="alert">
            {error}
          </p>
        )
      }
    >
      <TextInput label="Name" value={name} onChange={setName} />
      <TextInput
        label="Description"
        placeholder="Description (optional)"
        value={description}
        onChange={setDescription}
      />
      <Field label="Scope">
        <Segmented
          label="Scope"
          value={scope}
          options={SCOPES}
          title={(option) => (option === 'global' ? 'Every project' : 'One project')}
          onChange={setScope}
        />
      </Field>
      {scope === 'local' && (
        <ProjectPicker projects={app.projects} value={projectRoot} onChange={setProjectRoot} />
      )}
      {entries.map(({ key, form }, index) => {
        const label = `Trigger ${String(index + 1)}`;
        return (
          <section key={key} className="trigger-preset-entry" aria-label={label}>
            <div className="hub-row-line">
              <strong>{label}</strong>
              <span className="hub-spacer" />
              {entries.length > 1 && (
                <button
                  type="button"
                  className="hub-icon-button hub-destructive"
                  aria-label={`Remove trigger ${String(index + 1)}`}
                  onClick={() => {
                    setEntries((all) => all.filter((entry) => entry.key !== key));
                  }}
                >
                  <Icon name="minus.circle" size={12} />
                </button>
              )}
            </div>
            {EVENTS.length > 1 && (
              <Select
                label={`When ${String(index + 1)}`}
                value={form.event}
                options={EVENTS.map((event) => ({ value: event, title: eventTitle(event) }))}
                onChange={(event) => {
                  setForm(key, newTriggerForm(event as TriggerEvent));
                }}
              />
            )}
            {EVENTS.length === 1 && <span>{eventTitle(form.event)}</span>}
            <TriggerFields
              form={form}
              prompts={prompts}
              onChange={(next) => {
                setForm(key, next);
              }}
            />
          </section>
        );
      })}
      <button
        type="button"
        className="hub-link-button"
        onClick={() => {
          setEntries((all) => [
            ...all,
            { key: (all.at(-1)?.key ?? 0) + 1, form: newTriggerForm('turn_finished') },
          ]);
        }}
      >
        <Icon name="plus.circle" size={12} />
        Add trigger
      </button>
    </Sheet>
  );
}
