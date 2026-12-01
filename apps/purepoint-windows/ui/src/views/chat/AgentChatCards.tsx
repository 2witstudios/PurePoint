// The agent chat's cards (Conversation.dc.html, States.dc.html; CHAT-4.1): a fenced code block
// with its language, Copy and lezer highlighting; a file change with its hunks and line numbers;
// and a subagent with its own activity and reply.
import { useState } from 'react';
import { fenceLanguage, truncateMiddle } from '../../model/agentChatFormat.ts';
import {
  type ActivityRow,
  activityRow,
  type DiffRow,
  diffRowCounts,
  diffRows,
  fileChangeVerb,
  subagentDuration,
  subagentReply,
  subagentTitle,
  visibleDiffRows,
} from '../../model/agentChatTranscript.ts';
import { detectEditorLanguage } from '../../model/editorLanguage.ts';
import type { FileChange, Item, Turn } from '../../protocol';
import {
  ChatIcon,
  ChatLogo,
  CopyButton,
  HighlightedText,
  useHighlightedLines,
} from './agentChatParts.tsx';
import '../diff/highlight.css';

// MARK: - Code

/** A fenced code block: language and Copy in the header, highlighted when the language is known. */
export function AgentChatCodeBlock({ language, code }: { language: string; code: string }) {
  const lines = code.replace(/\n$/, '').split('\n');
  const tokens = useHighlightedLines(lines, fenceLanguage(language));
  return (
    <div className="agent-chat-code" data-testid="agent-chat-code">
      <div className="agent-chat-code-header">
        <span className="agent-chat-code-language">{language.trim().split(/\s+/)[0] ?? ''}</span>
        <CopyButton text={code} showLabel className="agent-chat-code-copy" />
      </div>
      <pre className="agent-chat-code-body">
        <code>
          {lines.map((line, index) => (
            <span key={index} className="agent-chat-code-line">
              <HighlightedText text={line} tokens={tokens?.[index] ?? null} />
              {index < lines.length - 1 ? '\n' : ''}
            </span>
          ))}
        </code>
      </pre>
    </div>
  );
}

// MARK: - Diffs

const MARKERS = { add: '+', remove: '−', context: ' ' } as const;

/** Diff rows, numbered when the agent gave hunks, highlighted by the file's language. */
export function DiffLines({ rows, path }: { rows: readonly DiffRow[]; path: string }) {
  const tokens = useHighlightedLines(
    rows.map((row) => row.text),
    detectEditorLanguage(path),
  );
  const numbered = rows.some((row) => row.kind !== 'hunk' && row.number !== null);
  return (
    <div className="agent-chat-diff" data-numbered={numbered}>
      {rows.map((row, index) =>
        row.kind === 'hunk' ? (
          <div key={index} className="agent-chat-diff-hunk">
            {row.text}
          </div>
        ) : (
          <div key={index} className="agent-chat-diff-row" data-kind={row.kind}>
            {numbered && <span className="agent-chat-diff-number">{row.number ?? ''}</span>}
            <span className="agent-chat-diff-marker" aria-hidden="true">
              {MARKERS[row.kind]}
            </span>
            <span className="agent-chat-diff-text">
              <HighlightedText text={row.text} tokens={tokens?.[index] ?? null} />
            </span>
          </div>
        ),
      )}
    </div>
  );
}

function ChangeIcon({ change }: { change: FileChange }) {
  const name = change.kind === 'add' ? 'filePlus' : change.kind === 'delete' ? 'trash' : 'pencil';
  return <ChatIcon name={name} size={15} />;
}

/** "+42 −18". */
export function DiffCounts({ added, removed }: { added: number; removed: number }) {
  return (
    <>
      <span className="agent-chat-added">+{added}</span>
      <span className="agent-chat-removed">−{removed}</span>
    </>
  );
}

/**
 * A file change: "Edited" and the path with its counts and "Open"; three changed lines, then
 * "N more lines" to expand the rest.
 */
export function DiffCard({
  change,
  displayPath,
  onOpen,
}: {
  change: FileChange;
  displayPath: string;
  onOpen?: (() => void) | undefined;
}) {
  const [expanded, setExpanded] = useState(false);
  const rows = diffRows(change);
  const counts = diffRowCounts(rows);
  const visible = visibleDiffRows(rows, expanded);
  return (
    <div className="agent-chat-card agent-chat-diff-card" data-testid="agent-chat-file-change">
      <div className="agent-chat-card-header">
        <ChangeIcon change={change} />
        <span className="agent-chat-card-verb">{fileChangeVerb(change)}</span>
        <span className="agent-chat-mono agent-chat-ellipsis" title={displayPath}>
          {displayPath}
        </span>
        <DiffCounts added={counts.added} removed={counts.removed} />
        {onOpen !== undefined && change.kind !== 'delete' && (
          <button type="button" className="agent-chat-outline-button" onClick={onOpen}>
            Open
          </button>
        )}
      </div>
      {visible.rows.length > 0 && <DiffLines rows={visible.rows} path={change.path} />}
      {!expanded && visible.hidden > 0 && (
        <button
          type="button"
          className="agent-chat-more-lines"
          onClick={() => {
            setExpanded(true);
          }}
        >
          {visible.hidden} more {visible.hidden === 1 ? 'line' : 'lines'}
        </button>
      )}
    </div>
  );
}

// MARK: - Subagents

function SubagentRow({ row }: { row: ActivityRow }) {
  return (
    <div className="agent-chat-subagent-row">
      <span className="agent-chat-row-verb">{row.verb}</span>
      <span className="agent-chat-mono agent-chat-ellipsis" title={row.target}>
        {truncateMiddle(row.target, 80)}
      </span>
    </div>
  );
}

/**
 * A subagent: "{Type} agent · {title}" and its duration; its activity and final reply below,
 * open while it runs and folded to the header when it ends, unless the reader toggled it.
 */
export function SubagentCard({
  item,
  childrenByParent,
  turn,
  now,
  root,
}: {
  item: Extract<Item, { type: 'subagent' }>;
  childrenByParent: ReadonlyMap<string, readonly Item[]>;
  turn: Turn | undefined;
  now: number;
  root: string | null;
}) {
  const [toggled, setToggled] = useState<boolean | null>(null);
  const running = item.status === 'running' && (turn === undefined || turn.status === 'running');
  const open = toggled ?? running;
  const children = childrenByParent.get(item.id) ?? [];
  const rows = open
    ? children.flatMap((child) => {
        if (child.type === 'subagent') {
          return [
            <SubagentCard
              key={child.id}
              item={child}
              childrenByParent={childrenByParent}
              turn={turn}
              now={now}
              root={root}
            />,
          ];
        }
        const row = activityRow(child, root);
        return row === null ? [] : [<SubagentRow key={row.id} row={row} />];
      })
    : [];
  const reply = subagentReply(children);
  const duration = subagentDuration(item, turn, now);
  return (
    <div className="agent-chat-card agent-chat-subagent" data-testid="agent-chat-subagent">
      <button
        type="button"
        className="agent-chat-subagent-header"
        aria-expanded={open}
        onClick={() => {
          setToggled(!open);
        }}
      >
        <ChatLogo size={20} />
        <span className="agent-chat-subagent-title">{subagentTitle(item)}</span>
        {duration !== null && <span className="agent-chat-meta">{duration}</span>}
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={12} strokeWidth={2.4} />
      </button>
      {open && (rows.length > 0 || reply !== null) && (
        <div className="agent-chat-subagent-body">
          {rows}
          {reply !== null && <div className="agent-chat-subagent-reply">{reply}</div>}
        </div>
      )}
    </div>
  );
}
