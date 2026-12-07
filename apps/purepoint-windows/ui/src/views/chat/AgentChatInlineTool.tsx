import type { ReactNode } from 'react';
import type { ActivityLabel } from '../../model/agentChatTranscript.ts';
import { ChatIcon } from './agentChatParts.tsx';

export type InlineToolDisclosures = {
  readonly open: ReadonlyMap<string, boolean>;
  readonly toggle: (id: string, fallbackOpen: boolean) => void;
};

/** A transcript disclosure shares its state with the turn because items move as they finish. */
export function AgentChatInlineTool({
  id,
  disclosures,
  label,
  title,
  running = false,
  fallbackOpen = false,
  testId,
  accessibleLabel,
  accessory,
  subline,
  children,
}: {
  id: string;
  disclosures: InlineToolDisclosures;
  label: readonly ActivityLabel[];
  title?: string | undefined;
  running?: boolean;
  fallbackOpen?: boolean;
  testId?: string;
  /** Overrides the label read from `label`'s parts. */
  accessibleLabel?: string | undefined;
  /** A control after the line, such as the diagnostics badge. */
  accessory?: ReactNode;
  /** A quiet second line, such as a subagent's live progress. */
  subline?: ReactNode;
  children?: ReactNode;
}) {
  const open = disclosures.open.get(id) ?? fallbackOpen;
  const text = (
    <span className="agent-chat-tool-label">
      {label.map((part, index) => (
        <span
          key={index}
          data-tone={part.tone}
          className={part.monospace === true ? 'agent-chat-tool-target' : undefined}
        >
          {part.text}
        </span>
      ))}
    </span>
  );
  const line =
    children === undefined ? (
      <div className="agent-chat-tool-line" title={title} data-running={running}>
        {text}
      </div>
    ) : (
      <button
        type="button"
        className="agent-chat-tool-line"
        data-running={running}
        title={title}
        aria-label={
          accessibleLabel ?? label.map((part) => part.accessibleText ?? part.text).join('')
        }
        aria-expanded={open}
        onClick={() => {
          disclosures.toggle(id, fallbackOpen);
        }}
      >
        {text}
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={10} strokeWidth={2} />
      </button>
    );
  return (
    <div className="agent-chat-tool" data-testid={testId}>
      {accessory === undefined ? (
        line
      ) : (
        <div className="agent-chat-tool-row">
          {line}
          {accessory}
        </div>
      )}
      {subline !== undefined && <div className="agent-chat-tool-subline">{subline}</div>}
      {open && children !== undefined && <div className="agent-chat-tool-detail">{children}</div>}
    </div>
  );
}
