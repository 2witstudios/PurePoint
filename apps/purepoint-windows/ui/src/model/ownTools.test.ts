import { describe, expect, it } from 'vitest';
import type { OwnTool } from '../protocol';
import {
  canFetch,
  commandLine,
  draftSecrets,
  fetchCommand,
  hasSecret,
  newTool,
  placeFor,
  referencedSecrets,
  runsLine,
  secretHint,
  splitCommand,
  suggestedName,
  toolDraft,
  toolNote,
  toolTrouble,
  toolVersion,
  withDraft,
  type ToolPlace,
} from './ownTools.ts';
import { toolInfo, webTool } from '../state/ownTools.fixtures.ts';

const files: OwnTool = {
  name: 'files',
  runs: { kind: 'server', command: 'npx', args: ['-y', '@acme/files'], env: ['A', 'B'] },
};

describe('a command line', () => {
  it('should part at spaces, keep quoted parts whole, and leave backslashes alone', () => {
    expect(splitCommand(' npx -y  @acme/files "a b" \'\' ')).toEqual([
      'npx',
      '-y',
      '@acme/files',
      'a b',
      '',
    ]);
    expect(splitCommand('C:\\Tools\\x.exe --name="My App"')).toEqual([
      'C:\\Tools\\x.exe',
      '--name=My App',
    ]);
  });

  it.each([
    ['web', 'https://mcp.linear.app/mcp', 'linear'],
    ['web', 'https://api.githubcopilot.com/mcp/', 'githubcopilot'],
    ['web', 'http://localhost:3000/mcp', 'localhost'],
    ['server', 'npx -y @modelcontextprotocol/server-memory', 'memory'],
    ['server', 'uvx mcp-server-git@latest', 'git'],
    ['program', 'C:\\Tools\\ffmpeg.exe', 'ffmpeg'],
    ['program', '', ''],
  ] as const)('should name %s %s', (kind, what, name) => {
    expect(suggestedName(kind, what)).toBe(name);
  });
});

describe('changing a tool', () => {
  it('should keep what was not changed', () => {
    const all: OwnTool = {
      ...files,
      guide: 'Read this',
      time_limit: 60,
      per_chat: true,
      bound: true,
      off: true,
    };
    expect(withDraft(all, toolDraft(all), 'Read this')).toEqual(all);
    const odd: OwnTool = {
      name: 'odd',
      runs: { ...files.runs, args: ['a\nb'] } as OwnTool['runs'],
    };
    expect(withDraft(odd, { ...toolDraft(odd), perChat: true }, '').runs).toEqual(odd.runs);
  });

  it('should send the names once and in order, and one argument for each line', () => {
    const draft = {
      ...toolDraft(files),
      args: 'one\ntwo words',
      named: [
        { key: 1, name: 'Z', value: '' },
        { key: 2, name: ' A ', value: '' },
        { key: 3, name: '', value: '' },
        { key: 4, name: 'A', value: '' },
      ],
    };
    expect(withDraft(files, draft, '').runs).toEqual({
      kind: 'server',
      command: 'npx',
      args: ['one', 'two words'],
      env: ['A', 'Z'],
    });
  });

  it('should send only typed secrets that it uses', () => {
    const draft = {
      ...toolDraft(files),
      args: '--key=${KEY}',
      named: [
        { key: 0, name: 'A ', value: 'one' },
        { key: 1, name: 'B', value: '' },
        { key: 2, name: '', value: 'nameless' },
      ],
      values: { KEY: 'two', GONE: 'three' },
    };
    expect(referencedSecrets(draft)).toEqual(['KEY']);
    expect(draftSecrets(draft)).toEqual({ A: 'one', KEY: 'two' });
  });

  it('should say a secret is kept only where the saved tool uses it', () => {
    const tool = newTool('t', 'server', 'run --key=${KEY} --id=${ID}');
    const info = { tool, added_at: 0, state: 'ready' as const, missing: ['ID'] };
    expect(['KEY', 'ID', 'TOKEN'].map((name) => hasSecret(info, name))).toEqual([
      true,
      false,
      false,
    ]);
  });

  it('should be the same version whether it is on or off', () => {
    expect(toolVersion({ ...files, off: true })).toBe(toolVersion(files));
    expect(toolVersion({ ...files, guide: 'x' })).not.toBe(toolVersion(files));
  });
});

describe('where a new one goes', () => {
  const place = (machineId: string | null, extra: Partial<ToolPlace> = {}): ToolPlace => ({
    machineId,
    name: machineId ?? 'here',
    isHub: false,
    isReachable: true,
    ...extra,
  });

  it('should be the hub for one on the web, and here for all others', () => {
    const places = [place(null), place('hub', { isHub: true })];
    expect(placeFor('web', places)?.machineId).toBe('hub');
    expect(placeFor('server', places)?.machineId).toBeNull();
    const away = [place(null), place('hub', { isHub: true, isReachable: false })];
    expect(placeFor('web', away)?.machineId).toBeNull();
  });
});

describe('what is said of one', () => {
  it('should ask the person only for what they can do', () => {
    const tool = newTool('linear', 'web', ' https://mcp.linear.app/mcp ');
    expect(tool.runs).toMatchObject({ url: 'https://mcp.linear.app/mcp' });
    expect(toolNote(toolInfo(tool))).toBeNull();
    const failed = toolInfo(webTool('x'), { state: 'failed', missing: ['A', 'B'] });
    expect(toolNote(failed)?.text).toBe('Needs a value');
    expect(toolTrouble({ tool: 'x', info: failed })).toEqual({
      text: 'Agents can’t use it until A and B have values.',
      fix: 'value',
    });
    const problem = 'KEY has to be typed again.';
    const again = toolInfo(webTool('x'), { state: 'failed', type_again: ['KEY'], problem });
    expect(toolNote(again)?.text).toBe('Needs a value');
    expect(toolTrouble({ tool: 'x', info: again })).toEqual({ text: problem, fix: 'value' });
    const unsigned = { ...failed, problem: 'This build can’t keep keys.' };
    expect(toolTrouble({ tool: 'x', info: unsigned })?.text).toBe(unsigned.problem);
    const ended = toolInfo(webTool('x'), { state: 'needs_sign_in', sign_in: { state: 'expired' } });
    expect(toolTrouble({ tool: 'x', info: ended })?.text).toContain('has ended');
  });
});

describe('secretHint', () => {
  it('should not call a value saved that has to be typed again', () => {
    const tool = {
      ...webTool('x'),
      runs: { kind: 'web' as const, url: 'https://a', headers: ['KEY'] },
    };
    expect(secretHint(toolInfo(tool), 'KEY')).toEqual({
      text: 'Saved',
      help: 'Saved. Type to replace it',
    });
    expect(secretHint(toolInfo(tool, { missing: ['KEY'] }), 'KEY').text).toBe('Needs a value');
    expect(secretHint(toolInfo(tool, { type_again: ['KEY'] }), 'KEY').text).toBe('Type it again');
  });
});

describe('commandLine', () => {
  it('should be read back as the same words', () => {
    for (const parts of [
      ['pass', 'show', 'mail/key'],
      ['C:\\Program Files\\pass.exe', ''],
      ['say', `it's "so"`, '"', "'"],
    ]) {
      expect(splitCommand(commandLine(parts))).toEqual(parts);
    }
  });
});

describe('a secret that a command fetches', () => {
  const here: ToolPlace = { machineId: null, name: 'here', isHub: false, isReachable: true };

  it('should be read as its own, whatever it is called', () => {
    const tool = newTool('t', 'server', 'run ${constructor}');
    const info = toolInfo(tool, { fetched: { KEY: { from: 'command', run: ['pass', 'a b'] } } });
    expect(fetchCommand(info, 'constructor')).toBeNull();
    expect(fetchCommand(info, 'KEY')).toBe('pass "a b"');
    expect(draftSecrets(toolDraft(tool))).toEqual({});
  });

  it('should not be one in an address, also where a header has its name', () => {
    const canBe = (url: string) => {
      const info = toolInfo({ name: 'x', runs: { kind: 'web', url, headers: ['Authorization'] } });
      return canFetch({ id: 'x', place: here, info }, toolDraft(info.tool), 'Authorization');
    };
    expect(canBe('https://example.test/')).toBe(true);
    expect(canBe('https://example.test/${Authorization}')).toBe(false);
  });

  it('should show all of what is said yes to', () => {
    const args = ['a\u202eb', '\n'];
    const runs = { kind: 'server', command: 'mail', args, env: [], folder: '/x\u200b' } as const;
    expect(runsLine({ ...runs, args: [...args], env: [] })).toBe(
      'mail a\\u{202e}b "\\u{a}", in /x\\u{200b}',
    );
  });
});
