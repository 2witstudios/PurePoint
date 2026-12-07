// Codex review (CP04; CX-D): the Review… dialog that picks a target (uncommitted changes, the base
// branch with the recorded base preselected, one of this branch's commits, or custom
// instructions) and the result's findings as structured rows. The logic is model/agentChatReview.
import { type KeyboardEvent, useEffect, useId, useRef, useState } from 'react';
import {
  baseBranchChoices,
  type Commit,
  filterCommits,
  findingAccessibleLabel,
  findingLocation,
  type ReviewFinding,
  type ReviewResult,
  reviewHeading,
  uncommittedText,
  type PickerSources,
} from '../../model/agentChatReview.ts';
import { ageText } from '../../model/agentChatFormat.ts';
import type { ReviewTarget } from '../../protocol';
import { ChatIcon } from './agentChatParts.tsx';
import { ChatMarkdown } from './ChatMarkdown.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

export type ReviewSources = PickerSources;

type Kind = ReviewTarget['type'];

const KINDS: readonly { readonly kind: Kind; readonly label: string }[] = [
  { kind: 'uncommitted', label: 'Uncommitted changes' },
  { kind: 'base_branch', label: 'Against base branch' },
  { kind: 'commit', label: 'A commit' },
  { kind: 'custom', label: 'Custom instructions' },
];

const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** The Review… dialog. Esc or Cancel closes it and returns focus to what opened it. */
export function ReviewDialog({
  recordedBase,
  loadSources,
  waits,
  now,
  onStart,
  onClose,
}: {
  recordedBase: string | null;
  loadSources: () => Promise<ReviewSources>;
  /** A turn runs: Codex refuses `/review` until it ends (decision 17). */
  waits: boolean;
  now: number;
  /** Resolves true once the review started. */
  onStart: (target: ReviewTarget) => Promise<boolean>;
  onClose: () => void;
}) {
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const [opener] = useState(() =>
    document.activeElement instanceof HTMLElement ? document.activeElement : null,
  );
  const [sources, setSources] = useState<ReviewSources | null>(null);
  const initialKind: Kind = recordedBase === null ? 'uncommitted' : 'base_branch';
  const [kind, setKind] = useState<Kind>(initialKind);
  const [branch, setBranch] = useState<string | null>(recordedBase);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const [commit, setCommit] = useState<Commit | null>(null);
  const [instructions, setInstructions] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    void loadSources().then((loaded) => {
      if (!live) return;
      setSources(loaded);
      // The daemon's recorded base wins, unless the person already chose something else.
      const base = loaded.base;
      if (base != null && base !== recordedBase) {
        setKind((current) => (current === initialKind ? 'base_branch' : current));
        setBranch((current) => (current === recordedBase ? base : current));
      }
    });
    return () => {
      live = false;
    };
  }, [loadSources, recordedBase, initialKind]);

  useEffect(() => {
    dialog.current?.querySelector<HTMLInputElement>('input[type="radio"]:checked')?.focus();
  }, []);

  const close = () => {
    onClose();
    opener?.focus();
  };

  const base = sources?.base === undefined ? recordedBase : sources.base;
  const branches = baseBranchChoices(sources?.branches ?? [], base);
  const chosenBranch = branch ?? branches[0] ?? null;
  const commits = filterCommits(sources?.commits ?? [], query);
  const activeCommit = commits[Math.min(active, commits.length - 1)];
  const target: ReviewTarget | null =
    kind === 'uncommitted'
      ? { type: 'uncommitted' }
      : kind === 'base_branch'
        ? chosenBranch === null
          ? null
          : { type: 'base_branch', branch: chosenBranch }
        : kind === 'commit'
          ? commit === null
            ? null
            : { type: 'commit', sha: commit.sha, title: commit.title }
          : instructions.trim() === ''
            ? null
            : { type: 'custom', instructions: instructions.trim() };

  const start = async () => {
    if (target === null || waits || busy) return;
    setBusy(true);
    const started = await onStart(target);
    setBusy(false);
    if (started) close();
  };

  const onDialogKey = (event: KeyboardEvent) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (event.key !== 'Tab') return;
    const focusable = [...(dialog.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])];
    const first = focusable[0];
    const last = focusable.at(-1);
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last?.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first?.focus();
    }
  };

  const onSearchKey = (event: KeyboardEvent) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      setActive((index) => Math.min(commits.length - 1, index + 1));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setActive((index) => Math.max(0, index - 1));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (activeCommit !== undefined) setCommit(activeCommit);
    }
  };

  const optionId = (sha: string) => `${id}-commit-${sha}`;

  return (
    <div className="agent-chat-modal-backdrop">
      <div
        ref={dialog}
        className="agent-chat-review"
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        data-testid="agent-chat-review"
        onKeyDown={onDialogKey}
      >
        <div className="agent-chat-popover-title" id={`${id}-title`}>
          Review
        </div>
        <div className="agent-chat-review-targets" role="radiogroup" aria-label="Review target">
          {KINDS.map((option) => (
            <div key={option.kind} className="agent-chat-review-target">
              <label className="agent-chat-choice" data-picked={kind === option.kind}>
                <input
                  type="radio"
                  name={`${id}-target`}
                  checked={kind === option.kind}
                  onChange={() => {
                    setKind(option.kind);
                  }}
                />
                <span className="agent-chat-choice-text">
                  <span className="agent-chat-choice-label">{option.label}</span>
                  {option.kind === 'uncommitted' && (
                    <span className="agent-chat-choice-detail">
                      {sources === null
                        ? 'Loading…'
                        : sources.uncommitted === null
                          ? 'Unavailable'
                          : uncommittedText(sources.uncommitted)}
                    </span>
                  )}
                </span>
              </label>
              {option.kind === 'base_branch' && kind === 'base_branch' && (
                <label className="agent-chat-review-field">
                  <span>Base branch</span>
                  <select
                    className="agent-chat-option-select"
                    value={chosenBranch ?? ''}
                    onChange={(event) => {
                      setBranch(event.target.value);
                    }}
                  >
                    {branches.map((name) => (
                      <option key={name} value={name}>
                        {name === base ? `${name} (recorded base)` : name}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {option.kind === 'commit' && kind === 'commit' && (
                <div className="agent-chat-review-commits">
                  <input
                    type="text"
                    className="agent-chat-something-else"
                    role="combobox"
                    aria-label="Search commits"
                    aria-expanded="true"
                    aria-controls={`${id}-commits`}
                    aria-activedescendant={
                      activeCommit === undefined ? undefined : optionId(activeCommit.sha)
                    }
                    placeholder="Search commits"
                    value={query}
                    onChange={(event) => {
                      setQuery(event.target.value);
                      setActive(0);
                    }}
                    onKeyDown={onSearchKey}
                  />
                  <ul id={`${id}-commits`} role="listbox" aria-label="Recent commits">
                    {commits.map((entry, index) => (
                      <li
                        key={entry.sha}
                        id={optionId(entry.sha)}
                        role="option"
                        aria-selected={commit?.sha === entry.sha}
                        data-active={index === active}
                        onClick={() => {
                          setActive(index);
                          setCommit(entry);
                        }}
                      >
                        <code>{entry.short}</code>
                        <span className="agent-chat-review-commit-title">{entry.title}</span>
                        <span className="agent-chat-review-commit-age">
                          {ageText(entry.at, now)}
                        </span>
                      </li>
                    ))}
                  </ul>
                  {sources !== null && commits.length === 0 && (
                    <div className="agent-chat-choice-detail">No matching commits</div>
                  )}
                </div>
              )}
              {option.kind === 'custom' && kind === 'custom' && (
                <textarea
                  className="agent-chat-review-instructions"
                  aria-label="Review instructions"
                  rows={3}
                  value={instructions}
                  onChange={(event) => {
                    setInstructions(event.target.value);
                  }}
                />
              )}
            </div>
          ))}
        </div>
        <div className="agent-chat-approval-buttons">
          {waits && (
            <span className="agent-chat-choice-detail" id={`${id}-waits`}>
              After this turn
            </span>
          )}
          <span className="agent-chat-spacer" />
          <button type="button" className="agent-chat-approval-button" onClick={close}>
            Cancel
          </button>
          <button
            type="button"
            className="agent-chat-approval-button"
            data-role="primary"
            disabled={target === null || waits || busy}
            aria-describedby={waits ? `${id}-waits` : undefined}
            onClick={() => {
              void start();
            }}
          >
            Start review
          </button>
        </div>
      </div>
    </div>
  );
}

// MARK: - Result

function Finding({
  finding,
  root,
  openFile,
}: {
  finding: ReviewFinding;
  root: string | null;
  openFile: ((path: string) => void) | undefined;
}) {
  const [open, setOpen] = useState(false);
  const location = findingLocation(finding, root);
  return (
    <li className="agent-chat-finding">
      <button
        type="button"
        className="agent-chat-tool-line"
        aria-label={findingAccessibleLabel(finding, root)}
        aria-expanded={open}
        onClick={() => {
          setOpen((value) => !value);
        }}
      >
        {finding.priority !== null && (
          <span className="agent-chat-priority" data-priority={finding.priority}>
            P{finding.priority}
          </span>
        )}
        <span className="agent-chat-tool-label">{finding.title}</span>
        <span className="agent-chat-tool-target">{location}</span>
        <ChatIcon name={open ? 'chevronDown' : 'chevronRight'} size={10} strokeWidth={2} />
      </button>
      {open && (
        <div className="agent-chat-tool-detail">
          {finding.body !== '' && (
            <div className="agent-chat-plan-text">
              <ChatMarkdown text={finding.body} />
            </div>
          )}
          {openFile !== undefined && (
            <button
              type="button"
              className="agent-chat-tool-action"
              aria-label={`Open ${location}`}
              onClick={() => {
                openFile(finding.path);
              }}
            >
              {location}
            </button>
          )}
        </div>
      )}
    </li>
  );
}

/** "Review · 4 findings", the explanation, and each finding opening in place. */
export function ReviewFindings({
  result,
  raw,
  root,
  openFile,
}: {
  result: ReviewResult;
  /** Codex's own text, under "Parsed from Codex’s result". */
  raw: string;
  root: string | null;
  openFile: ((path: string) => void) | undefined;
}) {
  const [showRaw, setShowRaw] = useState(false);
  const heading = reviewHeading(result);
  return (
    <div className="agent-chat-review-result" data-testid="agent-chat-review-result">
      <div
        className="agent-chat-review-heading"
        role="heading"
        aria-level={3}
        aria-label={heading.accessibleLabel}
      >
        {heading.text}
      </div>
      {result.explanation !== '' && (
        <div className="agent-chat-text">
          <ChatMarkdown text={result.explanation} />
        </div>
      )}
      <ul className="agent-chat-findings" aria-label="Findings">
        {result.findings.map((finding, index) => (
          <Finding key={index} finding={finding} root={root} openFile={openFile} />
        ))}
      </ul>
      <button
        type="button"
        className="agent-chat-tool-line"
        aria-expanded={showRaw}
        onClick={() => {
          setShowRaw((value) => !value);
        }}
      >
        <span className="agent-chat-tool-label">Parsed from Codex’s result</span>
        <ChatIcon name={showRaw ? 'chevronDown' : 'chevronRight'} size={10} strokeWidth={2} />
      </button>
      {showRaw && (
        <pre className="agent-chat-activity-output">
          <QuietScrollLayer axis="both" />
          {raw}
        </pre>
      )}
    </div>
  );
}
