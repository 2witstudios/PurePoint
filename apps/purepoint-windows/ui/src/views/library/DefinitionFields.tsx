// The fields of a saved prompt, an agent, a swarm and a trigger preset on the Agents & skills page.
// They change the item's session; its text is the editor's.
import { useId, useMemo, useState } from 'react';
import { useStore } from 'zustand';
import {
  eventGroups,
  eventTitle,
  newTriggerForm,
  triggerDraft,
  type TriggerForm,
} from '../../model/agentChatTriggers.ts';
import {
  AgentTypes,
  newPresetTrigger,
  nextRowKey,
  parseTags,
  promptNamed,
  promptsFor,
  promptTextVariables,
  type AgentDefinition,
  type PresetDefinition,
  type SavedPrompt,
  type SwarmDefinition,
  type SwarmRosterItem,
} from '../../model/library.ts';
import { FULL_ROLE } from '../../model/roles.ts';
import type { TriggerEvent } from '../../protocol';
import { agentConfigStateFor } from '../../state/agentConfigState.ts';
import type { AppState } from '../../state/appState.ts';
import type { DefinitionSession } from '../../state/definitionSession.ts';
import { NO_PROJECT } from '../../state/definitionsState.ts';
import type { LibraryState } from '../../state/libraryState.ts';
import type { SfSymbolName } from '../../theme/icons.ts';
import { Icon } from '../../theme/Icon.tsx';
import { useRoles } from '../palette/PaletteRole.tsx';
import { TriggerFields } from '../triggers/TriggerFields.tsx';
import { Checkbox, NumberInput, Select, TextInput } from './libraryControls.tsx';

interface FieldsProps {
  app: AppState;
  library: LibraryState;
  session: DefinitionSession;
}

const EVENTS = eventGroups(null).flatMap((group) => group.events);
/** The Prompt choice for a prompt of the agent's own; a saved prompt has a name. */
const ITS_OWN = '';

/** The agent types to choose from, with the one in use when it is no longer among them. */
const typeOptions = (types: readonly string[], used: string) =>
  [...new Set([...types, used])].map((type) => ({
    value: type,
    title: type === '' ? 'Any' : type,
  }));

const useAddedAgents = (app: AppState) =>
  useStore(agentConfigStateFor(app).store, (s) => s.addedAgents);

function CommandInput({
  command,
  session,
}: {
  command: string | null;
  session: DefinitionSession;
}) {
  return (
    <TextInput
      label="Command"
      placeholder="npm run dev"
      value={command ?? ''}
      onChange={(value) => {
        session.edit({ command: value.trim() === '' ? null : value });
      }}
    />
  );
}

export function PromptFields({ app, session, prompt }: FieldsProps & { prompt: SavedPrompt }) {
  const added = useAddedAgents(app);
  const text = useStore(session.editor.store, (s) => s.currentFile?.content ?? '');
  const variables = promptTextVariables(text);
  return (
    <>
      <div className="library-wide">
        <TextInput
          label="Description"
          value={prompt.description}
          onChange={(description) => {
            session.edit({ description });
          }}
        />
      </div>
      <Select
        label="Agent"
        value={prompt.agent}
        options={typeOptions(AgentTypes.withAny(added), prompt.agent)}
        onChange={(agent) => {
          session.edit({ agent });
        }}
      />
      {prompt.agent === 'terminal' && <CommandInput command={prompt.command} session={session} />}
      {variables.length > 0 && (
        <div className="library-field">
          <span>Variables</span>
          <span className="library-variables">{variables.join(', ')}</span>
        </div>
      )}
    </>
  );
}

/** Tags as they are typed: the comma just typed is not lost to the list it makes. */
function TagsInput({
  tags,
  onChange,
}: {
  tags: readonly string[];
  onChange: (tags: string[]) => void;
}) {
  const [text, setText] = useState('');
  const isTyped = parseTags(text).join('\n') === tags.join('\n');
  return (
    <TextInput
      label="Tags"
      placeholder="review, tests"
      value={isTyped ? text : tags.join(', ')}
      onChange={(value) => {
        setText(value);
        onChange(parseTags(value));
      }}
    />
  );
}

export function AgentFields({
  app,
  library,
  session,
  agent,
}: FieldsProps & { agent: AgentDefinition }) {
  const added = useAddedAgents(app);
  const prompts = useStore(library.definitions.store, (s) => s.items.prompt);
  const { template, projectRoot } = agent;
  const isMissing = template !== null && promptNamed(prompts, template, projectRoot) === null;
  const activeRoot = useStore(app.store, () => app.activeLocalProjectRoot);
  // One listed before a project was open starts in the active one, so it takes that one's roles.
  const root = agent.root === NO_PROJECT ? activeRoot : agent.root;
  const project = app.projects.find((candidate) => candidate.projectRoot === root) ?? null;
  const source = useMemo(
    () => (project === null ? null : app.rolesAt(project, null)),
    [app, project],
  );
  const { roles } = useRoles(source);
  const role = agent.role ?? FULL_ROLE;
  const roleNames = [...new Set([FULL_ROLE, ...(roles ?? []).map(({ name }) => name), role])];
  return (
    <>
      <Select
        label="Agent type"
        value={agent.agentType}
        options={typeOptions(AgentTypes.all(added), agent.agentType)}
        onChange={(agentType) => {
          session.edit({ agentType });
        }}
      />
      <TagsInput
        tags={agent.tags}
        onChange={(tags) => {
          session.edit({ tags });
        }}
      />
      {agent.agentType === 'terminal' ? (
        <CommandInput command={agent.command} session={session} />
      ) : (
        <Select
          label="Prompt"
          value={template ?? ITS_OWN}
          options={[
            { value: ITS_OWN, title: 'Its own' },
            ...promptsFor(prompts, projectRoot).map(({ name }) => ({ value: name, title: name })),
            ...(isMissing ? [{ value: template, title: `${template} (missing)` }] : []),
          ]}
          onChange={(name) => {
            session.edit({ template: name === ITS_OWN ? null : name });
          }}
        />
      )}
      {((agent.agentType !== 'terminal' && (agent.command ?? '') === '') ||
        agent.role !== null) && (
        <Select
          label="Role"
          value={role}
          options={roleNames.map((name) => ({
            value: name,
            title: name === FULL_ROLE ? 'Full' : name,
          }))}
          onChange={(name) => {
            session.edit({ role: name === FULL_ROLE ? null : name });
          }}
        />
      )}
      <Checkbox
        label="Available in command dialog"
        checked={agent.availableInCommandDialog}
        onChange={(availableInCommandDialog) => {
          session.edit({ availableInCommandDialog });
        }}
      />
    </>
  );
}

export function SwarmFields({ library, session, swarm }: FieldsProps & { swarm: SwarmDefinition }) {
  const agents = useStore(library.definitions.store, (s) => s.items.agent);
  const agentNames = useId();
  const { roster } = swarm;
  const update = (key: number, change: Partial<SwarmRosterItem>) => {
    session.edit({
      roster: roster.map((entry) => (entry.key === key ? { ...entry, ...change } : entry)),
    });
  };
  return (
    <>
      <div className="library-fields">
        <NumberInput
          label="Worktrees"
          value={swarm.worktreeCount}
          onChange={(worktreeCount) => {
            session.edit({ worktreeCount });
          }}
        />
        <TextInput
          label="Worktree template"
          value={swarm.worktreeTemplate}
          onChange={(worktreeTemplate) => {
            session.edit({ worktreeTemplate });
          }}
        />
        <Checkbox
          label="Include terminal"
          checked={swarm.includeTerminal}
          onChange={(includeTerminal) => {
            session.edit({ includeTerminal });
          }}
        />
      </div>
      <section className="library-rows" aria-label="Roster">
        <h3>Roster</h3>
        <datalist id={agentNames}>
          {[...new Set(agents.map(({ name }) => name))].map((name) => (
            <option key={name} value={name} />
          ))}
        </datalist>
        {roster.map((entry, index) => (
          <div
            key={entry.key}
            className="library-roster-row"
            role="group"
            aria-label={`Agent ${String(index + 1)}`}
          >
            <TextInput
              label="Agent"
              value={entry.agentDef}
              list={agentNames}
              onChange={(agentDef) => {
                update(entry.key, { agentDef });
              }}
            />
            <TextInput
              label="Role"
              value={entry.role}
              onChange={(role) => {
                update(entry.key, { role });
              }}
            />
            <NumberInput
              label="Quantity"
              value={entry.quantity}
              onChange={(quantity) => {
                update(entry.key, { quantity });
              }}
            />
            <button
              type="button"
              className="library-icon-button"
              aria-label={`Remove agent ${String(index + 1)}`}
              title={`Remove agent ${String(index + 1)}`}
              onClick={() => {
                session.edit({ roster: roster.filter(({ key }) => key !== entry.key) });
              }}
            >
              <Icon name="minus.circle" size={14} />
            </button>
          </div>
        ))}
        <button
          type="button"
          className="library-button"
          onClick={() => {
            const entry = { key: nextRowKey(), agentDef: '', role: '', quantity: 1 };
            session.edit({ roster: [...roster, entry] });
          }}
        >
          Add agent
        </button>
      </section>
    </>
  );
}

export function PresetFields({
  library,
  session,
  preset,
}: FieldsProps & { preset: PresetDefinition }) {
  const saved = useStore(library.definitions.store, (s) => s.items.prompt);
  // A preset of every project can only name prompts every project has.
  const prompts = promptsFor(saved, preset.projectRoot);
  const { triggers } = preset;
  const setForm = (key: number, form: TriggerForm) => {
    session.edit({
      triggers: triggers.map((trigger) =>
        trigger.key === key ? { key, form, draft: triggerDraft(form, prompts) } : trigger,
      ),
    });
  };
  /** Swap a trigger with the one before or after it: they run in order. */
  const move = (index: number, by: -1 | 1) => {
    const moved = triggers.toSpliced(index, 1);
    const trigger = triggers[index];
    if (trigger !== undefined) session.edit({ triggers: moved.toSpliced(index + by, 0, trigger) });
  };
  return (
    <>
      <div className="library-fields">
        <div className="library-wide">
          <TextInput
            label="Description"
            value={preset.description}
            onChange={(description) => {
              session.edit({ description });
            }}
          />
        </div>
      </div>
      <div className="library-rows">
        {triggers.map(({ key, form }, index) => {
          const label = `Trigger ${String(index + 1)}`;
          return (
            <section key={key} className="library-trigger" aria-label={label}>
              <div className="library-trigger-title">
                <h3>{label}</h3>
                {triggers.length > 1 && (
                  <div>
                    <TriggerButton
                      label={`Move trigger ${String(index + 1)} up`}
                      icon="arrow.up"
                      disabled={index === 0}
                      onClick={() => {
                        move(index, -1);
                      }}
                    />
                    <TriggerButton
                      label={`Move trigger ${String(index + 1)} down`}
                      icon="arrow.down"
                      disabled={index === triggers.length - 1}
                      onClick={() => {
                        move(index, 1);
                      }}
                    />
                    <TriggerButton
                      label={`Remove trigger ${String(index + 1)}`}
                      icon="minus.circle"
                      onClick={() => {
                        session.edit({ triggers: triggers.filter((other) => other.key !== key) });
                      }}
                    />
                  </div>
                )}
              </div>
              <Select
                label="When"
                value={form.event}
                options={EVENTS.map((event) => ({ value: event, title: eventTitle(event) }))}
                onChange={(event) => {
                  setForm(key, newTriggerForm(event as TriggerEvent));
                }}
              />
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
          className="library-button"
          onClick={() => {
            session.edit({ triggers: [...triggers, newPresetTrigger()] });
          }}
        >
          Add trigger
        </button>
      </div>
    </>
  );
}

function TriggerButton({
  label,
  icon,
  disabled = false,
  onClick,
}: {
  label: string;
  icon: SfSymbolName;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="library-icon-button"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon name={icon} size={14} />
    </button>
  );
}
