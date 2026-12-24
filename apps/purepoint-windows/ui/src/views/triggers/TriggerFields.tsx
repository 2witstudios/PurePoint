// What a trigger does and how often: the fields the chat's Triggers popover and the
// Agents & skills page share. The form and its rules are pure in model/agentChatTriggers.ts.
import { useId } from 'react';
import {
  type ActionKind,
  isLoop,
  MAX_LIMIT,
  type MessageForm,
  MIN_LIMIT,
  type PromptInfo,
  promptOptions,
  promptVariables,
  repeatChoices,
  repeatTitle,
  roundsText,
  TEXT_CHOICE,
  type TriggerForm,
  withKind,
} from '../../model/agentChatTriggers.ts';
import './triggers.css';

const KINDS: readonly { readonly kind: ActionKind; readonly title: string }[] = [
  { kind: 'send', title: 'Send a message' },
  { kind: 'run', title: 'Run a check' },
];

/** The saved prompt picker, and a field for each variable the chosen prompt has. */
function PromptFields({
  label,
  textTitle,
  form,
  prompts,
  onChange,
}: {
  label: string;
  textTitle: string;
  form: MessageForm;
  prompts: readonly PromptInfo[];
  onChange: (form: MessageForm) => void;
}) {
  return (
    <>
      <label className="trigger-field">
        <span>{label}</span>
        <select
          className="trigger-input"
          value={form.choice}
          onChange={(event) => {
            onChange({ ...form, choice: event.target.value });
          }}
        >
          {promptOptions(form, prompts, textTitle).map((option) => (
            <option key={option.value} value={option.value}>
              {option.title}
            </option>
          ))}
        </select>
      </label>
      {promptVariables(form, prompts).map((name) => (
        <label key={name} className="trigger-field">
          <span>{name}</span>
          <input
            className="trigger-input"
            value={form.variables[name] ?? ''}
            onChange={(event) => {
              onChange({ ...form, variables: { ...form.variables, [name]: event.target.value } });
            }}
          />
        </label>
      ))}
    </>
  );
}

export function TriggerFields({
  form,
  prompts,
  onChange,
}: {
  form: TriggerForm;
  prompts: readonly PromptInfo[];
  onChange: (form: TriggerForm) => void;
}) {
  const repeatName = useId();
  return (
    <div className="trigger-fields">
      <div className="trigger-kinds" role="group" aria-label="Action">
        {KINDS.map(({ kind, title }) => (
          <button
            key={kind}
            type="button"
            aria-pressed={form.kind === kind}
            onClick={() => {
              onChange(withKind(form, kind));
            }}
          >
            {title}
          </button>
        ))}
      </div>
      {form.kind === 'send' ? (
        <>
          <PromptFields
            label="Prompt"
            textTitle="Write a message"
            form={form.message}
            prompts={prompts}
            onChange={(message) => {
              onChange({ ...form, message });
            }}
          />
          {form.message.choice === TEXT_CHOICE && (
            <label className="trigger-field">
              <span>Message</span>
              <textarea
                className="trigger-input"
                rows={3}
                value={form.message.text}
                onChange={(event) => {
                  onChange({ ...form, message: { ...form.message, text: event.target.value } });
                }}
              />
              {form.event !== 'turn_finished' && <small>Details and links are added.</small>}
            </label>
          )}
        </>
      ) : (
        <>
          <label className="trigger-field">
            <span>Command</span>
            <input
              className="trigger-input trigger-command"
              spellCheck={false}
              value={form.command}
              onChange={(event) => {
                onChange({ ...form, command: event.target.value });
              }}
            />
          </label>
          <PromptFields
            label="If it fails, send"
            textTitle="The output"
            form={form.onFail}
            prompts={prompts}
            onChange={(onFail) => {
              onChange({ ...form, onFail });
            }}
          />
        </>
      )}
      <fieldset className="trigger-field">
        <legend>How often</legend>
        <div className="trigger-options">
          {repeatChoices(form).map((repeat) => (
            <label key={repeat} className="trigger-option">
              <input
                type="radio"
                name={repeatName}
                checked={form.repeat === repeat}
                onChange={() => {
                  onChange({ ...form, repeat });
                }}
              />
              <span>{repeatTitle(repeat)}</span>
              {isLoop(repeat) && <small aria-hidden="true">After each turn</small>}
            </label>
          ))}
        </div>
      </fieldset>
      {isLoop(form.repeat) && (
        <div className="trigger-limit">
          <span>Give up after</span>
          <button
            type="button"
            className="trigger-button"
            aria-label="Fewer rounds"
            aria-disabled={form.limit <= MIN_LIMIT}
            onClick={() => {
              onChange({ ...form, limit: Math.max(MIN_LIMIT, form.limit - 1) });
            }}
          >
            −
          </button>
          <output>{roundsText(form.limit)}</output>
          <button
            type="button"
            className="trigger-button"
            aria-label="More rounds"
            aria-disabled={form.limit >= MAX_LIMIT}
            onClick={() => {
              onChange({ ...form, limit: Math.min(MAX_LIMIT, form.limit + 1) });
            }}
          >
            +
          </button>
        </div>
      )}
    </div>
  );
}
