// Settings › Computer use, "Add a rule…" (HAND-5.11): a rule of the person's own, for every agent.
// Swift's counterpart is `AddComputerRuleSheet` in SettingsComputerUseView.swift.
import { useState } from 'react';
import { newRule, type NewRule, programName, RULE_STEPS } from '../../model/computerUse.ts';
import type { ComputerRule, ComputerStep } from '../../protocol';
import { describeRequestError } from '../../services/daemonConnection.ts';
import { pickProgram } from '../../services/dialog.ts';
import { Dialog, DialogButtons } from './settingsParts.tsx';

const PLACES: readonly (readonly [NewRule['place'], string])[] = [
  ['anywhere', 'Everywhere'],
  ['app', 'One app'],
  ['site', 'One website'],
];
const ANSWERS: readonly (readonly [NewRule['answer'], string])[] = [
  ['ask', 'Ask first'],
  ['never', 'Never'],
];
/** A `select` has no null. */
const AT_ALL = 'use';

function Choice<Value extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: Value;
  options: readonly (readonly [Value, string])[];
  onChange: (value: Value) => void;
}) {
  return (
    <label className="computer-use-field">
      <span>{label}</span>
      <select
        className="settings-select"
        value={value}
        onChange={(event) => {
          const chosen = options.find(([it]) => it === event.target.value);
          if (chosen !== undefined) onChange(chosen[0]);
        }}
      >
        {options.map(([it, words]) => (
          <option key={it} value={it}>
            {words}
          </option>
        ))}
      </select>
    </label>
  );
}

export function AddComputerRule({
  add,
  onClose,
}: {
  /** Rejects with why it couldn't be added. */
  add: (rule: ComputerRule) => Promise<void>;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState<NewRule>({
    answer: 'ask',
    what: 'send',
    place: 'anywhere',
    app: '',
    site: '',
  });
  const [failure, setFailure] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const rule = newRule(draft);
  const change = (part: Partial<NewRule>) => {
    setFailure(null);
    setDraft((before) => ({ ...before, ...part }));
  };
  const steps: (readonly [ComputerStep | typeof AT_ALL, string])[] = [...RULE_STEPS];
  if (draft.place === 'app') steps.unshift([AT_ALL, 'Use this app at all']);
  if (draft.place === 'site') steps.unshift([AT_ALL, 'Use this website at all']);
  const save = () => {
    if (rule === null || saving) return;
    setSaving(true);
    add(rule).then(onClose, (error: unknown) => {
      setFailure(describeRequestError(error));
      setSaving(false);
    });
  };
  return (
    <Dialog title="Add a rule for every agent" testId="computer-use-add-rule" onCancel={onClose}>
      <Choice
        label="Rule"
        value={draft.answer}
        options={ANSWERS}
        onChange={(answer) => {
          change({ answer });
        }}
      />
      <Choice
        label="Where"
        value={draft.place}
        options={PLACES}
        onChange={(place) => {
          // Everywhere, a rule needs something that is done.
          change({ place, what: place === 'anywhere' ? (draft.what ?? 'send') : draft.what });
        }}
      />
      {draft.place === 'app' && (
        <div className="computer-use-field">
          <span>App</span>
          <span title={draft.app}>{draft.app === '' ? 'None chosen' : programName(draft.app)}</span>
          <button
            type="button"
            className="settings-button"
            onClick={() => {
              pickProgram('Choose the app’s program').then(
                (app) => {
                  if (app !== null) change({ app });
                },
                (error: unknown) => {
                  setFailure(describeRequestError(error));
                },
              );
            }}
          >
            Choose…
          </button>
        </div>
      )}
      {draft.place === 'site' && (
        <label className="computer-use-field">
          <span>Website</span>
          <input
            type="text"
            value={draft.site}
            placeholder="github.com"
            spellCheck={false}
            onChange={(event) => {
              change({ site: event.target.value });
            }}
          />
        </label>
      )}
      <Choice
        label="What"
        value={draft.what ?? AT_ALL}
        options={steps}
        onChange={(what) => {
          change({ what: what === AT_ALL ? null : what });
        }}
      />
      {draft.place === 'app' && (
        <p className="settings-caption">
          An app from the Microsoft Store has no program to choose here. Answer “Never” when an
          agent asks to use it.
        </p>
      )}
      {failure !== null && (
        <p className="computer-use-failure" role="alert">
          {failure}
        </p>
      )}
      <DialogButtons
        confirm="Add Rule"
        disabled={rule === null}
        busy={saving}
        onConfirm={save}
        onCancel={onClose}
      />
    </Dialog>
  );
}
