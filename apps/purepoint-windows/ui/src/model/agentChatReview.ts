// Codex review (CP04; CX-D, decisions 15–17): the Review… picker's sources (uncommitted changes,
// branches, this branch's commits) read from git, the "Reviewing …" line, and findings parsed
// from Codex's result text ("- [P1] title — path:a-b" with an indented body). Pure.
import type { ReviewSources, ReviewTarget, Snapshot } from '../protocol';
import { plural } from './agentChatFormat.ts';
import { relativeToRoot } from './agentChatTranscript.ts';

// MARK: - Sources

export interface UncommittedSummary {
  readonly files: number;
  readonly added: number;
  readonly removed: number;
}

/** `git diff --numstat` totals; a binary file counts as a file with no lines. */
export function parseNumstat(stdout: string): UncommittedSummary {
  let files = 0;
  let added = 0;
  let removed = 0;
  for (const line of stdout.split('\n')) {
    const [plus, minus, path] = line.split('\t');
    if (path === undefined || path === '') continue;
    files += 1;
    added += Number.parseInt(plus ?? '', 10) || 0;
    removed += Number.parseInt(minus ?? '', 10) || 0;
  }
  return { files, added, removed };
}

/** "3 files +42 −9", or "No changes". */
export function uncommittedText(summary: UncommittedSummary): string {
  if (summary.files === 0) return 'No changes';
  return `${plural(summary.files, 'file', 'files')} +${String(summary.added)} −${String(summary.removed)}`;
}

/** Local and remote branch names from `git for-each-ref --format=%(refname:short)`. */
export function parseBranches(stdout: string): string[] {
  const names = stdout
    .split('\n')
    .map((line) => line.trim())
    .filter((name) => name !== '' && !name.endsWith('/HEAD') && name !== 'HEAD');
  return [...new Set(names)];
}

/** The branches to offer, the recorded base first (decision: it is the default). */
export function baseBranchChoices(branches: readonly string[], recorded: string | null): string[] {
  if (recorded === null || recorded === '') return [...branches];
  return [recorded, ...branches.filter((branch) => branch !== recorded)];
}

export interface Commit {
  readonly sha: string;
  readonly short: string;
  readonly title: string;
  /** Who wrote it, when the daemon says. */
  readonly author?: string;
  /** Commit time in ms. */
  readonly at: number;
}

/** The git log format `parseCommits` reads: sha, subject, commit time, unit-separated. */
export const COMMIT_FORMAT = '--format=%H%x1f%s%x1f%ct';

export function parseCommits(stdout: string): Commit[] {
  return stdout.split('\n').flatMap((line) => {
    const [sha, title, time] = line.split('\u001f');
    if (sha === undefined || sha.trim() === '' || title === undefined) return [];
    return [{ sha: sha.trim(), short: sha.trim().slice(0, 7), title, at: Number(time) * 1000 }];
  });
}

/** Commits whose title contains the query, or whose sha starts with it; case-insensitive. */
export function filterCommits(commits: readonly Commit[], query: string): Commit[] {
  const needle = query.trim().toLowerCase();
  if (needle === '') return [...commits];
  return commits.filter(
    (commit) => commit.sha.startsWith(needle) || commit.title.toLowerCase().includes(needle),
  );
}

/** What the Review… picker offers: from the daemon (`conversation_review_sources`), or git. */
export interface PickerSources {
  /** Null when git could not say. */
  readonly uncommitted: UncommittedSummary | null;
  /** The worktree's recorded base as the daemon reports it; absent when only git was asked. */
  readonly base?: string | null;
  readonly branches: readonly string[];
  /** This branch's commits, newest first. */
  readonly commits: readonly Commit[];
}

/** The daemon's review sources (protocol 20) as the picker's. */
export function sourcesFromDaemon(sources: ReviewSources): PickerSources {
  return {
    uncommitted: sources.uncommitted,
    base: sources.base_branch ?? null,
    branches: sources.branches,
    commits: sources.commits.map((commit) => ({
      sha: commit.sha,
      short: commit.sha.slice(0, 7),
      title: commit.title,
      author: commit.author,
      at: commit.at_ms,
    })),
  };
}

// MARK: - Running

/**
 * What the running turn reviews: its user message's `review` target, which the Codex driver sets
 * for `/review` and the review action. Null for any other turn or none running. The same rule
 * as the Apple apps, read from the transcript so it survives a reload.
 */
export function runningReview(snapshot: Snapshot | null): ReviewTarget | null {
  const turn = snapshot?.turn;
  if (snapshot == null || turn?.status !== 'running') return null;
  const message = snapshot.items.find(
    (item) => item.type === 'user_message' && item.turn_id === turn.id,
  );
  return message?.type === 'user_message' ? (message.review ?? null) : null;
}

/** The line and pill text while a review runs: "Reviewing changes against 'main'". */
export function reviewingText(target: ReviewTarget): string {
  switch (target.type) {
    case 'uncommitted':
      return 'Reviewing uncommitted changes';
    case 'base_branch':
      return `Reviewing changes against '${target.branch}'`;
    case 'commit':
      return `Reviewing commit ${target.sha.slice(0, 7)}${target.title === undefined ? '' : `: ${target.title}`}`;
    case 'custom':
      return 'Reviewing with your instructions';
  }
}

// MARK: - Findings

export interface ReviewFinding {
  /** 0–3 from "[P1]"; null when Codex gave none. */
  readonly priority: number | null;
  readonly title: string;
  readonly path: string;
  readonly start: number;
  readonly end: number | null;
  /** The finding's own text, under its line. */
  readonly body: string;
}

export interface ReviewResult {
  /** Codex's overall explanation, before the findings. */
  readonly explanation: string;
  readonly findings: readonly ReviewFinding[];
}

const FINDING = /^\s*[-*]\s+(?:\[P([0-3])\]\s+)?(.+?)\s+(?:—|–|--)\s+(\S.*?):(\d+)(?:-(\d+))?\s*$/;
const HEADING = /^\s*(?:full\s+)?review comments?:\s*$/i;

/**
 * Codex's review as structured findings, or null when the text has none (it then shows as
 * ordinary agent text).
 */
export function parseReview(text: string): ReviewResult | null {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  const findings: ReviewFinding[] = [];
  const explanation: string[] = [];
  let current: { finding: Omit<ReviewFinding, 'body'>; body: string[] } | null = null;
  const flush = () => {
    if (current === null) return;
    findings.push({ ...current.finding, body: dedent(current.body).trim() });
    current = null;
  };
  for (const line of lines) {
    const match = FINDING.exec(line);
    if (match !== null) {
      flush();
      current = {
        finding: {
          priority: match[1] === undefined ? null : Number(match[1]),
          title: (match[2] ?? '').trim(),
          path: (match[3] ?? '').trim(),
          start: Number(match[4]),
          end: match[5] === undefined ? null : Number(match[5]),
        },
        body: [],
      };
    } else if (current !== null) {
      current.body.push(line);
    } else if (!HEADING.test(line)) {
      explanation.push(line);
    }
  }
  flush();
  if (findings.length === 0) return null;
  return { explanation: explanation.join('\n').trim(), findings };
}

function dedent(lines: readonly string[]): string {
  const indents = lines
    .filter((line) => line.trim() !== '')
    .map((line) => /^\s*/.exec(line)?.[0].length ?? 0);
  const cut = indents.length === 0 ? 0 : Math.min(...indents);
  return lines.map((line) => line.slice(cut)).join('\n');
}

/** "daemon_launch.rs:47-49" style location, relative to the worktree. */
export function findingLocation(finding: ReviewFinding, root: string | null): string {
  const path = relativeToRoot(finding.path, root);
  const lines =
    finding.end === null || finding.end === finding.start
      ? String(finding.start)
      : `${String(finding.start)}-${String(finding.end)}`;
  return `${path}:${lines}`;
}

/** "P1, Restart races the attach, crates/x.rs line 47". */
export function findingAccessibleLabel(finding: ReviewFinding, root: string | null): string {
  const priority = finding.priority === null ? '' : `P${String(finding.priority)}, `;
  return `${priority}${finding.title}, ${relativeToRoot(finding.path, root)} line ${String(finding.start)}`;
}

/** "Review · 4 findings", read aloud as "Review, 4 findings" (as the Apple card). */
export function reviewHeading(result: ReviewResult): { text: string; accessibleLabel: string } {
  const count = plural(result.findings.length, 'finding', 'findings');
  return { text: `Review · ${count}`, accessibleLabel: `Review, ${count}` };
}
