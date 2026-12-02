// The agent chat transcript (Conversation.dc.html, States.dc.html; CHAT-4.1): user bubbles on the
// right, one section per agent turn beside the logo holding the "Thought" line, activity groups,
// markdown text with highlighted code, diff cards, subagent cards and the live running line, and
// the compaction divider and notices across the column. The grouping is model/agentChatTranscript.
import { memo, useState } from 'react';
import { truncateMiddle } from '../../model/agentChatFormat.ts';
import {
  type ActivityRow,
  activityRow,
  activitySummary,
  relativeToRoot,
  runningClock,
  runningTarget,
  thoughtLabel,
  type TranscriptBlock,
  type TranscriptSection,
} from '../../model/agentChatTranscript.ts';
import type { Item, Turn } from '../../protocol';
import { AgentChatCodeBlock, DiffCard, SubagentCard } from './AgentChatCards.tsx';
import { ChatIcon, ChatLogo, CopyButton } from './agentChatParts.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';

const renderCode = (language: string, code: string) => (
  <AgentChatCodeBlock language={language} code={code} />
);

export interface TranscriptContext {
  readonly turn: Turn | undefined;
  readonly now: number;
  /** The directory the agent works in, for relative paths. */
  readonly root: string | null;
  /** Open a changed file in the app's editor. */
  readonly openFile?: ((path: string) => void) | undefined;
}

// MARK: - Rows

/** The reasoning line: "Thought · 12s", expanding to the text when the agent sent any. */
function ThoughtLine({ item }: { item: Item }) {
  const [open, setOpen] = useState(false);
  const label = thoughtLabel(item);
  const text = item.type === 'reasoning' ? item.text.trim() : '';
  if (text === '') {
    return (
      <div className="agent-chat-thought" data-running={item.status === 'running'}>
        <ChatIcon name="bulb" size={14} />
        {label}
      </div>
    );
  }
  return (
    <div className="agent-chat-thought-wrap">
      <button
        type="button"
        className="agent-chat-thought"
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        <ChatIcon name="bulb" size={14} />
        {label}
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} strokeWidth={2.4} />
      </button>
      {open && <div className="agent-chat-thought-text">{text}</div>}
    </div>
  );
}

function rowDetail(item: Item): { text: string; links: { title: string; url: string }[] } {
  switch (item.type) {
    case 'command':
      return { text: item.output, links: [] };
    case 'tool':
      return {
        text: [item.input, item.output].filter((part) => part !== '').join('\n\n'),
        links: [],
      };
    case 'web_search':
      return { text: '', links: item.results };
    default:
      return { text: '', links: [] };
  }
}

/** One expanded activity row: verb, target truncated in the middle, meta; its output a click away. */
function ActivityRowView({ item, row }: { item: Item; row: ActivityRow }) {
  const [open, setOpen] = useState(false);
  const detail = rowDetail(item);
  const expandable = detail.text.trim() !== '' || detail.links.length > 0;
  const content = (
    <>
      <span className="agent-chat-row-verb">{row.verb}</span>{' '}
      <span
        className="agent-chat-mono agent-chat-ellipsis agent-chat-row-target"
        title={row.target}
      >
        {truncateMiddle(row.target, 72)}
      </span>{' '}
      {row.meta !== null && (
        <span className="agent-chat-meta" data-failed={row.failed}>
          {row.meta}
        </span>
      )}
    </>
  );
  return (
    <div className="agent-chat-activity-item">
      {expandable ? (
        <button
          type="button"
          className="agent-chat-activity-row"
          aria-expanded={open}
          onClick={() => {
            setOpen((value) => !value);
          }}
        >
          {content}
        </button>
      ) : (
        <div className="agent-chat-activity-row">{content}</div>
      )}
      {open && detail.text.trim() !== '' && (
        <pre className="agent-chat-activity-output">{detail.text.slice(0, 8000)}</pre>
      )}
      {open && detail.links.length > 0 && (
        <ul className="agent-chat-activity-links">
          {detail.links.map((link) => (
            <li key={link.url}>
              <ChatMarkdown text={`[${link.title === '' ? link.url : link.title}](${link.url})`} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** "Read 3 files, searched 2, ran 1", expanding to one row per item. */
function ActivityGroup({ items, root }: { items: readonly Item[]; root: string | null }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="agent-chat-card agent-chat-activity" data-testid="agent-chat-activity">
      <button
        type="button"
        className="agent-chat-activity-header"
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        <ChatIcon name="search" size={15} />
        <span className="agent-chat-activity-summary">{activitySummary(items)}</span>
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} strokeWidth={2.4} />
      </button>
      {open && (
        <div className="agent-chat-activity-rows">
          {items.map((item) => {
            const row = activityRow(item, root);
            return row === null ? null : <ActivityRowView key={item.id} item={item} row={row} />;
          })}
        </div>
      )}
    </div>
  );
}

/** "Running `cargo test -p pu-core` · 0:14", ticking from the daemon's start time. */
function RunningLine({ item, now }: { item: Item; now: number }) {
  const [open, setOpen] = useState(false);
  const clock = runningClock(item, now);
  const { text } = rowDetail(item);
  const header = (
    <>
      <ChatIcon name="spinner" size={16} strokeWidth={2.4} className="agent-chat-spin" />
      Running{' '}
      <code className="agent-chat-mono agent-chat-ellipsis">
        {truncateMiddle(runningTarget(item), 80)}
      </code>{' '}
      {clock !== null && <span className="agent-chat-meta">· {clock}</span>}
    </>
  );
  if (text.trim() === '') {
    return (
      <div className="agent-chat-running" role="status">
        {header}
      </div>
    );
  }
  return (
    <div>
      <button
        type="button"
        className="agent-chat-running"
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        {header}
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} strokeWidth={2.4} />
      </button>
      {open && <pre className="agent-chat-activity-output">{text.slice(0, 8000)}</pre>}
    </div>
  );
}

function Block({ block, context }: { block: TranscriptBlock; context: TranscriptContext }) {
  switch (block.kind) {
    case 'reasoning':
      return <ThoughtLine item={block.item} />;
    case 'text':
      return (
        <div className="agent-chat-text">
          <ChatMarkdown text={block.item.text} renderCode={renderCode} />
        </div>
      );
    case 'activity':
      return <ActivityGroup items={block.items} root={context.root} />;
    case 'running':
      return <RunningLine item={block.item} now={context.now} />;
    case 'fileChange': {
      const { openFile } = context;
      return (
        <>
          {block.item.changes.map((change) => (
            <DiffCard
              key={change.path}
              change={change}
              displayPath={relativeToRoot(change.path, context.root)}
              onOpen={
                openFile === undefined
                  ? undefined
                  : () => {
                      openFile(change.path);
                    }
              }
            />
          ))}
        </>
      );
    }
    case 'subagent':
      return (
        <SubagentCard
          item={block.item}
          childrenByParent={block.childrenByParent}
          turn={context.turn}
          now={context.now}
          root={context.root}
        />
      );
  }
}

/** The text of a section, for its Copy button. */
function sectionText(blocks: readonly TranscriptBlock[]): string {
  return blocks.flatMap((block) => (block.kind === 'text' ? [block.item.text] : [])).join('\n\n');
}

// MARK: - Sections

const Section = memo(function Section({
  section,
  context,
}: {
  section: TranscriptSection;
  context: TranscriptContext;
}) {
  switch (section.kind) {
    case 'user':
      return (
        <div className="agent-chat-user-row">
          <div className="agent-chat-user" data-testid="agent-chat-user">
            {section.item.text}
          </div>
        </div>
      );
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
    case 'agent': {
      const text = sectionText(section.blocks);
      return (
        <section className="agent-chat-section" data-testid="agent-chat-section">
          <ChatLogo size={24} />
          <div className="agent-chat-section-body">
            {section.blocks.map((block) => (
              <Block
                key={block.kind === 'activity' ? `activity:${block.id}` : block.item.id}
                block={block}
                context={context}
              />
            ))}
            {text.trim() !== '' && (
              <div className="agent-chat-section-actions">
                <CopyButton text={text} showLabel={false} className="agent-chat-icon-button" />
              </div>
            )}
          </div>
        </section>
      );
    }
  }
});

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
