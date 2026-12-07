// The header's background shells chip and popover (CP02 E): "2 shells" while the agent runs
// shells in the background, each listed with Stop (`stop_task`). A row leaves only when the
// agent's own task list changes, since a successful stop request alone proves nothing.
import { useRef, useState } from 'react';
import { shellName, shellRunningText, shellsChipText } from '../../model/agentChatControls.ts';
import type { BackgroundTask } from '../../protocol';
import type { AgentConversation } from '../../state/agentConversation.ts';
import { ChatIcon, ChatPopover } from './agentChatParts.tsx';

export function AgentChatShells({
  shells,
  now,
  canStop,
  runAction,
  announce,
}: {
  /** The running shells; the chip is hidden by the caller when there are none. */
  shells: readonly BackgroundTask[];
  now: number;
  /** `capabilities.background_tasks`: the agent can stop them. */
  canStop: boolean;
  runAction: AgentConversation['runAction'];
  announce: (text: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState<ReadonlySet<string>>(new Set());
  const button = useRef<HTMLButtonElement>(null);
  const chip = shellsChipText(shells.length);
  const stop = async (task: BackgroundTask) => {
    setStopping((previous) => new Set(previous).add(task.id));
    const result = await runAction({ type: 'stop_task', task_id: task.id });
    if (result === null) {
      setStopping((previous) => {
        const next = new Set(previous);
        next.delete(task.id);
        return next;
      });
      return;
    }
    announce(`Stopped ${shellName(task)}`);
  };
  return (
    <span className="agent-chat-menu-anchor">
      <button
        ref={button}
        type="button"
        className="agent-chat-context agent-chat-shells-chip"
        aria-label={chip.accessibleLabel}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ArrowDown' || open) return;
          event.preventDefault();
          setOpen(true);
        }}
      >
        <ChatIcon name="terminal" size={13} />
        <span aria-hidden="true">{chip.label}</span>
      </button>
      {open && (
        <ChatPopover
          label="Background shells"
          className="agent-chat-shells"
          testId="agent-chat-shells"
          onClose={(returnFocus) => {
            setOpen(false);
            if (returnFocus) button.current?.focus();
          }}
        >
          <div className="agent-chat-popover-title">Background shells</div>
          <ul className="agent-chat-popover-list" aria-label="Background shells">
            {shells.map((task) => {
              const name = shellName(task);
              return (
                <li key={task.id} className="agent-chat-shell-row">
                  <ChatIcon name="terminal" size={14} className="agent-chat-shell-icon" />
                  <span className="agent-chat-shell-copy">
                    <code title={name}>{name}</code>
                    <span>{shellRunningText(task, now)}</span>
                  </span>
                  {canStop && (
                    <button
                      type="button"
                      className="agent-chat-outline-button agent-chat-small-button"
                      aria-label={`Stop ${name}`}
                      disabled={stopping.has(task.id)}
                      onClick={() => {
                        void stop(task);
                      }}
                    >
                      Stop
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </ChatPopover>
      )}
    </span>
  );
}
