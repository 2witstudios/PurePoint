// The agent chat transcript (Conversation.dc.html, States.dc.html; CHAT-4.1): user bubbles on the
// right, one full-width section per agent turn holding the "Thought" line, activity groups,
// markdown text with highlighted code, diff cards, subagent cards and the live running line, and
// the compaction divider (with what it freed) and notices across the column, and while the agent
// compacts, the live compaction row at the end. The grouping is model/agentChatTranscript.
import { Fragment, type ReactNode, memo, useRef, useState } from 'react';
import { elapsedSeconds, truncateMiddle } from '../../model/agentChatFormat.ts';
import {
  compactionDivider,
  compactionDividerLabel,
  compactionLiveDetail,
  compactionLiveTitle,
} from '../../model/agentChatSession.ts';
import {
  questionLine,
  subagentAccessibleLabel,
  subagentProgressLine,
  webResultDomain,
} from '../../model/agentChatItems.ts';
import {
  type ActivityLabel,
  activityKind,
  activityRow,
  activitySummaryParts,
  activityTarget,
  activityVerb,
  fileDisclosureId,
  isFailedItem,
  isInlineActivity,
  runningClock,
  runningVerb,
  subagentDuration,
  subagentReply,
  subagentTitle,
  thoughtLabel,
  type TranscriptBlock,
  type TranscriptSection,
} from '../../model/agentChatTranscript.ts';
import { parseReview } from '../../model/agentChatReview.ts';
import { deliveryLabel, senderLabel, type MeshMemberNames } from '../../model/conversation.ts';
import type { Attachment, Delivery, Item, Turn } from '../../protocol';
import { AgentChatCodeBlock, DiffTool } from './AgentChatCards.tsx';
import { AgentChatInlineTool, type InlineToolDisclosures } from './AgentChatInlineTool.tsx';
import {
  DeniedLine,
  GeneratedImageCard,
  HookLine,
  type PlanCardActions,
  PlanProposalCard,
  TurnDiffLine,
  useLazyImage,
} from './AgentChatItems.tsx';
import { ChatIcon, CopyButton } from './agentChatParts.tsx';
import { ReviewFindings } from './AgentChatReview.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

const renderCode = (language: string, code: string) => (
  <AgentChatCodeBlock language={language} code={code} />
);

export interface TranscriptContext {
  readonly agentName: string;
  readonly agentNames?: ReadonlyMap<string, string> | undefined;
  /** Mesh member names, for messages from another machine or device. */
  readonly meshMemberNames?: MeshMemberNames | undefined;
  readonly turn: Turn | undefined;
  readonly deliveriesByMessage?: Record<string, Delivery>;
  readonly now: number;
  readonly onToolDisclosureChange?: () => void;
  /** The directory the agent works in, for relative paths. */
  readonly root: string | null;
  /** Open a changed file in the app's editor. */
  readonly openFile?: ((path: string) => void) | undefined;
  readonly loadImage: (
    itemId: string,
    attachmentIndex: number,
    mime: string,
    signal: AbortSignal,
  ) => Promise<string | null>;
  /** Controls beside a user message, such as rewind (shown on hover or focus). */
  readonly userActions?: ((item: Extract<Item, { type: 'user_message' }>) => ReactNode) | undefined;
  /** Implement plan / Keep planning on a Codex plan; absent shows plans without buttons. */
  readonly plan?: PlanCardActions | undefined;
  /** Retry the failed turn, offered on its provider-error notice (VIS-E). */
  readonly retry?: (() => void) | undefined;
  /** Show Codex review results as findings (CX-D). */
  readonly reviews?: boolean | undefined;
}

/** "✓ Declined linear’s request": what a question leaves in the transcript (decision 11). */
function QuestionLine({ item }: { item: Extract<Item, { type: 'question' }> }) {
  return (
    <div className="agent-chat-answered" data-testid="agent-chat-answered">
      <ChatIcon name="check" size={13} />
      <span>{questionLine(item)}</span>
    </div>
  );
}

// MARK: - Rows

function ToolDetail({ item }: { item: Item }) {
  let text = '';
  if (item.type === 'reasoning' && item.summary === true) {
    // Codex's reasoning summary is prose with headings, not raw thinking (CX-A).
    return (
      <div className="agent-chat-reasoning-summary">
        <ChatMarkdown text={item.text} />
      </div>
    );
  }
  if (item.type === 'reasoning') text = item.text;
  if (item.type === 'command') text = item.output;
  if (item.type === 'tool') text = [item.input, item.output].filter(Boolean).join('\n\n');
  return (
    <>
      {item.type === 'command' && item.command.includes('\n') && (
        <pre className="agent-chat-activity-output">
          <QuietScrollLayer axis="both" />
          {item.command}
        </pre>
      )}
      {text.trim() !== '' && (
        <pre className="agent-chat-activity-output">
          <QuietScrollLayer axis="both" />
          {text.slice(0, 8000)}
        </pre>
      )}
      {item.type === 'command' && item.exit_code !== undefined && (
        <div
          className="agent-chat-command-exit"
          data-tone={item.exit_code === 0 ? undefined : 'error'}
        >
          exit {item.exit_code}
        </div>
      )}
      {item.type === 'web_search' && item.results.length > 0 && (
        <ul className="agent-chat-activity-links" aria-label="Results">
          {item.results.map((link) => (
            <li key={link.url}>
              <ChatMarkdown text={`[${link.title === '' ? link.url : link.title}](${link.url})`} />
              <span className="agent-chat-link-domain">{webResultDomain(link.url)}</span>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function ToolStep({
  item,
  context,
  disclosures,
  nested = false,
}: {
  item: Item;
  context: TranscriptContext;
  disclosures: InlineToolDisclosures;
  nested?: boolean;
}) {
  const running = item.status === 'running';
  const clock = running ? runningClock(item, context.now) : null;
  const thought = item.type === 'reasoning';
  const row = nested ? activityRow(item, context.root) : null;
  const target = row?.target ?? activityTarget(item, context.root);
  const verb = running ? runningVerb(item) : (row?.verb ?? activityVerb(item));
  const failed = isFailedItem(item);
  const meta = (running ? null : row?.meta) ?? (failed ? '1 failed' : null);
  const label: ActivityLabel[] = thought
    ? [{ text: thoughtLabel(item, context.now) }]
    : [{ text: verb }];
  if (!thought && target !== '') {
    label.push(
      { text: ' ' },
      { text: truncateMiddle(target, 80), accessibleText: target, monospace: nested },
    );
  }
  if (!thought && clock !== null) label.push({ text: ` ${clock}` });
  if (meta !== null) {
    label.push({ text: ', ' }, failed ? { text: meta, tone: 'error' } : { text: meta });
  }
  const canExpand = !thought || item.text.trim() !== '';
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={label}
      title={item.type === 'command' ? item.command : thought ? undefined : target}
      running={running}
    >
      {canExpand ? (
        item.type === 'file_change' ? (
          <FileTools item={item} context={context} disclosures={disclosures} />
        ) : (
          <ToolDetail item={item} />
        )
      ) : undefined}
    </AgentChatInlineTool>
  );
}

function FileTools({
  item,
  context,
  disclosures,
}: {
  item: Extract<Item, { type: 'file_change' }>;
  context: TranscriptContext;
  disclosures: InlineToolDisclosures;
}) {
  const openFile = context.openFile;
  return item.changes.map((change) => (
    <DiffTool
      key={change.path}
      id={fileDisclosureId(item.id, change.path)}
      change={change}
      disclosures={disclosures}
      failed={isFailedItem(item)}
      onOpen={
        openFile === undefined
          ? undefined
          : () => {
              openFile(change.path);
            }
      }
    />
  ));
}

function ActivityGroup({
  id,
  items,
  context,
  disclosures,
}: {
  id: string;
  items: readonly Item[];
  context: TranscriptContext;
  disclosures: InlineToolDisclosures;
}) {
  const first = items[0];
  if (items.length === 1 && first !== undefined) {
    if (first.type === 'file_change' && first.changes.length === 1) {
      return <FileTools item={first} context={context} disclosures={disclosures} />;
    }
    if (
      first.type === 'reasoning' ||
      activityKind(first) === 'command' ||
      first.type === 'web_search'
    ) {
      return <ToolStep item={first} context={context} disclosures={disclosures} />;
    }
    if (first.type === 'hook') {
      return <HookLine item={first} now={context.now} disclosures={disclosures} />;
    }
  }
  // A live or standalone step the reader already opened stays visible when it joins a group.
  const fallbackOpen = items.some(
    (item) =>
      disclosures.open.get(`item:${item.id}`) === true ||
      disclosures.open.get(`group:${item.id}`) === true ||
      (item.type === 'file_change' &&
        item.changes.some(
          (change) => disclosures.open.get(fileDisclosureId(item.id, change.path)) === true,
        )),
  );
  return (
    <AgentChatInlineTool
      id={`group:${id}`}
      fallbackOpen={fallbackOpen}
      label={activitySummaryParts(items)}
      disclosures={disclosures}
      testId="agent-chat-activity"
    >
      {items.map((item) =>
        item.type === 'file_change' ? (
          <FileTools key={item.id} item={item} context={context} disclosures={disclosures} />
        ) : item.type === 'hook' ? (
          <HookLine key={item.id} item={item} now={context.now} disclosures={disclosures} />
        ) : (
          <ToolStep key={item.id} item={item} context={context} disclosures={disclosures} nested />
        ),
      )}
    </AgentChatInlineTool>
  );
}

function SubagentTool({
  item,
  childrenByParent,
  context,
  disclosures,
}: {
  item: Extract<Item, { type: 'subagent' }>;
  childrenByParent: ReadonlyMap<string, readonly Item[]>;
  context: TranscriptContext;
  disclosures: InlineToolDisclosures;
}) {
  const children = childrenByParent.get(item.id) ?? [];
  const reply = subagentReply(children);
  const duration = subagentDuration(item, context.turn, context.now);
  const running =
    item.status === 'running' &&
    item.ended_at_ms === undefined &&
    (context.turn?.id !== item.turn_id || context.turn?.ended_at_ms === undefined);
  const title = subagentTitle(item, context.agentNames);
  const label: ActivityLabel[] = [{ text: [title, duration].filter(Boolean).join(', ') }];
  if (isFailedItem(item)) label.push({ text: ', ' }, { text: '1 failed', tone: 'error' });
  const progress = subagentProgressLine(item, running);
  const end = item.ended_at_ms ?? item.started_at_ms;
  const durationMs =
    item.duration_ms ??
    (item.started_at_ms !== undefined && end !== undefined ? end - item.started_at_ms : null);
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={label}
      accessibleLabel={subagentAccessibleLabel(title, running, running ? null : durationMs)}
      running={running}
      testId="agent-chat-subagent"
      subline={progress === null ? undefined : progress}
    >
      {children.map((child) => {
        if (child.type === 'subagent') {
          return (
            <SubagentTool
              key={child.id}
              item={child}
              childrenByParent={childrenByParent}
              context={context}
              disclosures={disclosures}
            />
          );
        }
        if (child.type === 'file_change') {
          return (
            <FileTools key={child.id} item={child} context={context} disclosures={disclosures} />
          );
        }
        if (child.type === 'hook') {
          return (
            <HookLine key={child.id} item={child} now={context.now} disclosures={disclosures} />
          );
        }
        return isInlineActivity(child) ? (
          <ToolStep
            key={child.id}
            item={child}
            context={context}
            disclosures={disclosures}
            nested
          />
        ) : null;
      })}
      {reply !== null && <div className="agent-chat-subagent-reply">{reply}</div>}
    </AgentChatInlineTool>
  );
}

function Block({
  block,
  context,
  disclosures,
}: {
  block: TranscriptBlock;
  context: TranscriptContext;
  disclosures: InlineToolDisclosures;
}) {
  switch (block.kind) {
    case 'text': {
      const review = context.reviews === true ? parseReview(block.item.text) : null;
      if (review !== null) {
        return (
          <ReviewFindings
            result={review}
            raw={block.item.text}
            root={context.root}
            openFile={context.openFile}
          />
        );
      }
      return (
        <div className="agent-chat-text">
          <ChatMarkdown
            text={block.item.text}
            renderCode={renderCode}
            agentNames={context.agentNames}
          />
        </div>
      );
    }
    case 'activity':
      return (
        <ActivityGroup
          id={block.id}
          items={block.items}
          context={context}
          disclosures={disclosures}
        />
      );
    case 'running':
      return <ToolStep item={block.item} context={context} disclosures={disclosures} />;
    case 'subagent':
      return (
        <SubagentTool
          item={block.item}
          childrenByParent={block.childrenByParent}
          context={context}
          disclosures={disclosures}
        />
      );
    case 'hook':
      return <HookLine item={block.item} now={context.now} disclosures={disclosures} />;
    case 'denied':
      return <DeniedLine item={block.item} disclosures={disclosures} />;
    case 'turn_diff':
      return (
        <TurnDiffLine item={block.item} disclosures={disclosures} openFile={context.openFile} />
      );
    case 'image':
      return <GeneratedImageCard item={block.item} loadImage={context.loadImage} />;
    case 'plan_proposal':
      return (
        <PlanProposalCard item={block.item} actions={context.plan} disclosures={disclosures} />
      );
    case 'question':
      return <QuestionLine item={block.item} />;
  }
}

/** The text of a section, for its Copy button. */
function sectionText(blocks: readonly TranscriptBlock[]): string {
  return blocks.flatMap((block) => (block.kind === 'text' ? [block.item.text] : [])).join('\n\n');
}

// MARK: - Sections

const ATTACHMENT_IMAGE_TYPES = new Set([
  'image/avif',
  'image/bmp',
  'image/gif',
  'image/jpeg',
  'image/png',
  'image/webp',
]);

function UserImage({
  attachment,
  itemId,
  attachmentIndex,
  loadImage,
}: {
  attachment: Attachment;
  itemId: string;
  attachmentIndex: number;
  loadImage: TranscriptContext['loadImage'];
}) {
  const frame = useRef<HTMLSpanElement>(null);
  const { path, mime } = attachment;
  const [source, failed] = useLazyImage(frame, loadImage, itemId, attachmentIndex, mime);
  const name = path.split(/[\\/]/).at(-1) || 'Image';
  return (
    <span className="agent-chat-user-image" ref={frame} hidden={source === null}>
      {source && <img src={source} alt={name} onError={failed} />}
    </span>
  );
}

const Section = memo(function Section({
  section,
  context,
}: {
  section: TranscriptSection;
  context: TranscriptContext;
}) {
  switch (section.kind) {
    case 'user': {
      const { item } = section;
      const sender = senderLabel(item.sender, context.meshMemberNames);
      const byTrigger = item.sender?.source === 'trigger';
      const delivery = context.deliveriesByMessage?.[item.id];
      const deliveryStatus = deliveryLabel(delivery);
      const images =
        item.attachments?.flatMap((attachment, index) =>
          ATTACHMENT_IMAGE_TYPES.has(attachment.mime) ? [{ attachment, index }] : [],
        ) ?? [];
      const row = (
        <div className="agent-chat-user-row">
          {context.userActions?.(item)}
          <div
            className="agent-chat-user"
            data-testid="agent-chat-user"
            role="group"
            aria-label={sender ?? 'You'}
          >
            {sender && !byTrigger && <small className="agent-chat-delivery-label">{sender}</small>}
            {deliveryStatus && (
              <small className="agent-chat-delivery-label" title={delivery?.error}>
                {deliveryStatus}
              </small>
            )}
            {images.length > 0 && (
              <div className="agent-chat-user-images">
                {images.map(({ attachment, index }) => (
                  <UserImage
                    key={`${attachment.path}:${attachment.mime}:${String(index)}`}
                    attachment={attachment}
                    itemId={item.id}
                    attachmentIndex={index}
                    loadImage={context.loadImage}
                  />
                ))}
              </div>
            )}
            {item.text !== '' && <span>{item.text}</span>}
          </div>
        </div>
      );
      if (!byTrigger) return row;
      return (
        <div className="agent-chat-triggered">
          <small className="agent-chat-trigger-label">
            <ChatIcon name="bolt" size={11} />
            {sender}
          </small>
          {row}
        </div>
      );
    }
    case 'compaction': {
      const stats = section.item.type === 'compaction' ? section.item.stats : undefined;
      return (
        <div
          className="agent-chat-divider"
          role="separator"
          aria-label={compactionDividerLabel(stats)}
        >
          <span className="agent-chat-divider-line" />
          <span className="agent-chat-divider-text" aria-hidden="true">
            {compactionDivider(stats)}
          </span>
          <span className="agent-chat-divider-line" />
        </div>
      );
    }
    case 'notice': {
      const { item } = section;
      const canRetry =
        item.level === 'error' &&
        context.retry !== undefined &&
        context.turn?.status === 'failed' &&
        item.turn_id === context.turn.id;
      return (
        <div className="agent-chat-notice" data-level={item.level}>
          <span role={item.level === 'error' ? 'alert' : undefined}>{item.text}</span>
          {canRetry && (
            <button
              type="button"
              className="agent-chat-outline-button agent-chat-small-button"
              onClick={context.retry}
            >
              Retry
            </button>
          )}
        </div>
      );
    }
    case 'agent':
      return <AgentSection blocks={section.blocks} context={context} />;
  }
});

function AgentSection({
  blocks,
  context,
}: {
  blocks: readonly TranscriptBlock[];
  context: TranscriptContext;
}) {
  const [open, setOpen] = useState<ReadonlyMap<string, boolean>>(() => new Map());
  const disclosures: InlineToolDisclosures = {
    open,
    toggle: (id, fallbackOpen) => {
      context.onToolDisclosureChange?.();
      setOpen((previous) => new Map(previous).set(id, !(previous.get(id) ?? fallbackOpen)));
    },
  };
  const text = sectionText(blocks);
  return (
    <section
      className="agent-chat-section"
      data-testid="agent-chat-section"
      role="group"
      aria-label={context.agentName}
    >
      {blocks.map((block) => (
        <Fragment key={block.kind === 'activity' ? `activity:${block.id}` : block.item.id}>
          <Block block={block} context={context} disclosures={disclosures} />
        </Fragment>
      ))}
      {text.trim() !== '' && (
        <div className="agent-chat-section-actions">
          <CopyButton text={text} showLabel={false} className="agent-chat-icon-button" />
        </div>
      )}
    </section>
  );
}

/** Every section of the transcript, in order. */
export function AgentChatTranscript({
  sections,
  context,
}: {
  sections: readonly TranscriptSection[];
  context: TranscriptContext;
}) {
  return (
    <>
      {sections.map((section) => (
        <Fragment key={section.kind === 'agent' ? `agent:${section.id}` : section.item.id}>
          <Section section={section} context={context} />
        </Fragment>
      ))}
    </>
  );
}

/**
 * While the agent compacts: what is happening and for how long, at the end of the transcript, so
 * a compaction does not look like a long call (Swift `AgentChatCompactionRow`).
 */
export function AgentChatCompactionRow({
  agentName,
  sinceMs,
  contextUsed,
  now,
}: {
  agentName: string;
  sinceMs: number;
  contextUsed: number | undefined;
  now: number;
}) {
  return (
    <div
      className="agent-chat-compaction-row"
      role="status"
      aria-label={`${agentName} is compacting the conversation`}
      data-testid="agent-chat-compaction-row"
    >
      <span className="agent-chat-compaction-spinner" aria-hidden="true" />
      <span className="agent-chat-compaction-copy" aria-hidden="true">
        <span className="agent-chat-compaction-title">
          {compactionLiveTitle(elapsedSeconds(sinceMs, now))}
        </span>
        <span className="agent-chat-compaction-detail">
          {compactionLiveDetail(agentName, contextUsed)}
        </span>
      </span>
    </div>
  );
}
