// A preset's triggers in order, as shown before it is added and in the hub.
import { presetLine } from '../../model/agentChatTriggers.ts';
import type { TriggerPreset } from '../../protocol';

export function PresetTriggers({ preset }: { preset: TriggerPreset }) {
  return (
    <ol className="trigger-list" aria-label={preset.name}>
      {preset.triggers.map((draft, index) => {
        const { title, command, detail } = presetLine(draft);
        return (
          // A preset's triggers have no ids.
          <li key={index} className="trigger-row">
            <span className="trigger-row-open">
              <span>{title}</span>
              {command !== null && <code>{command}</code>}
              <small>{detail}</small>
            </span>
          </li>
        );
      })}
    </ol>
  );
}
