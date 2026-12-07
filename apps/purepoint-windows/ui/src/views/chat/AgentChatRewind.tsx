// Rewind (CP03 A; docs/design/cli-parity-brief.md round 1): a ↺ beside a user message, shown on
// hover or keyboard focus, whose menu "Rewind to before this message" lists the agent's own ways
// to rewind, each with what it restores. After an OpenCode undo, "Undid N messages · Redo" sits at
// the end of the transcript until the next message is sent.
import type { RewindChoice } from '../../model/agentChatControls.ts';
import { undidText } from '../../model/agentChatControls.ts';
import type { RewindOption } from '../../protocol';
import { ChatIcon, ChatMenuButton } from './agentChatParts.tsx';

export function RewindButton({
  choices,
  onRewind,
}: {
  choices: readonly RewindChoice[];
  onRewind: (option: RewindOption) => void;
}) {
  return (
    <span className="agent-chat-rewind">
      <ChatMenuButton
        label="Rewind options for this message"
        title="Rewind to before this message"
        className="agent-chat-icon-button agent-chat-rewind-button"
        align="end"
        items={choices.map((choice) => ({
          id: choice.option.id,
          label: choice.option.label,
          detail: choice.description,
          disabled: choice.disabled,
          stacked: true,
          onSelect: () => {
            onRewind(choice.option);
          },
        }))}
      >
        <ChatIcon name="rewind" size={15} />
      </ChatMenuButton>
    </span>
  );
}

/** "Fork from here" (SES-B): a new chat tab on a copy of the session, cut at this message. */
export function ForkFromHereButton({ onFork }: { onFork: () => void }) {
  return (
    <button
      type="button"
      className="agent-chat-icon-button agent-chat-rewind-button"
      aria-label="Fork from here"
      title="Fork a new chat from this message"
      onClick={onFork}
    >
      <ChatIcon name="fork" size={15} />
    </button>
  );
}

export function UndoRow({
  count,
  canRedo,
  onRedo,
}: {
  count: number;
  /** Redo waits while a turn runs; absent without the `redo` capability. */
  canRedo: boolean | null;
  onRedo: () => void;
}) {
  return (
    <div className="agent-chat-undo-row" data-testid="agent-chat-undo">
      <ChatIcon name="rewind" size={14} />
      <span>{undidText(count)}</span>
      {canRedo !== null && (
        <>
          <span aria-hidden="true">·</span>
          <button
            type="button"
            className="agent-chat-link-button"
            disabled={!canRedo}
            onClick={onRedo}
          >
            Redo
          </button>
        </>
      )}
    </div>
  );
}
