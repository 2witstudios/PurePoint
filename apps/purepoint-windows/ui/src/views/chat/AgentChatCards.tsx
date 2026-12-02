// Fenced code in messages and diff previews shared by the transcript and approval cards.
import { useState } from 'react';
import { fenceLanguage } from '../../model/agentChatFormat.ts';
import {
  type DiffRow,
  diffPreview,
  diffRowCounts,
  diffRows,
  fileChangeVerb,
  fileName,
  lineCountLabels,
} from '../../model/agentChatTranscript.ts';
import { detectEditorLanguage } from '../../model/editorLanguage.ts';
import type { FileChange } from '../../protocol';
import { AgentChatInlineTool, type InlineToolDisclosures } from './AgentChatInlineTool.tsx';
import { CopyButton, HighlightedText, useHighlightedLines } from './agentChatParts.tsx';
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

/** "+42 −18". */
export function DiffCounts({ added, removed }: { added: number; removed: number }) {
  return (
    <>
      <span className="agent-chat-added">+{added}</span>{' '}
      <span className="agent-chat-removed">−{removed}</span>
    </>
  );
}

/** The filename stays short while the full path is available to assistive technology and on hover. */
export function DiffTool({
  id,
  change,
  disclosures,
  failed,
  onOpen,
}: {
  id: string;
  change: FileChange;
  disclosures: InlineToolDisclosures;
  failed: boolean;
  onOpen?: (() => void) | undefined;
}) {
  const rows = diffRows(change);
  const { added, removed } = diffRowCounts(rows);
  const verb = fileChangeVerb(change);
  const counts = lineCountLabels(added, removed);
  const status = failed ? [{ text: ', ' }, { text: '1 failed', tone: 'error' as const }] : [];
  const label = [{ text: `${verb} ${fileName(change.path)}` }, ...counts, ...status];
  const accessibleLabel = [{ text: `${verb} ${change.path}` }, ...counts, ...status]
    .map((part) => ('accessibleText' in part ? (part.accessibleText ?? part.text) : part.text))
    .join('');
  return (
    <AgentChatInlineTool
      id={id}
      disclosures={disclosures}
      label={label}
      accessibleLabel={accessibleLabel}
      title={change.path}
      testId="agent-chat-file-change"
    >
      <DiffToolDetail
        rows={rows}
        path={change.path}
        onOpen={change.kind === 'delete' ? undefined : onOpen}
      />
    </AgentChatInlineTool>
  );
}

function DiffToolDetail({
  rows,
  path,
  onOpen,
}: {
  rows: readonly DiffRow[];
  path: string;
  onOpen: (() => void) | undefined;
}) {
  const [showMore, setShowMore] = useState(false);
  const visible = diffPreview(rows, showMore);
  const remaining = rows.length - visible.length;
  return (
    <>
      {visible.length > 0 && <DiffLines rows={visible} path={path} />}
      <div className="agent-chat-diff-actions">
        {remaining > 0 && !showMore && (
          <button
            type="button"
            className="agent-chat-tool-action"
            onClick={() => {
              setShowMore(true);
            }}
          >
            {remaining} more {remaining === 1 ? 'line' : 'lines'}
          </button>
        )}
        {onOpen !== undefined && (
          <button type="button" className="agent-chat-tool-action" onClick={onOpen}>
            Open
          </button>
        )}
      </div>
    </>
  );
}
