import { describe, expect, it } from 'vitest';
import type { Item, Snapshot } from '../protocol';
import {
  baseBranchChoices,
  filterCommits,
  findingAccessibleLabel,
  findingLocation,
  parseBranches,
  parseCommits,
  parseNumstat,
  parseReview,
  reviewHeading,
  reviewingText,
  runningReview,
  sourcesFromDaemon,
  uncommittedText,
} from './agentChatReview.ts';
import { ageText } from './agentChatFormat.ts';

describe('review sources', () => {
  it('should total numstat lines, counting binary files without lines', () => {
    const summary = parseNumstat('12\t3\ta.rs\n-\t-\tlogo.png\n30\t6\tb.rs\n');
    expect(summary).toEqual({ files: 3, added: 42, removed: 9 });
    expect(uncommittedText(summary)).toBe('3 files +42 −9');
    expect(uncommittedText(parseNumstat(''))).toBe('No changes');
  });

  it('should list branches once, without HEAD pointers, the recorded base first', () => {
    const branches = parseBranches('main\npu/driver-gaps\norigin/HEAD\norigin/main\nmain\n');
    expect(branches).toEqual(['main', 'pu/driver-gaps', 'origin/main']);
    expect(baseBranchChoices(branches, 'pu/driver-gaps')).toEqual([
      'pu/driver-gaps',
      'main',
      'origin/main',
    ]);
    expect(baseBranchChoices(branches, 'origin/feature')).toEqual([
      'origin/feature',
      'main',
      'pu/driver-gaps',
      'origin/main',
    ]);
    expect(baseBranchChoices(branches, null)).toEqual(branches);
  });

  it('should read commits and search them by title or sha prefix', () => {
    const commits = parseCommits(
      'abc1234def\u001ffix(cli): defer to the app\u001f1700000000\n9f8e7d6\u001fdocs: notes\u001f1700000100\n',
    );
    expect(commits[0]).toEqual({
      sha: 'abc1234def',
      short: 'abc1234',
      title: 'fix(cli): defer to the app',
      at: 1_700_000_000_000,
    });
    expect(filterCommits(commits, 'DEFER').map((c) => c.short)).toEqual(['abc1234']);
    expect(filterCommits(commits, '9f8e').map((c) => c.short)).toEqual(['9f8e7d6']);
    expect(filterCommits(commits, ' ')).toHaveLength(2);
    expect(filterCommits(commits, 'nothing')).toEqual([]);
  });

  it('should give ages as Sessions does', () => {
    const now = Date.UTC(2026, 11, 7, 12);
    expect(ageText(now - 20_000, now)).toBe('now');
    expect(ageText(now - 40 * 60_000, now)).toBe('40 min ago');
    expect(ageText(now - 2 * 3_600_000, now)).toBe('2 h ago');
    expect(ageText(now - 26 * 3_600_000, now)).toBe('Yesterday');
    expect(ageText(now - 3 * 86_400_000, now)).toBe('3 days ago');
    expect(ageText(Date.UTC(2026, 10, 20, 12), now)).toMatch(/Nov/);
  });
});

describe('sourcesFromDaemon', () => {
  it('should map the daemon’s review sources onto the picker’s, the recorded base first', () => {
    const sources = sourcesFromDaemon({
      uncommitted: { files: 3, added: 42, removed: 9 },
      base_branch: 'pu/driver-gaps',
      branches: ['main', 'pu/driver-gaps', 'origin/main'],
      commits: [
        {
          sha: 'abc1234def5678',
          title: 'fix(cli): defer to the app',
          author: 'Ada',
          at_ms: 1_700_000_000_000,
        },
      ],
    });
    expect(sources).toEqual({
      uncommitted: { files: 3, added: 42, removed: 9 },
      base: 'pu/driver-gaps',
      branches: ['main', 'pu/driver-gaps', 'origin/main'],
      commits: [
        {
          sha: 'abc1234def5678',
          short: 'abc1234',
          title: 'fix(cli): defer to the app',
          author: 'Ada',
          at: 1_700_000_000_000,
        },
      ],
    });
    expect(
      sourcesFromDaemon({
        uncommitted: { files: 0, added: 0, removed: 0 },
        branches: [],
        commits: [],
      }).base,
    ).toBeNull();
  });
});

describe('reviewing', () => {
  it('should say what is being reviewed', () => {
    expect(reviewingText({ type: 'uncommitted' })).toBe('Reviewing uncommitted changes');
    expect(reviewingText({ type: 'base_branch', branch: 'pu/driver-gaps' })).toBe(
      "Reviewing changes against 'pu/driver-gaps'",
    );
    expect(reviewingText({ type: 'commit', sha: 'abc1234def', title: 'fix it' })).toBe(
      'Reviewing commit abc1234: fix it',
    );
    expect(reviewingText({ type: 'commit', sha: 'abc1234def' })).toBe('Reviewing commit abc1234');
    expect(reviewingText({ type: 'custom', instructions: 'look at errors' })).toBe(
      'Reviewing with your instructions',
    );
  });
});

describe('runningReview', () => {
  const target = { type: 'base_branch', branch: 'main' } as const;
  const message = (turn: string, review?: typeof target): Item => ({
    id: `u-${turn}`,
    turn_id: turn,
    status: 'completed',
    type: 'user_message',
    text: '/review',
    ...(review === undefined ? {} : { review }),
  });
  const snapshot = (status: 'running' | 'completed', items: Item[]): Snapshot => ({
    schema_version: 1,
    agent_id: 'ag-1',
    revision: 1,
    thread: { driver: 'codex' },
    capabilities: {
      streaming: true,
      interrupt: true,
      approvals: true,
      questions: true,
      resume: true,
    },
    turn: { id: 't2', status, acknowledged: true, started_at_ms: 1 },
    items,
    requests: [],
  });

  it('given a running turn whose message is a review should give its target', () => {
    expect(runningReview(snapshot('running', [message('t1'), message('t2', target)]))).toEqual(
      target,
    );
  });

  it('given an ordinary running turn, a finished review or an earlier review should give none', () => {
    expect(runningReview(snapshot('running', [message('t1', target), message('t2')]))).toBeNull();
    expect(runningReview(snapshot('completed', [message('t2', target)]))).toBeNull();
    expect(runningReview(null)).toBeNull();
  });
});

describe('review findings', () => {
  const text = [
    'The change defers the restart, but two paths still race.',
    '',
    'Full review comments:',
    '',
    '- [P1] Restart races the attach — /w/crates/pu-cli/src/daemon_launch.rs:47-49',
    '  The CLI can still relaunch before the app writes its marker.',
    '',
    '  Check the marker first.',
    '- [P3] Typo in the log line — /w/crates/pu-engine/src/attach.rs:12',
    '  "attachd" should be "attached".',
  ].join('\n');

  it('should parse each finding with its priority, location and body', () => {
    const result = parseReview(text);
    expect(result?.explanation).toBe('The change defers the restart, but two paths still race.');
    expect(result?.findings).toEqual([
      {
        priority: 1,
        title: 'Restart races the attach',
        path: '/w/crates/pu-cli/src/daemon_launch.rs',
        start: 47,
        end: 49,
        body: 'The CLI can still relaunch before the app writes its marker.\n\nCheck the marker first.',
      },
      {
        priority: 3,
        title: 'Typo in the log line',
        path: '/w/crates/pu-engine/src/attach.rs',
        start: 12,
        end: null,
        body: '"attachd" should be "attached".',
      },
    ]);
    expect(result === null ? null : reviewHeading(result)).toEqual({
      text: 'Review · 2 findings',
      accessibleLabel: 'Review, 2 findings',
    });
  });

  it('should label and locate a finding relative to the worktree', () => {
    const finding = parseReview(text)?.findings[0];
    if (finding === undefined) throw new Error('no finding');
    expect(findingLocation(finding, '/w')).toBe('crates/pu-cli/src/daemon_launch.rs:47-49');
    expect(findingAccessibleLabel(finding, '/w')).toBe(
      'P1, Restart races the attach, crates/pu-cli/src/daemon_launch.rs line 47',
    );
    expect(findingAccessibleLabel({ ...finding, priority: null }, null)).toBe(
      'Restart races the attach, /w/crates/pu-cli/src/daemon_launch.rs line 47',
    );
  });

  it('given a finding without a priority or with an en dash should still parse it', () => {
    expect(parseReview('- Missing check – src/a.rs:3')?.findings[0]).toMatchObject({
      priority: null,
      title: 'Missing check',
      path: 'src/a.rs',
      start: 3,
    });
  });

  it('given text without findings should leave it as ordinary text', () => {
    expect(parseReview('Looks good to me.\n\n- a list item\n- another')).toBeNull();
  });
});
