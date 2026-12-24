// The header's Triggers chip and its popover (docs/product/triggers.md): the chat's triggers with a
// switch each, Add (events, then presets), and the editor. Below the compact header width the chip
// leaves the row and ⋯ opens the same popover. The rows and the form are pure in
// model/agentChatTriggers.ts; the daemon's answers come through state/chatTriggers.ts.
import { type ReactNode, type RefObject, useLayoutEffect, useRef, useState } from 'react';
import {
  eventGroups,
  followsPullRequest,
  eventTitle,
  newTriggerForm,
  triggerDraft,
  triggerForm,
  type TriggerForm,
  triggerRow,
  type TriggerRow,
  triggersLabel,
} from '../../model/agentChatTriggers.ts';
import type { TriggerPreset } from '../../protocol';
import type { ChatTriggers } from '../../state/chatTriggers.ts';
import { PresetTriggers } from '../triggers/PresetTriggers.tsx';
import { TriggerFields } from '../triggers/TriggerFields.tsx';
import { ChatIcon, ChatPopover, useNow } from './agentChatParts.tsx';

export interface TriggersProps {
  readonly triggers: ChatTriggers;
  /** Show the project's commit checks in Settings. */
  readonly openCommitChecks?: (() => void) | undefined;
  /** Show the trigger presets on the Agents & skills page. */
  readonly openPresets?: (() => void) | undefined;
  readonly announce: (text: string) => void;
}

type View =
  | { readonly kind: 'list' }
  | { readonly kind: 'add' }
  | { readonly kind: 'preset'; readonly preset: TriggerPreset }
  | { readonly kind: 'edit'; readonly id: string | null; readonly form: TriggerForm };

const ADD_BUTTON = '[data-focus="add"]';
const FIRST_CONTROL = 'button, input, select, textarea';
const rowButton = (id: string) => `[data-focus="row-${id}"]`;
const rowSwitch = (id: string) => `[data-focus="switch-${id}"]`;

/**
 * Move focus to a control once it is on screen, since the one that had it is leaving. The target is
 * state, so it commits with the view it belongs to and is never looked for in the one before.
 */
function useFocusMove() {
  const panel = useRef<HTMLDivElement>(null);
  const [target, setTarget] = useState<{ readonly selector: string } | null>(null);
  const reached = useRef(target);
  // In the same commit as the new view, so no key press lands while nothing has focus.
  useLayoutEffect(() => {
    if (target === reached.current || target === null) return;
    const control = panel.current?.querySelector<HTMLElement>(target.selector);
    if (control == null) return;
    reached.current = target;
    control.focus();
  });
  return {
    panel,
    focusNext: (selector: string) => {
      setTarget({ selector });
    },
  };
}

function Head({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <div className="trigger-head">
      <h2>{children}</h2>
      {action}
    </div>
  );
}

function Row({
  row,
  onOpen,
  onToggle,
}: {
  row: TriggerRow;
  onOpen: () => void;
  onToggle: () => void;
}) {
  return (
    <li className="trigger-row" data-on={row.on} data-paused={row.paused}>
      <button
        type="button"
        className="trigger-row-open"
        data-focus={`row-${row.id}`}
        onClick={onOpen}
      >
        <span>{row.title}</span>
        {row.status !== null && <small>{row.status}</small>}
      </button>
      {row.paused ? (
        <button
          type="button"
          className="trigger-button"
          aria-label={`Resume ${row.title}`}
          onClick={onToggle}
        >
          Resume
        </button>
      ) : (
        <button
          type="button"
          role="switch"
          className="trigger-switch"
          aria-checked={row.on}
          aria-label={row.title}
          data-focus={`switch-${row.id}`}
          onClick={onToggle}
        />
      )}
    </li>
  );
}

function TriggersPanel({
  triggers: state,
  openCommitChecks,
  openPresets,
  announce,
  close,
}: TriggersProps & { close: () => void }) {
  const { triggers, pullRequest, prompts, presets, error, busy, change } = state;
  const now = useNow(true);
  const [view, setView] = useState<View>({ kind: 'list' });
  const { panel, focusNext } = useFocusMove();

  const show = (next: View, focus: string = FIRST_CONTROL) => {
    state.dismissError();
    focusNext(focus);
    setView(next);
  };
  /** Send a change, then show the list with focus on `focus`. */
  const apply = async (
    request: Parameters<typeof change>[0],
    announcement: string,
    focus: string,
  ) => {
    if (busy || !(await change(request))) return;
    announce(announcement);
    show({ kind: 'list' }, focus);
  };

  let content: ReactNode;
  switch (view.kind) {
    case 'list':
      content = (
        <>
          <Head
            action={
              <button
                type="button"
                className="trigger-button trigger-primary"
                data-focus="add"
                onClick={() => {
                  show({ kind: 'add' });
                }}
              >
                Add
              </button>
            }
          >
            Triggers
            {pullRequest !== null && <small>{`PR #${String(pullRequest.number)}`}</small>}
          </Head>
          {triggers?.length === 0 && (
            <div className="trigger-empty">
              <strong>No triggers yet</strong>
              <span>Wake this chat when checks fail or a review arrives.</span>
            </div>
          )}
          {triggers !== null && triggers.length > 0 && (
            <ul className="trigger-list" aria-label="Triggers">
              {triggers.map((trigger) => {
                const row = triggerRow(trigger, now);
                return (
                  <Row
                    key={row.id}
                    row={row}
                    onOpen={() => {
                      show({ kind: 'edit', id: row.id, form: triggerForm(trigger) });
                    }}
                    onToggle={() => {
                      if (busy) return;
                      void change({
                        type: 'agent_trigger_set',
                        trigger_id: row.id,
                        state: row.paused ? 'resume' : row.on ? 'off' : 'on',
                      }).then((changed) => {
                        if (changed && row.paused) focusNext(rowSwitch(row.id));
                      });
                    }}
                  />
                );
              })}
            </ul>
          )}
          {openCommitChecks !== undefined && (
            <div className="trigger-commit-checks">
              <span>Commit checks</span>
              <button
                type="button"
                className="trigger-link"
                aria-label="Commit checks in Settings"
                onClick={() => {
                  close();
                  openCommitChecks();
                }}
              >
                Settings
              </button>
            </div>
          )}
        </>
      );
      break;
    case 'add':
      content = (
        <>
          <Head
            action={
              <button
                type="button"
                className="trigger-button"
                onClick={() => {
                  show({ kind: 'list' }, ADD_BUTTON);
                }}
              >
                Cancel
              </button>
            }
          >
            Wake this chat when…
          </Head>
          {eventGroups(pullRequest?.number ?? null).map((group) => (
            <section key={group.title} className="trigger-group" aria-label={group.title}>
              <h3>{group.title}</h3>
              <div className="trigger-options">
                {group.events.includes('review') && !followsPullRequest(triggers ?? []) && (
                  <button
                    type="button"
                    className="trigger-option"
                    onClick={() => {
                      void apply(
                        { type: 'agent_pr_subscribe' },
                        'Subscribed to PR events',
                        ADD_BUTTON,
                      );
                    }}
                  >
                    Subscribe to PR events
                  </button>
                )}
                {group.events.map((event) => (
                  <button
                    key={event}
                    type="button"
                    className="trigger-option"
                    onClick={() => {
                      show({ kind: 'edit', id: null, form: newTriggerForm(event) });
                    }}
                  >
                    {eventTitle(event)}
                  </button>
                ))}
              </div>
            </section>
          ))}
          {(presets.length > 0 || openPresets !== undefined) && (
            <section className="trigger-group" aria-label="Presets">
              <h3>Presets</h3>
              <div className="trigger-options">
                {presets.map((preset) => (
                  <button
                    key={`${preset.scope}:${preset.name}`}
                    type="button"
                    className="trigger-option"
                    disabled={preset.error != null}
                    title={preset.error ?? undefined}
                    onClick={() => {
                      show({ kind: 'preset', preset });
                    }}
                  >
                    <span>{preset.name}</span>
                    {preset.error != null && <small>Invalid</small>}
                  </button>
                ))}
              </div>
              {openPresets !== undefined && (
                <button
                  type="button"
                  className="trigger-link"
                  onClick={() => {
                    close();
                    openPresets();
                  }}
                >
                  Manage presets
                </button>
              )}
            </section>
          )}
        </>
      );
      break;
    case 'preset': {
      const { preset } = view;
      content = (
        <>
          <Head>{preset.name}</Head>
          {preset.description !== '' && <p className="trigger-about">{preset.description}</p>}
          <PresetTriggers preset={preset} />
          <div className="trigger-actions">
            <button
              type="button"
              className="trigger-button"
              onClick={() => {
                show({ kind: 'add' });
              }}
            >
              Cancel
            </button>
            <button
              type="button"
              className="trigger-button trigger-primary"
              onClick={() => {
                void apply(
                  { type: 'agent_trigger_add_preset', name: preset.name },
                  `Added ${preset.name}`,
                  ADD_BUTTON,
                );
              }}
            >
              Add
            </button>
          </div>
        </>
      );
      break;
    }
    case 'edit': {
      const { id, form } = view;
      const title = eventTitle(form.event);
      const draft = triggerDraft(form, prompts);
      content = (
        <form
          className="trigger-panel"
          onSubmit={(event) => {
            event.preventDefault();
            if (draft === null) return;
            if (id === null) {
              void apply(
                { type: 'agent_trigger_add', triggers: [draft] },
                `Added ${title}`,
                ADD_BUTTON,
              );
            } else {
              void apply(
                { type: 'agent_trigger_update', trigger_id: id, trigger: draft },
                `Saved ${title}`,
                rowButton(id),
              );
            }
          }}
        >
          <div className="trigger-when">
            <span>When</span>
            <h2>{title}</h2>
          </div>
          <TriggerFields
            form={form}
            prompts={prompts}
            onChange={(next) => {
              setView({ ...view, form: next });
            }}
          />
          <div className="trigger-actions">
            {id !== null && (
              <button
                type="button"
                className="trigger-link trigger-remove"
                onClick={() => {
                  void apply(
                    { type: 'agent_trigger_remove', trigger_id: id },
                    `Removed ${title}`,
                    ADD_BUTTON,
                  );
                }}
              >
                Remove
              </button>
            )}
            <button
              type="button"
              className="trigger-button"
              onClick={() => {
                if (id === null) show({ kind: 'add' });
                else show({ kind: 'list' }, rowButton(id));
              }}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="trigger-button trigger-primary"
              disabled={draft === null}
            >
              {id === null ? 'Add trigger' : 'Save'}
            </button>
          </div>
        </form>
      );
      break;
    }
  }

  return (
    <div className="trigger-panel" ref={panel}>
      {content}
      {error !== null && (
        <p className="trigger-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** "Triggers 2" ("2" when `short`) with an amber dot when one is paused, opening the popover. */
export function AgentChatTriggers({
  chip,
  short,
  returnFocus,
  ...props
}: TriggersProps & {
  /** Whether the row has room for the chip; the popover opens either way. */
  chip: boolean;
  short: boolean;
  /** What opened the popover from outside the chip (⋯), to give focus back to. */
  returnFocus: RefObject<HTMLElement | null>;
}) {
  const { counts, open, setOpen } = props.triggers;
  const button = useRef<HTMLButtonElement>(null);
  const count = counts.on === 0 ? null : String(counts.on);
  return (
    <span className="agent-chat-triggers-anchor">
      {chip && (
        <button
          ref={button}
          type="button"
          className="agent-chat-context agent-chat-triggers-chip"
          aria-label={triggersLabel(counts)}
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={() => {
            setOpen(!open);
          }}
          onKeyDown={(event) => {
            if (event.key !== 'ArrowDown' || open) return;
            event.preventDefault();
            setOpen(true);
          }}
        >
          <ChatIcon name="bolt" size={13} />
          <span aria-hidden="true">
            {short ? count : ['Triggers', count].filter((part) => part !== null).join(' ')}
          </span>
          {counts.paused > 0 && <span className="agent-chat-dot" data-tone="warning" />}
        </button>
      )}
      {open && (
        <ChatPopover
          label="Triggers"
          className="agent-chat-triggers"
          testId="agent-chat-triggers"
          onClose={(focus) => {
            setOpen(false);
            if (focus) (button.current ?? returnFocus.current)?.focus();
          }}
        >
          <TriggersPanel
            {...props}
            close={() => {
              setOpen(false);
            }}
          />
        </ChatPopover>
      )}
    </span>
  );
}
