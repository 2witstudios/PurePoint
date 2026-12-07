// Round-2 transcript lines (docs/design/cli-parity-brief.md "Round 2 decisions"; CP03, CP04): hook
// and permission-denied lines, "Changes in this turn", the generated-image card with its enlarged
// view, and the Codex plan card. Quiet borderless lines that open in place; only the plan is a
// card. The wording comes from model/agentChatItems.
import { type RefObject, useEffect, useRef, useState } from 'react';
import {
  deniedLine,
  generatedImageLabel,
  generatedImageMime,
  hookLine,
  turnDiffSummary,
} from '../../model/agentChatItems.ts';
import {
  type ActivityLabel,
  fileDisclosureId,
  lineCountLabels,
  runningClock,
} from '../../model/agentChatTranscript.ts';
import type { Item } from '../../protocol';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { DiffTool } from './AgentChatCards.tsx';
import { AgentChatInlineTool, type InlineToolDisclosures } from './AgentChatInlineTool.tsx';
import { ChatIcon } from './agentChatParts.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

type Of<T extends Item['type']> = Extract<Item, { type: T }>;

export type ImageLoader = (
  itemId: string,
  attachmentIndex: number,
  mime: string,
  signal: AbortSignal,
) => Promise<string | null>;

/**
 * An item's image, loaded once its frame scrolls into view: undefined while loading, null when
 * it can't be shown.
 */
export function useLazyImage(
  frame: RefObject<HTMLElement | null>,
  loadImage: ImageLoader,
  itemId: string,
  index: number,
  mime: string,
): [string | null | undefined, () => void] {
  const [preview, setPreview] = useState<{ loader: ImageLoader; source: string | null }>();
  useEffect(() => {
    const element = frame.current;
    if (element === null) return;
    const controller = new AbortController();
    const { signal } = controller;
    const load = () => {
      void loadImage(itemId, index, mime, signal).then(
        (source) => {
          if (!signal.aborted) setPreview({ loader: loadImage, source });
        },
        () => {
          if (!signal.aborted) setPreview({ loader: loadImage, source: null });
        },
      );
    };
    const observer =
      typeof IntersectionObserver === 'undefined'
        ? null
        : new IntersectionObserver((entries) => {
            if (signal.aborted || !entries.some((entry) => entry.isIntersecting)) return;
            observer?.disconnect();
            load();
          });
    if (observer === null) load();
    else observer.observe(element);
    return () => {
      controller.abort();
      observer?.disconnect();
    };
  }, [frame, loadImage, itemId, index, mime]);
  const source = preview?.loader === loadImage ? preview.source : undefined;
  return [
    source,
    () => {
      setPreview({ loader: loadImage, source: null });
    },
  ];
}

// MARK: - Hooks and denials

/** "Hook PreToolUse:Bash · exit 0", opening to what it printed; a blocking hook opens amber. */
export function HookLine({
  item,
  now,
  disclosures,
}: {
  item: Of<'hook'>;
  now: number;
  disclosures: InlineToolDisclosures;
}) {
  const line = hookLine(item);
  const running = item.status === 'running';
  const clock = running ? runningClock(item, now) : null;
  const label: ActivityLabel[] = [{ text: line.title }];
  if (clock !== null) label.push({ text: ` ${clock}` });
  if (line.meta !== null) {
    label.push(
      { text: ' ' },
      line.failed ? { text: line.meta, tone: 'warning' } : { text: line.meta },
    );
  }
  const output = item.output.trim();
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={label}
      accessibleLabel={line.accessibleLabel}
      running={running}
      fallbackOpen={line.failed && output !== ''}
      testId="agent-chat-hook"
    >
      {output === '' ? undefined : (
        <pre className="agent-chat-activity-output">
          <QuietScrollLayer axis="both" />
          {item.output.slice(0, 8000)}
        </pre>
      )}
    </AgentChatInlineTool>
  );
}

/** "Denied Bash · touch target/.daemon.lock", opening to the rule or that you denied it. */
export function DeniedLine({
  item,
  disclosures,
}: {
  item: Of<'permission_denied'>;
  disclosures: InlineToolDisclosures;
}) {
  const line = deniedLine(item);
  const label: ActivityLabel[] = [{ text: 'Denied', tone: 'error' }, { text: ` ${line.tool}` }];
  if (line.target !== null) label.push({ text: ' · ' }, { text: line.target, monospace: true });
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={label}
      accessibleLabel={line.accessibleLabel}
      title={line.target ?? undefined}
      testId="agent-chat-denied"
    >
      {line.reason === null ? undefined : (
        <div className="agent-chat-denied-reason">{line.reason}</div>
      )}
    </AgentChatInlineTool>
  );
}

// MARK: - Changes in this turn

/** "Changes in this turn · 3 files +42 −9", opening to one diff per file (CX-B). */
export function TurnDiffLine({
  item,
  disclosures,
  openFile,
}: {
  item: Of<'turn_diff'>;
  disclosures: InlineToolDisclosures;
  openFile: ((path: string) => void) | undefined;
}) {
  const summary = turnDiffSummary(item.changes);
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={[{ text: summary.title }, ...lineCountLabels(summary.added, summary.removed)]}
      accessibleLabel={summary.accessibleLabel}
      testId="agent-chat-turn-diff"
    >
      {item.changes.map((change) => (
        <DiffTool
          key={change.path}
          id={fileDisclosureId(item.id, change.path)}
          change={change}
          disclosures={disclosures}
          failed={false}
          onOpen={
            openFile === undefined
              ? undefined
              : () => {
                  openFile(change.path);
                }
          }
        />
      ))}
    </AgentChatInlineTool>
  );
}

// MARK: - Generated images

/** The image an agent made (CX-H); it enlarges with its revised prompt, Esc closes. */
export function GeneratedImageCard({
  item,
  loadImage,
}: {
  item: Of<'generated_image'>;
  loadImage: ImageLoader;
}) {
  const frame = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const [source, failed] = useLazyImage(frame, loadImage, item.id, 0, generatedImageMime(item));
  const [enlarged, setEnlarged] = useState(false);
  const label = generatedImageLabel(item);
  const prompt = (item.revised_prompt ?? item.prompt ?? '').trim();
  const close = () => {
    setEnlarged(false);
    opener.current?.focus();
  };
  return (
    <div className="agent-chat-image" ref={frame} data-testid="agent-chat-image">
      <span className="agent-chat-image-caption">Generated image</span>
      {source === null ? (
        <span className="agent-chat-image-missing">The image is no longer available.</span>
      ) : (
        <button
          ref={opener}
          type="button"
          className="agent-chat-image-button"
          aria-label={label}
          disabled={source === undefined}
          onClick={() => {
            setEnlarged(true);
          }}
        >
          {source !== undefined && <img src={source} alt="" onError={failed} />}
        </button>
      )}
      {enlarged && source != null && (
        <ImageLightbox source={source} prompt={prompt} onClose={close} />
      )}
    </div>
  );
}

function ImageLightbox({
  source,
  prompt,
  onClose,
}: {
  source: string;
  prompt: string;
  onClose: () => void;
}) {
  const closeButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    closeButton.current?.focus();
  }, []);
  return (
    <div
      className="agent-chat-lightbox"
      role="dialog"
      aria-modal="true"
      aria-label="Generated image"
      data-testid="agent-chat-lightbox"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          onClose();
        } else if (event.key === 'Tab') {
          // The close button is the only control: keep focus in the dialog.
          event.preventDefault();
          closeButton.current?.focus();
        }
      }}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="agent-chat-lightbox-panel">
        <div className="agent-chat-lightbox-header">
          <span>{prompt === '' ? 'Generated image' : prompt}</span>
          <button
            ref={closeButton}
            type="button"
            className="agent-chat-icon-button"
            aria-label="Close image"
            onClick={onClose}
          >
            <ChatIcon name="close" size={14} />
          </button>
        </div>
        <img src={source} alt={prompt === '' ? 'Generated image' : prompt} />
        {prompt !== '' && (
          <div className="agent-chat-lightbox-prompt">Revised prompt: “{prompt}”</div>
        )}
      </div>
    </div>
  );
}

// MARK: - Plan card

export interface PlanCardActions {
  readonly state: (item: Of<'plan_proposal'>) => 'open' | 'plain' | 'collapsed';
  readonly implement: (item: Of<'plan_proposal'>) => void;
  readonly keepPlanning: () => void;
  /** An Implement request is on its way. */
  readonly busy: boolean;
}

/**
 * The Codex plan (CX-C, REQ-CHATUI-027): Implement plan / Keep planning; once something is sent
 * after it, it collapses to a "Plan" line that opens in place (decision 14).
 */
export function PlanProposalCard({
  item,
  actions,
  disclosures,
}: {
  item: Of<'plan_proposal'>;
  actions: PlanCardActions | undefined;
  disclosures: InlineToolDisclosures;
}) {
  const state = actions?.state(item) ?? 'plain';
  if (state === 'collapsed') {
    return (
      <AgentChatInlineTool
        id={`item:${item.id}`}
        disclosures={disclosures}
        label={[{ text: 'Plan' }]}
        testId="agent-chat-plan-line"
      >
        <div className="agent-chat-plan-text">
          <ChatMarkdown text={item.text} />
        </div>
      </AgentChatInlineTool>
    );
  }
  return (
    <div
      className="agent-chat-approval agent-chat-plan-card"
      role="group"
      aria-labelledby={`plan-title-${item.id}`}
      data-testid="agent-chat-plan-card"
    >
      <div className="agent-chat-approval-title">
        <PurePointLogo size={22} />
        <span id={`plan-title-${item.id}`}>Plan</span>
      </div>
      <div className="agent-chat-approval-plan">
        <ChatMarkdown text={item.text} />
      </div>
      {state === 'open' && actions !== undefined && (
        <div className="agent-chat-approval-buttons">
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="primary"
            disabled={actions.busy}
            onClick={() => {
              actions.implement(item);
            }}
          >
            Implement plan
          </button>
          <button
            type="button"
            className="agent-chat-approval-button"
            disabled={actions.busy}
            onClick={actions.keepPlanning}
          >
            Keep planning
          </button>
        </div>
      )}
    </div>
  );
}
