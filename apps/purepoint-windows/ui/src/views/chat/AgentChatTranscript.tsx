// The agent chat transcript (Conversation.dc.html, States.dc.html; CHAT-4.1): user bubbles on the
// right, one full-width section per agent turn holding the "Thought" line, activity groups,
// markdown text with highlighted code, diff cards, subagent cards and the live running line, and
// the compaction divider and notices across the column. The grouping is model/agentChatTranscript.
import { type ReactNode, memo, useEffect, useRef, useState } from 'react';
import { truncateMiddle } from '../../model/agentChatFormat.ts';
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
import { deliveryLabel, senderLabel } from '../../model/conversation.ts';
import type { Attachment, Delivery, Item, Turn } from '../../protocol';
import { AgentChatCodeBlock, DiffTool } from './AgentChatCards.tsx';
import { AgentChatInlineTool, type InlineToolDisclosures } from './AgentChatInlineTool.tsx';
import { CopyButton } from './agentChatParts.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

const renderCode = (language: string, code: string) => (
  <AgentChatCodeBlock language={language} code={code} />
);

export interface TranscriptContext {
  readonly agentName: string;
  readonly agentNames?: ReadonlyMap<string, string> | undefined;
  readonly turn: Turn | undefined;
  readonly deliveriesByMessage?: Record<string, Delivery>;
  readonly now: number;
  /** Bundled Pi already bounds output in the bridge. Preserve the entire delivered result. */
  readonly fullToolOutput?: boolean;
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
}

// MARK: - Rows

function ToolDetail({ item, fullOutput }: { item: Item; fullOutput: boolean }) {
  let text = '';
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
          {fullOutput ? text : text.slice(0, 8000)}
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
        <ul className="agent-chat-activity-links">
          {item.results.map((link) => (
            <li key={link.url}>
              <ChatMarkdown text={`[${link.title === '' ? link.url : link.title}](${link.url})`} />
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
          <ToolDetail item={item} fullOutput={context.fullToolOutput === true} />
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
    if (first.type === 'reasoning' || activityKind(first) === 'command') {
      return <ToolStep item={first} context={context} disclosures={disclosures} />;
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
  const label: ActivityLabel[] = [
    {
      text: [subagentTitle(item, context.agentNames), duration].filter(Boolean).join(', '),
    },
  ];
  if (isFailedItem(item)) label.push({ text: ', ' }, { text: '1 failed', tone: 'error' });
  return (
    <AgentChatInlineTool
      id={`item:${item.id}`}
      disclosures={disclosures}
      label={label}
      running={running}
      testId="agent-chat-subagent"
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
    case 'text':
      return (
        <div className="agent-chat-text">
          <ChatMarkdown
            text={block.item.text}
            renderCode={renderCode}
            agentNames={context.agentNames}
          />
        </div>
      );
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
  const [preview, setPreview] = useState<{
    loader: TranscriptContext['loadImage'];
    source: string | null;
  }>();
  const { path, mime } = attachment;

  useEffect(() => {
    const element = frame.current;
    if (element === null) return;
    const controller = new AbortController();
    const { signal } = controller;
    const load = () => {
      void loadImage(itemId, attachmentIndex, mime, signal).then(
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
  }, [loadImage, itemId, attachmentIndex, mime]);

  const source = preview?.loader === loadImage ? preview.source : undefined;
  const name = path.split(/[\\/]/).at(-1) || 'Image';
  return (
    <span className="agent-chat-user-image" ref={frame} hidden={source === null}>
      {source && (
        <img
          src={source}
          alt={name}
          onError={() => {
            setPreview({ loader: loadImage, source: null });
          }}
        />
      )}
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
      const sender = senderLabel(item.sender);
      const delivery = context.deliveriesByMessage?.[item.id];
      const deliveryStatus = deliveryLabel(delivery);
      const images =
        item.attachments?.flatMap((attachment, index) =>
          ATTACHMENT_IMAGE_TYPES.has(attachment.mime) ? [{ attachment, index }] : [],
        ) ?? [];
      return (
        <div className="agent-chat-user-row">
          {context.userActions?.(item)}
          <div
            className="agent-chat-user"
            data-testid="agent-chat-user"
            role="group"
            aria-label={sender ?? 'You'}
          >
            {sender && <small className="agent-chat-delivery-label">{sender}</small>}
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
    }
    case 'compaction':
      return (
        <div className="agent-chat-divider" role="separator">
          <span className="agent-chat-divider-line" />
          Earlier messages summarized
          <span className="agent-chat-divider-line" />
        </div>
      );
    case 'notice':
      return (
        <div
          className="agent-chat-notice"
          data-level={section.item.level}
          role={section.item.level === 'error' ? 'alert' : undefined}
        >
          {section.item.text}
        </div>
      );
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
        <Block
          key={block.kind === 'activity' ? `activity:${block.id}` : block.item.id}
          block={block}
          context={context}
          disclosures={disclosures}
        />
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
        <Section
          key={section.kind === 'agent' ? `agent:${section.id}` : section.item.id}
          section={section}
          context={context}
        />
      ))}
    </>
  );
}
