import { describe, expect, it } from 'vitest';
import type { FileChange, Item, RuntimeRequest } from '../protocol';
import {
  deniedLine,
  diagnosticRows,
  diagnosticsBadge,
  diagnosticsListLabel,
  generatedImageLabel,
  generatedImageMime,
  hookFailed,
  hookLine,
  mcpQuestion,
  planCardState,
  subagentAccessibleLabel,
  subagentProgressLine,
  turnDiffSummary,
  webResultDomain,
  questionLine,
} from './agentChatItems.ts';

type Of<T extends Item['type']> = Extract<Item, { type: T }>;

const hook = (extra: Partial<Of<'hook'>> = {}): Of<'hook'> => ({
  id: 'h1',
  status: 'completed',
  type: 'hook',
  event: 'PreToolUse',
  name: 'Bash',
  output: 'lint-guard: passed',
  exit_code: 0,
  ...extra,
});

const change = (extra: Partial<FileChange> = {}): FileChange => ({
  path: '/w/crates/pu-cli/src/daemon_launch.rs',
  kind: 'modify',
  diff: '-a\n+b\n+c\n',
  ...extra,
});

const subagent = (extra: Partial<Of<'subagent'>> = {}): Of<'subagent'> => ({
  id: 's1',
  status: 'running',
  type: 'subagent',
  title: 'map the daemon restart path',
  agent: 'Explore',
  ...extra,
});

const question = (extra: Partial<RuntimeRequest> = {}): RuntimeRequest => ({
  id: 'r1',
  kind: 'question',
  title: 'Linear needs details',
  status: 'pending',
  questions: [
    { id: 'team', question: 'Team', options: [], multi_select: false, allow_custom: true },
  ],
  ...extra,
});

describe('hook rows', () => {
  it('given a hook that exited 0 should read "Hook PreToolUse:Bash" with "exit 0" and fold', () => {
    expect(hookLine(hook())).toEqual({
      title: 'Hook PreToolUse:Bash',
      meta: 'exit 0',
      accessibleLabel: 'Hook PreToolUse:Bash · exit 0',
      failed: false,
    });
    expect(hookFailed(hook())).toBe(false);
  });

  it('given a blocking hook (exit 2) should be amber and say it blocked', () => {
    const line = hookLine(hook({ event: 'PostToolUse', name: 'Edit', exit_code: 2 }));
    expect(line.meta).toBe('exit 2 · blocked');
    expect(line.failed).toBe(true);
    expect(line.accessibleLabel).toBe('Hook PostToolUse:Edit · exit 2');
  });

  it('given a hook without a name or exit code should name only its event', () => {
    const line = hookLine(hook({ event: 'Stop', name: '', exit_code: undefined as never }));
    expect(line).toEqual({
      title: 'Hook Stop',
      meta: null,
      accessibleLabel: 'Hook Stop',
      failed: false,
    });
  });

  it('given a hook outcome of error without an exit code should read failed', () => {
    const failing = hook({ outcome: 'error' });
    delete failing.exit_code;
    expect(hookLine(failing).meta).toBe('failed');
    expect(hookFailed(failing)).toBe(true);
  });

  it('given a non-zero exit other than 2 should be amber without "blocked"', () => {
    expect(hookLine(hook({ exit_code: 1 })).meta).toBe('exit 1');
  });
});

describe('permission denied rows', () => {
  it('given a denial with a target should read "Denied Bash · touch …"', () => {
    expect(
      deniedLine({
        id: 'd',
        status: 'completed',
        type: 'permission_denied',
        tool: 'Bash',
        input_summary: 'touch target/.daemon.lock',
        reason: 'Blocked by a rule in your settings: Bash(touch:*)',
      }),
    ).toEqual({
      tool: 'Bash',
      target: 'touch target/.daemon.lock',
      accessibleLabel: 'Denied Bash · touch target/.daemon.lock',
      reason: 'Blocked by a rule in your settings: Bash(touch:*)',
    });
  });

  it('given a denial without a target or reason should name only the tool', () => {
    expect(
      deniedLine({ id: 'd', status: 'completed', type: 'permission_denied', tool: 'Edit' }),
    ).toEqual({ tool: 'Edit', target: null, accessibleLabel: 'Denied Edit', reason: null });
  });
});

describe('diagnostics', () => {
  const diagnostics: FileChange['diagnostics'] = [
    { severity: 'warning', message: 'unused import', line: 3, column: 5, source: 'rustc' },
    { severity: 'error', message: 'mismatched types', line: 47, column: 24, source: 'rustc E0308' },
    { severity: 'error', message: 'cannot find value', line: 48, column: 34 },
    { severity: 'hint', message: 'consider borrowing' },
  ];

  it('given errors should badge only the errors', () => {
    expect(diagnosticsBadge(change({ diagnostics }))).toEqual({
      text: '2 errors',
      accessibleLabel: '2 errors after this edit. Show',
    });
  });

  it('given only warnings should show no badge', () => {
    expect(diagnosticsBadge(change({ diagnostics: diagnostics.slice(0, 1) }))).toBeNull();
    expect(diagnosticsBadge(change())).toBeNull();
  });

  it('given one error should say "1 error"', () => {
    expect(diagnosticsBadge(change({ diagnostics: diagnostics.slice(2, 3) }))?.text).toBe(
      '1 error',
    );
  });

  it('given diagnostics should list errors first by line, then warnings, then the rest', () => {
    expect(diagnosticRows(change({ diagnostics }))).toEqual([
      { severity: 'error', location: '47:24', message: 'mismatched types', source: 'rustc E0308' },
      { severity: 'error', location: '48:34', message: 'cannot find value', source: null },
      { severity: 'warning', location: '3:5', message: 'unused import', source: 'rustc' },
      { severity: 'hint', location: null, message: 'consider borrowing', source: null },
    ]);
  });

  it('given a line without a column should show the line alone', () => {
    expect(
      diagnosticRows(change({ diagnostics: [{ severity: 'error', message: 'm', line: 9 }] }))[0]
        ?.location,
    ).toBe('9');
  });

  it('given diagnostics should name the list by counts and file', () => {
    expect(diagnosticsListLabel(change({ diagnostics }))).toBe(
      '2 errors, 1 warning and 1 note in daemon_launch.rs',
    );
    expect(diagnosticsListLabel(change({ diagnostics: diagnostics.slice(0, 1) }))).toBe(
      '1 warning in daemon_launch.rs',
    );
    expect(diagnosticsListLabel(change({ diagnostics: diagnostics.slice(3) }))).toBe(
      '1 note in daemon_launch.rs',
    );
  });
});

describe('changes in this turn', () => {
  it('given three files should count files and lines', () => {
    const summary = turnDiffSummary([
      change({ path: 'a.rs', diff: '+1\n+2\n-3\n' }),
      change({ path: 'b.rs', kind: 'add', diff: '+x\n' }),
      change({ path: 'c.rs', diff: '-y\n' }),
    ]);
    expect(summary).toEqual({
      files: 3,
      added: 3,
      removed: 2,
      title: 'Changes in this turn · 3 files',
      accessibleLabel: 'Changes in this turn · 3 files +3 −2',
    });
  });

  it('given one file should say "1 file"', () => {
    expect(turnDiffSummary([change()]).title).toBe('Changes in this turn · 1 file');
  });
});

describe('subagent progress', () => {
  it('given live progress should show tokens, tool uses and the last tool', () => {
    expect(
      subagentProgressLine(
        subagent({ progress: { tokens: 18_400, tool_uses: 9, last_tool: 'Grep' } }),
        true,
      ),
    ).toBe('18.4k tokens · 9 tool uses · Grep');
  });

  it('given a finished subagent should drop the last tool', () => {
    expect(
      subagentProgressLine(
        subagent({
          status: 'completed',
          progress: { tokens: 31_200, tool_uses: 1, last_tool: 'Read' },
        }),
        false,
      ),
    ).toBe('31.2k tokens · 1 tool use');
  });

  it('given no progress should show nothing', () => {
    expect(subagentProgressLine(subagent(), true)).toBeNull();
    expect(subagentProgressLine(subagent({ progress: {} }), true)).toBeNull();
  });

  it('given a summary and nothing else should show the summary', () => {
    expect(subagentProgressLine(subagent({ progress: { summary: 'Reading the CLI' } }), true)).toBe(
      'Reading the CLI',
    );
  });

  it('should name a running subagent and a finished one with its spoken duration', () => {
    expect(subagentAccessibleLabel('Explore agent, map it', true, null)).toBe(
      'Explore agent, map it, running',
    );
    expect(subagentAccessibleLabel('Explore agent, map it', false, 134_000)).toBe(
      'Explore agent, map it, finished, 2 minutes 14 seconds',
    );
    expect(subagentAccessibleLabel('Explore agent', false, 1_000)).toBe(
      'Explore agent, finished, 1 second',
    );
    expect(subagentAccessibleLabel('Explore agent', false, null)).toBe('Explore agent, finished');
  });
});

describe('web results and images', () => {
  it('should show a result by its domain without www', () => {
    expect(webResultDomain('https://www.example.com/a/b')).toBe('example.com');
    expect(webResultDomain('https://developer.apple.com/forums/')).toBe('developer.apple.com');
    expect(webResultDomain('not a url')).toBe('not a url');
  });

  it('should label a generated image by its revised prompt', () => {
    const image: Of<'generated_image'> = {
      id: 'i',
      status: 'completed',
      type: 'generated_image',
      path: '/x/a.gif',
      prompt: 'a diagram',
      revised_prompt: 'A clean flow diagram',
    };
    expect(generatedImageLabel(image)).toBe('Generated image: A clean flow diagram. Enlarge');
    expect(generatedImageLabel({ ...image, revised_prompt: undefined as never })).toBe(
      'Generated image: a diagram. Enlarge',
    );
    expect(generatedImageLabel({ id: 'i', status: 'completed', type: 'generated_image' })).toBe(
      'Generated image. Enlarge',
    );
    expect(generatedImageMime(image)).toBe('image/gif');
    expect(generatedImageMime({ ...image, path: '/x/a.PNG' })).toBe('image/png');
    expect(generatedImageMime({ id: 'i', status: 'completed', type: 'generated_image' })).toBe(
      'image/png',
    );
  });
});

describe('MCP questions', () => {
  it('given a question from an MCP server should be a form', () => {
    expect(mcpQuestion(question({ server: 'linear', detail: 'Which team?' }))).toEqual({
      kind: 'form',
      server: 'linear',
      title: 'Linear needs details',
      message: 'Which team?',
    });
  });

  it('given a page to open should be a sign-in link', () => {
    expect(
      mcpQuestion(
        question({ server: 'github', url: 'https://github.com/login/oauth/authorize?x=1' }),
      )?.kind,
    ).toBe('url');
  });

  it('given a Codex page to open (a tool request with a URL) should be a sign-in link', () => {
    const codex = question({ kind: 'tool', server: 'github', url: 'https://github.com/login' });
    expect(mcpQuestion(codex)?.kind).toBe('url');
  });

  it('given a question without a server or an approval should not be an MCP question', () => {
    expect(mcpQuestion(question())).toBeNull();
    expect(mcpQuestion(question({ kind: 'tool', server: 'linear' }))).toBeNull();
  });

  it('should fold each outcome into the quiet line the transcript keeps', () => {
    const outcome = (extra: Partial<Of<'question'>>): Of<'question'> => ({
      id: 'question:q1',
      status: 'completed',
      type: 'question',
      title: 'Linear needs details',
      outcome: 'answered',
      ...extra,
    });
    expect(questionLine(outcome({ server: 'linear', summary: 'Engine, High' }))).toBe(
      'Sent to linear · Engine, High',
    );
    expect(questionLine(outcome({ server: 'linear' }))).toBe('Sent to linear');
    expect(questionLine(outcome({ server: 'linear', outcome: 'declined' }))).toBe(
      'Declined linear’s request',
    );
    expect(questionLine(outcome({ server: 'linear', outcome: 'cancelled' }))).toBe(
      'Cancelled linear’s request',
    );
    expect(questionLine(outcome({ server: 'github', page: true }))).toBe('Signed in to github');
    expect(questionLine(outcome({ server: 'github', page: true, outcome: 'cancelled' }))).toBe(
      'Sign-in cancelled · github',
    );
    expect(questionLine(outcome({ server: 'github', page: true, outcome: 'declined' }))).toBe(
      'Declined github’s request',
    );
    expect(questionLine(outcome({ summary: 'cargo test -p pu-engine' }))).toBe(
      'Answered · cargo test -p pu-engine',
    );
    expect(questionLine(outcome({}))).toBe('Answered');
    expect(questionLine(outcome({ outcome: 'declined' }))).toBe('Declined the question');
    expect(questionLine(outcome({ outcome: 'cancelled' }))).toBe('Cancelled the question');
  });
});

describe('the plan card', () => {
  const plan: Of<'plan_proposal'> = {
    id: 'p1',
    status: 'completed',
    type: 'plan_proposal',
    text: '1. Read\n2. Fix',
  };
  const user: Item = {
    id: 'u2',
    status: 'completed',
    type: 'user_message',
    text: 'Implement the plan.',
  };

  it('given the newest plan with nothing after it should offer its buttons', () => {
    expect(planCardState([plan], plan, { canImplement: true, running: false })).toBe('open');
  });

  it('given a message after it should collapse to a Plan line', () => {
    expect(planCardState([plan, user], plan, { canImplement: true, running: false })).toBe(
      'collapsed',
    );
  });

  it('given a newer plan should collapse the older one', () => {
    const newer = { ...plan, id: 'p2' };
    expect(planCardState([plan, newer], plan, { canImplement: true, running: false })).toBe(
      'collapsed',
    );
  });

  it('given a running turn or no implement capability should show the plan without buttons', () => {
    expect(planCardState([plan], plan, { canImplement: true, running: true })).toBe('plain');
    expect(planCardState([plan], plan, { canImplement: false, running: false })).toBe('plain');
  });
});
