// Fenced code in messages and diff previews shared by the transcript and approval cards.
import { fenceLanguage } from '../../model/agentChatFormat.ts';
import {
  diagnosticRows,
  diagnosticsBadge,
  diagnosticsListLabel,
} from '../../model/agentChatItems.ts';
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
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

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
        <QuietScrollLayer axis="x" />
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
  const label = [
    { text: `${verb} ${fileName(change.path)}`, accessibleText: `${verb} ${change.path}` },
    ...counts,
    ...status,
  ];
  const badge = diagnosticsBadge(change);
  const open = disclosures.open.get(id) ?? false;
  return (
    <AgentChatInlineTool
      id={id}
      disclosures={disclosures}
      label={label}
      title={change.path}
      testId="agent-chat-file-change"
      accessory={
        badge === null ? undefined : (
          <button
            type="button"
            className="agent-chat-diagnostics-badge"
            aria-label={badge.accessibleLabel}
            aria-expanded={open}
            onClick={() => {
              disclosures.toggle(id, false);
            }}
          >
            {badge.text}
          </button>
        )
      }
    >
      <DiffToolDetail
        id={`more:${id}`}
        disclosures={disclosures}
        rows={rows}
        path={change.path}
        onOpen={change.kind === 'delete' ? undefined : onOpen}
      />
      <Diagnostics change={change} />
    </AgentChatInlineTool>
  );
}

/** What the agent's language servers reported after the edit, errors first (OC-C). */
function Diagnostics({ change }: { change: FileChange }) {
  const rows = diagnosticRows(change);
  if (rows.length === 0) return null;
  return (
    <ul
      className="agent-chat-diagnostics"
      aria-label={diagnosticsListLabel(change)}
      data-testid="agent-chat-diagnostics"
    >
      {rows.map((row, index) => (
        <li key={index} data-severity={row.severity}>
          {row.location !== null && (
            <span className="agent-chat-diagnostic-location">{row.location}</span>
          )}
          <span className="agent-chat-diagnostic-message">{row.message}</span>
          {row.source !== null && (
            <span className="agent-chat-diagnostic-source">{row.source}</span>
          )}
        </li>
      ))}
    </ul>
  );
}

function DiffToolDetail({
  id,
  disclosures,
  rows,
  path,
  onOpen,
}: {
  id: string;
  disclosures: InlineToolDisclosures;
  rows: readonly DiffRow[];
  path: string;
  onOpen: (() => void) | undefined;
}) {
  const showMore = disclosures.open.get(id) === true;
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
              disclosures.toggle(id, false);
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
