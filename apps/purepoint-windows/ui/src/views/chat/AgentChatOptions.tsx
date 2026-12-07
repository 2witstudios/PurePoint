// The ⚙ Options chip and popover (CP01 D; docs/design/cli-parity-brief.md round 1): one labelled
// row per setting the agent reports beyond model, mode and effort. Up to four choices are
// segments (←/→ move and choose), more are a menu, a toggle is a switch. A setting's description
// (such as why fast mode is unavailable) shows under its row. Changes go out as
// `conversation_set_setting` and the row shows the choice until the agent reports otherwise.
import { type KeyboardEvent, useId, useRef, useState } from 'react';
import { settingAnnouncement, settingControl } from '../../model/agentChatControls.ts';
import type { SessionSetting } from '../../protocol';
import { ChatIcon, ChatPopover } from './agentChatParts.tsx';

export interface OptionsChipProps {
  readonly settings: readonly SessionSetting[];
  /** Send the change; resolves false when the agent refused it. */
  readonly onChange: (settingId: string, value: string) => Promise<boolean>;
  readonly announce: (text: string) => void;
}

interface Chosen {
  readonly value: string;
  /** What the agent reported when it was chosen: a newer report replaces the choice. */
  readonly basis: string | undefined;
}

function Segments({
  setting,
  value,
  choose,
}: {
  setting: SessionSetting;
  value: string | undefined;
  choose: (value: string) => void;
}) {
  const choices = setting.choices ?? [];
  const group = useRef<HTMLDivElement>(null);
  const checked = choices.findIndex((choice) => choice.id === value);
  const onKeyDown = (event: KeyboardEvent, index: number) => {
    const by =
      event.key === 'ArrowRight' || event.key === 'ArrowDown'
        ? 1
        : event.key === 'ArrowLeft' || event.key === 'ArrowUp'
          ? -1
          : 0;
    if (by === 0) return;
    event.preventDefault();
    const next = (index + by + choices.length) % choices.length;
    const choice = choices[next];
    if (choice === undefined) return;
    choose(choice.id);
    group.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };
  return (
    <div className="agent-chat-segments" role="radiogroup" aria-label={setting.label} ref={group}>
      {choices.map((choice, index) => {
        const on = choice.id === value;
        return (
          <button
            key={choice.id}
            type="button"
            role="radio"
            aria-checked={on}
            title={choice.description}
            tabIndex={on || (checked === -1 && index === 0) ? 0 : -1}
            onClick={() => {
              if (!on) choose(choice.id);
            }}
            onKeyDown={(event) => {
              onKeyDown(event, index);
            }}
          >
            {choice.label}
          </button>
        );
      })}
    </div>
  );
}

function OptionRow({
  setting,
  value,
  choose,
}: {
  setting: SessionSetting;
  value: string | undefined;
  choose: (value: string) => void;
}) {
  const id = useId();
  const control = settingControl(setting);
  const described = setting.description === undefined ? undefined : `${id}-description`;
  return (
    <div className="agent-chat-option" data-testid={`agent-chat-option-${setting.id}`}>
      <span className="agent-chat-option-label" id={`${id}-label`}>
        {setting.label}
      </span>
      <div className="agent-chat-option-control" aria-describedby={described}>
        {control.kind === 'segmented' && (
          <Segments setting={setting} value={value} choose={choose} />
        )}
        {control.kind === 'menu' && (
          <select
            className="agent-chat-option-select"
            aria-label={setting.label}
            value={value ?? ''}
            onChange={(event) => {
              choose(event.target.value);
            }}
          >
            {value === undefined && <option value="" disabled hidden />}
            {control.choices.map((choice) => (
              <option key={choice.id} value={choice.id}>
                {choice.label}
              </option>
            ))}
          </select>
        )}
        {control.kind === 'switch' && (
          <button
            type="button"
            role="switch"
            className="agent-chat-switch"
            aria-label={setting.label}
            aria-checked={value === 'true'}
            aria-describedby={described}
            onClick={() => {
              choose(value === 'true' ? 'false' : 'true');
            }}
          />
        )}
      </div>
      {described !== undefined && (
        <div className="agent-chat-option-description" id={described}>
          {setting.description}
        </div>
      )}
    </div>
  );
}

/** The ⚙ chip; hidden by the caller when the agent reports no settings. */
export function OptionsChip({ settings, onChange, announce }: OptionsChipProps) {
  const [open, setOpen] = useState(false);
  const [chosen, setChosen] = useState<Readonly<Record<string, Chosen>>>({});
  const button = useRef<HTMLButtonElement>(null);
  const valueOf = (setting: SessionSetting) => {
    const pick = chosen[setting.id];
    return pick !== undefined && pick.basis === setting.current ? pick.value : setting.current;
  };
  const choose = (setting: SessionSetting, value: string) => {
    const basis = setting.current;
    setChosen((previous) => ({ ...previous, [setting.id]: { value, basis } }));
    announce(settingAnnouncement(setting, value));
    void onChange(setting.id, value).then((sent) => {
      if (sent) return;
      setChosen((previous) =>
        Object.fromEntries(Object.entries(previous).filter(([id]) => id !== setting.id)),
      );
    });
  };
  return (
    <span className="agent-chat-menu-anchor">
      <button
        ref={button}
        type="button"
        className="agent-chat-model-chip agent-chat-icon-chip"
        aria-label="Options"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
        onKeyDown={(event) => {
          if (event.key === 'ArrowDown' && !open) {
            event.preventDefault();
            setOpen(true);
          }
        }}
      >
        <ChatIcon name="sliders" size={15} />
      </button>
      {open && (
        <ChatPopover
          label="Options"
          className="agent-chat-options"
          placement="above"
          testId="agent-chat-options"
          onClose={(returnFocus) => {
            setOpen(false);
            if (returnFocus) button.current?.focus();
          }}
        >
          <div className="agent-chat-popover-title">Options</div>
          {settings.map((setting) => (
            <OptionRow
              key={setting.id}
              setting={setting}
              value={valueOf(setting)}
              choose={(value) => {
                choose(setting, value);
              }}
            />
          ))}
        </ChatPopover>
      )}
    </span>
  );
}
