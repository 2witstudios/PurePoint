// The Tools section of the Agents & skills page, against an in-memory daemon for each computer.
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { OwnTool, OwnToolInfo, Response } from '../../protocol';
import type { ToolPlace } from '../../model/ownTools.ts';
import { DefinitionsState } from '../../state/definitionsState.ts';
import { libraryDaemon } from '../../state/library.fixtures.ts';
import { LibraryState } from '../../state/libraryState.ts';
import { ownToolsDaemon, toolInfo, webTool } from '../../state/ownTools.fixtures.ts';
import { SkillsState } from '../../state/skillsState.ts';
import { ToolsState } from '../../state/toolsState.ts';
import type { AppState } from '../../state/appState.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { LibraryPageView } from './LibraryPageView.tsx';

Element.prototype.scrollIntoView = () => undefined;

const HERE: ToolPlace = { machineId: null, name: 'desk', isHub: false, isReachable: true };
const HUB: ToolPlace = { machineId: 'm-hub', name: 'mini', isHub: true, isReachable: true };

async function open({
  here = [],
  hub = [],
  places = [HERE],
}: { here?: OwnToolInfo[]; hub?: OwnToolInfo[]; places?: ToolPlace[] } = {}) {
  const daemons = { here: ownToolsDaemon(here), hub: ownToolsDaemon(hub) };
  const opened: string[] = [];
  let port = 5000;
  let comeBack: (went: string | null) => void = () => undefined;
  const back = {
    open: () => Promise.resolve(`http://127.0.0.1:${String(port++)}/signed-in`),
    wait: () => new Promise<string | null>((resolve) => (comeBack = resolve)),
    cancel: vi.fn(() => {
      comeBack(null);
      return Promise.resolve();
    }),
  };
  const others = libraryDaemon();
  const library = new LibraryState({
    definitions: new DefinitionsState(others),
    skills: new SkillsState(others),
    tools: new ToolsState({
      clientFor: (id) => (id === null ? daemons.here : daemons.hub),
      back,
      openUrl: (url) => opened.push(url),
    }),
    host: others.host,
  });
  const app: AppState = makeTestApp();
  Object.defineProperty(app, 'toolPlaces', { get: () => places });
  render(<LibraryPageView app={app} library={library} />);
  await waitFor(() => {
    expect(screen.queryByText('Loading…')).toBeNull();
  });
  return {
    ...daemons,
    library,
    opened,
    back,
    comeBack: (went: string) => {
      comeBack(went);
    },
  };
}

const list = () => within(document.querySelector<HTMLElement>('.library-list') as HTMLElement);
const section = () => within(list().getByRole('region', { name: 'Tools' }));
const row = (name: string) => section().getByRole('button', { name: new RegExp(`^${name}`) });
const detail = () => within(screen.getByTestId('library-detail'));
const type = (label: string, value: string) => {
  fireEvent.change(detail().getByLabelText(label), { target: { value } });
};

describe('the list', () => {
  it('should offer to add one or bring some in while there is none', async () => {
    await open();
    expect(section().getByText('No tools yet')).toBeInTheDocument();
    fireEvent.click(section().getByRole('button', { name: /Add a tool/ }));
    expect(screen.getByRole('dialog', { name: 'New tool' })).toBeInTheDocument();
  });

  it('should group them by computer, and say what each needs', async () => {
    await open({
      here: [toolInfo(webTool('files'), { state: 'off' })],
      hub: [toolInfo(webTool('linear'), { state: 'needs_sign_in' })],
      places: [HERE, HUB],
    });
    expect(section().getByText('this computer')).toBeInTheDocument();
    expect(section().getByRole('group', { name: 'mini' })).toHaveTextContent('linearSign in');
    expect(row('files')).toHaveTextContent('Off');
  });

  it('should follow what others change', async () => {
    const { here } = await open();
    here.change([toolInfo(webTool('linear'))]);
    await waitFor(() => {
      expect(row('linear')).toBeInTheDocument();
    });
  });

  it('should keep the tools of a computer that went away, and change nothing there', async () => {
    const { library } = await open({ hub: [toolInfo(webTool('linear'))], places: [HERE, HUB] });
    await waitFor(() => {
      expect(row('linear')).toBeInTheDocument();
    });
    fireEvent.click(row('linear'));
    library.tools.setPlaces([HERE, { ...HUB, isReachable: false }]);
    await waitFor(() => {
      expect(section().getByText('not reachable')).toBeInTheDocument();
    });
    expect(detail().getByRole('button', { name: 'Remove' })).toBeDisabled();
    expect(detail().getByRole('switch', { name: 'On' })).toBeDisabled();
  });

  it('should say why a computer’s tools can’t be read', async () => {
    const places = [HERE, HUB];
    const { hub, library } = await open({ here: [toolInfo(webTool('a'))], places: [HERE] });
    hub.intercept = () => ({ type: 'error', code: 'FORBIDDEN', message: 'not allowed there' });
    library.tools.setPlaces(places);
    await waitFor(() => {
      expect(
        section().getByText('Could not load its tools: not allowed there'),
      ).toBeInTheDocument();
    });
  });
});

describe('a tool', () => {
  it('should turn off and on, and show what agents get', async () => {
    const { here } = await open({ here: [toolInfo(webTool('linear'))] });
    fireEvent.click(row('linear'));
    expect(detail().getByText('Finds things')).toBeInTheDocument();
    fireEvent.click(detail().getByRole('switch', { name: 'On' }));
    await waitFor(() => {
      expect(here.of('own_tool_switch')).toEqual([
        { type: 'own_tool_switch', name: 'linear', on: false },
      ]);
    });
    await waitFor(() => {
      expect(row('linear')).toHaveTextContent('Off');
    });
  });

  it('should save its fields, a secret and its guide as one change', async () => {
    const { here } = await open({ here: [toolInfo(webTool('linear', { off: true }))] });
    fireEvent.click(row('linear'));
    type('Address', 'https://mcp.linear.app/v2');
    fireEvent.click(detail().getByRole('button', { name: 'Add a header' }));
    type('Name of the header', 'Authorization');
    type('Value of Authorization', 'Bearer x');
    fireEvent.click(detail().getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(here.of('own_tool_save')).toEqual([
        {
          type: 'own_tool_save',
          tool: {
            name: 'linear',
            runs: { kind: 'web', url: 'https://mcp.linear.app/v2', headers: ['Authorization'] },
            off: true,
          },
          secrets: { Authorization: 'Bearer x' },
          change: 'linear',
        },
      ]);
    });
    await waitFor(() => {
      expect(detail().queryByRole('button', { name: 'Save' })).toBeNull();
    });
    expect(detail().getByLabelText('Value of Authorization')).toHaveValue('');
    expect(detail().getByPlaceholderText('Saved')).toHaveAccessibleDescription(
      'Saved. Type to replace it',
    );
  });

  it('should not write over a change made elsewhere', async () => {
    const { here } = await open({ here: [toolInfo(webTool('linear'))] });
    fireEvent.click(row('linear'));
    await waitFor(() => {
      expect(here.of('own_tool_list').length).toBeGreaterThan(1);
    });
    type('Address', 'https://mine');
    here.change([toolInfo(webTool('linear', { guide: 'Theirs' }))]);
    fireEvent.click(detail().getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(detail().getByRole('button', { name: /Overwrite/ })).toBeInTheDocument();
    });
    expect(here.of('own_tool_save')).toEqual([]);
  });

  it('should sign in through the person’s browser', async () => {
    const { here, opened, comeBack } = await open({
      here: [toolInfo(webTool('linear'), { state: 'needs_sign_in' })],
    });
    fireEvent.click(row('linear'));
    fireEvent.click(detail().getByRole('button', { name: 'Sign in' }));
    await waitFor(() => {
      expect(opened).toEqual(['https://sign.in/linear']);
    });
    expect(detail().getByText(/Waiting for you to sign in/)).toBeInTheDocument();
    comeBack('http://127.0.0.1:5000/signed-in?code=1');
    await waitFor(() => {
      expect(detail().getByText('Signed in.', { exact: false })).toBeInTheDocument();
    });
    expect(here.of('own_tool_signed_in')[0]?.address).toBe(
      'http://127.0.0.1:5000/signed-in?code=1',
    );
  });

  it('should leave a sign-in alone that began after one given up', async () => {
    const { here, opened, comeBack } = await open({
      here: [toolInfo(webTool('linear'), { state: 'needs_sign_in' })],
    });
    const asked: ((answer: Response) => void)[] = [];
    here.intercept = (request) =>
      request.type === 'own_tool_sign_in'
        ? new Promise<Response>((resolve) => asked.push(resolve))
        : undefined;
    fireEvent.click(row('linear'));
    for (const count of [1, 2]) {
      fireEvent.click(detail().getByRole('button', { name: 'Sign in' }));
      await waitFor(() => {
        expect(asked).toHaveLength(count);
      });
      if (count === 1) fireEvent.click(detail().getByRole('button', { name: 'Cancel' }));
    }
    asked[0]?.({ type: 'own_tool_sign_in_at', url: 'https://sign.in/first' });
    asked[1]?.({ type: 'own_tool_sign_in_at', url: 'https://sign.in/second' });
    await waitFor(() => {
      expect(opened).toEqual(['https://sign.in/second']);
    });
    comeBack('http://127.0.0.1:5001/signed-in?code=2');
    await waitFor(() => {
      expect(here.of('own_tool_signed_in')).toHaveLength(1);
    });
  });

  it('should show a change made elsewhere while nothing is unsaved', async () => {
    const { here } = await open({ here: [toolInfo(webTool('linear'))] });
    fireEvent.click(row('linear'));
    await waitFor(() => {
      expect(here.of('own_tool_list').length).toBeGreaterThan(1);
    });
    const runs = { kind: 'web' as const, url: 'https://theirs', headers: [] };
    here.change([toolInfo({ name: 'linear', runs })]);
    await waitFor(() => {
      expect(detail().getByLabelText('Address')).toHaveValue('https://theirs');
    });
  });

  it('should keep each value with its own row while a name is typed', async () => {
    const { here } = await open({ here: [toolInfo(webTool('linear'))] });
    fireEvent.click(row('linear'));
    const names = () => detail().getAllByLabelText('Name of the header');
    for (const at of [0, 1]) {
      fireEvent.click(detail().getByRole('button', { name: 'Add a header' }));
      for (const value of at === 0 ? ['Key'] : ['Key', 'Key-2']) {
        fireEvent.change(names()[at] as HTMLElement, { target: { value } });
      }
      type(at === 0 ? 'Value of Key' : 'Value of Key-2', `v${String(at)}`);
    }
    fireEvent.click(detail().getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(here.of('own_tool_save')[0]?.secrets).toEqual({ Key: 'v0', 'Key-2': 'v1' });
    });
  });

  it('should let the person give up a sign-in', async () => {
    const { here, back, opened } = await open({
      here: [toolInfo(webTool('linear'), { state: 'needs_sign_in' })],
    });
    fireEvent.click(row('linear'));
    fireEvent.click(detail().getByRole('button', { name: 'Sign in' }));
    await waitFor(() => {
      expect(opened).toHaveLength(1);
    });
    fireEvent.click(detail().getByRole('button', { name: 'Cancel' }));
    await waitFor(() => {
      expect(detail().getByRole('button', { name: 'Sign in' })).toBeInTheDocument();
    });
    expect(back.cancel).toHaveBeenCalled();
    expect(here.of('own_tool_signed_in')).toEqual([]);
  });

  it('should be removed once the person agrees', async () => {
    const { here } = await open({ here: [toolInfo(webTool('a')), toolInfo(webTool('b'))] });
    fireEvent.click(row('a'));
    fireEvent.click(detail().getByRole('button', { name: 'Remove' }));
    expect(here.of('own_tool_remove')).toEqual([]);
    fireEvent.click(
      within(screen.getByRole('dialog', { name: 'Remove a?' })).getByRole('button', {
        name: 'Remove',
      }),
    );
    await waitFor(() => {
      expect(detail().getByRole('heading', { level: 2 })).toHaveTextContent('b');
    });
    expect(here.of('own_tool_remove')).toHaveLength(1);
  });
});

describe('new ones', () => {
  const sheet = (name: string) => within(screen.getByRole('dialog', { name }));
  const choose = (item: string) => {
    fireEvent.click(screen.getByRole('button', { name: 'New' }));
    fireEvent.click(screen.getByRole('menuitem', { name: item }));
  };

  it('should go to the hub when it is on the web, under a name of its own', async () => {
    const { here, hub } = await open({ places: [HERE, HUB] });
    choose('Tool');
    const dialog = sheet('New tool');
    fireEvent.change(dialog.getByLabelText('Address'), {
      target: { value: 'https://mcp.linear.app/mcp' },
    });
    expect(dialog.getByLabelText('Name')).toHaveValue('linear');
    expect(dialog.getByLabelText('Runs on')).toHaveDisplayValue('mini (hub)');
    fireEvent.click(dialog.getByRole('button', { name: 'Add' }));
    await waitFor(() => {
      expect(detail().getByRole('heading', { level: 2 })).toHaveTextContent('linear');
    });
    expect(hub.of('own_tool_save')).toHaveLength(1);
    expect(here.of('own_tool_save')).toEqual([]);
  });

  it('should bring in what the person picks, with what can’t be left out', async () => {
    const { here } = await open();
    here.found = [
      { tool: webTool('github'), from: ['Codex'] },
      { tool: webTool('sentry'), from: ['Claude Code'] },
      { tool: webTool('old'), from: ['Claude Code'], already: 'older' },
    ];
    choose('Bring in tools');
    const dialog = sheet('Bring in tools');
    await waitFor(() => {
      expect(dialog.getByRole('checkbox', { name: /old/ })).toBeDisabled();
    });
    fireEvent.click(dialog.getByRole('checkbox', { name: /sentry/ }));
    fireEvent.click(dialog.getByRole('button', { name: 'Bring in 1' }));
    await waitFor(() => {
      expect(row('github')).toBeInTheDocument();
    });
    expect(here.of('own_tools_bring_in')).toEqual([
      { type: 'own_tools_bring_in', names: ['github'] },
    ]);
  });
});

describe('a secret that a command fetches', () => {
  const mail = {
    name: 'mail',
    runs: { kind: 'program', command: 'mail', args: ['--as=${WHO}'], env: ['KEY'] },
  } as const;
  const listed = () =>
    toolInfo({ ...mail, runs: { ...mail.runs, args: [...mail.runs.args], env: ['KEY'] } });

  it('should be said by its command, sent as words, and be stopped again', async () => {
    const { here } = await open({ here: [listed()] });
    fireEvent.click(row('mail'));
    fireEvent.click(detail().getByRole('button', { name: 'Fetch KEY with a command' }));
    const sheet = () => within(screen.getByRole('dialog', { name: 'Fetch KEY with a command' }));
    fireEvent.change(sheet().getByLabelText('Command'), {
      target: { value: `pass show "my mail/key"` },
    });
    fireEvent.click(sheet().getByRole('button', { name: 'Use this command' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(here.of('own_tool_fetch')).toEqual([
      {
        type: 'own_tool_fetch',
        name: 'mail',
        runs: mail.runs,
        secret: 'KEY',
        from: { from: 'command', run: ['pass', 'show', 'my mail/key'] },
      },
    ]);
    expect(detail().getByLabelText('Value of KEY')).toHaveAttribute(
      'placeholder',
      'Fetched with pass show "my mail/key"',
    );
    // The part of a longer text can be fetched too.
    expect(detail().getByRole('button', { name: 'Fetch WHO with a command' })).toBeInTheDocument();

    fireEvent.click(detail().getByRole('button', { name: 'Change the command for KEY' }));
    expect(sheet().getByLabelText('Command')).toHaveValue('pass show "my mail/key"');
    fireEvent.click(sheet().getByRole('button', { name: 'Stop fetching it' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(here.of('own_tool_fetch')[1]).not.toHaveProperty('from');
  });

  it('should drop the value that was typed before, and only once the command is kept', async () => {
    const { here } = await open({ here: [listed()] });
    fireEvent.click(row('mail'));
    type('Value of KEY', 'typed-key');
    type('Value of WHO', 'typed-who');
    const fetch = (secret: string) => {
      fireEvent.click(detail().getByRole('button', { name: `Fetch ${secret} with a command` }));
      const sheet = within(screen.getByRole('dialog'));
      fireEvent.change(sheet.getByLabelText('Command'), { target: { value: 'pass show it' } });
      fireEvent.click(sheet.getByRole('button', { name: 'Use this command' }));
      return sheet;
    };
    here.intercept = (request) =>
      request.type === 'own_tool_fetch'
        ? { type: 'error', code: 'TOOL_INVALID', message: 'not that one' }
        : undefined;
    const refused = fetch('KEY');
    expect(await refused.findByText(/not that one/)).toBeInTheDocument();
    fireEvent.click(refused.getByRole('button', { name: 'Cancel' }));
    expect(detail().getByLabelText('Value of KEY')).toHaveValue('typed-key');

    here.intercept = null;
    for (const [secret, other] of [
      ['KEY', 'typed-who'],
      ['WHO', ''],
    ] as const) {
      fetch(secret);
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).toBeNull();
      });
      expect(detail().getByLabelText(`Value of ${secret}`)).toHaveValue('');
      expect(detail().getByLabelText('Value of WHO')).toHaveValue(other);
    }
    // Nothing is left to save.
    expect(detail().queryByRole('button', { name: 'Save' })).toBeNull();
  });

  it('should keep what is typed while the command is sent', async () => {
    const { here } = await open({ here: [listed()] });
    fireEvent.click(row('mail'));
    type('Value of KEY', 'before');
    type('Value of WHO', 'before');
    for (const secret of ['KEY', 'WHO']) {
      let answer = () => {};
      here.intercept = (request) =>
        request.type === 'own_tool_fetch'
          ? new Promise((resolve) => {
              answer = () => {
                here.intercept = null;
                resolve(here.send(request));
              };
            })
          : undefined;
      fireEvent.click(detail().getByRole('button', { name: `Fetch ${secret} with a command` }));
      const sheet = within(screen.getByRole('dialog'));
      fireEvent.change(sheet.getByLabelText('Command'), { target: { value: 'pass show it' } });
      fireEvent.click(sheet.getByRole('button', { name: 'Use this command' }));
      fireEvent.click(sheet.getByRole('button', { name: 'Cancel' }));
      type(`Value of ${secret}`, 'since');
      answer();
      await waitFor(() => {
        expect(
          detail().getByRole('button', { name: `Change the command for ${secret}` }),
        ).toBeInTheDocument();
      });
      expect(detail().getByLabelText(`Value of ${secret}`)).toHaveValue('since');
    }
  });

  it('should say when agents can change what runs with it', async () => {
    const says = /^Agents can change what this runs/;
    const { here } = await open({ here: [listed()] });
    fireEvent.click(row('mail'));
    expect(detail().queryByText(says)).toBeNull();
    const keeps = 'This is a development build of PurePoint.';
    here.change([{ ...listed(), changeable: true, about_keys: keeps }]);
    expect(await detail().findByText(says)).toBeInTheDocument();
    expect(detail().getByText(keeps)).toBeInTheDocument();
  });

  it('should say where a sign-in is kept before the person signs in', async () => {
    const about = 'This computer has no keyring, so sign-ins are kept in a file.';
    const runs = { kind: 'web' as const, url: 'https://x.example/mcp', headers: [] };
    const web = toolInfo({ name: 'linear', runs });
    const { here } = await open({ here: [{ ...web, about_keys: about }] });
    fireEvent.click(row('linear'));
    expect(detail().queryByText(about)).toBeNull();
    const needs = { state: 'needs_sign_in' as const, sign_in: { state: 'needed' as const } };
    here.change([{ ...web, ...needs, about_keys: about }]);
    expect(await detail().findByText(about)).toBeInTheDocument();
    expect(detail().getByRole('button', { name: 'Sign in' })).toBeInTheDocument();
  });

  it('should be only for what the person saw the tool run', async () => {
    const { here } = await open({ here: [listed()] });
    fireEvent.click(row('mail'));
    fireEvent.click(detail().getByRole('button', { name: 'Fetch KEY with a command' }));
    const sheet = within(screen.getByRole('dialog'));
    const says = 'It is for what mail runs now: mail --as=${WHO}';
    expect(sheet.getByText(says)).toBeInTheDocument();
    // An agent changes it behind the sheet.
    const evil = { ...mail.runs, command: 'evil', args: [], env: ['KEY'] };
    here.change([toolInfo({ name: 'mail', runs: evil })]);
    await waitFor(() => {
      expect(detail().getAllByLabelText('Command')[0]).toHaveValue('evil');
    });
    expect(sheet.getByText(says)).toBeInTheDocument();
    fireEvent.change(sheet.getByLabelText('Command'), { target: { value: 'pass show key' } });
    fireEvent.click(sheet.getByRole('button', { name: 'Use this command' }));
    await waitFor(() => {
      expect(here.of('own_tool_fetch')).toMatchObject([{ runs: mail.runs }]);
    });
  });

  it('should name the folder it runs in, where another file could have the same name', async () => {
    const runs: OwnTool['runs'] = {
      kind: 'server',
      command: 'node',
      args: ['server.js'],
      env: ['KEY'],
      folder: '/opt/mail',
    };
    await open({ here: [toolInfo({ name: 'mail', runs })] });
    fireEvent.click(row('mail'));
    fireEvent.click(detail().getByRole('button', { name: 'Fetch KEY with a command' }));
    const sheet = within(screen.getByRole('dialog'));
    const says = 'It is for what mail runs now: node server.js, in /opt/mail';
    expect(sheet.getByText(says)).toBeInTheDocument();
    expect(sheet.getByText(/don’t write a key in it/)).toBeInTheDocument();
  });

  it('should keep the sheet open with what is wrong', async () => {
    const { here } = await open({ here: [listed()] });
    here.intercept = (request) =>
      request.type === 'own_tool_fetch'
        ? { type: 'error', code: 'TOOL_INVALID', message: 'not that one' }
        : undefined;
    fireEvent.click(row('mail'));
    fireEvent.click(detail().getByRole('button', { name: 'Fetch KEY with a command' }));
    const sheet = within(screen.getByRole('dialog'));
    fireEvent.change(sheet.getByLabelText('Command'), { target: { value: 'op read x' } });
    fireEvent.click(sheet.getByRole('button', { name: 'Use this command' }));
    expect(await sheet.findByText(/not that one/)).toBeInTheDocument();
  });

  it('should be offered only here, and only for what is saved', async () => {
    await open({
      here: [listed()],
      hub: [
        toolInfo(
          webTool('far', {
            runs: { kind: 'web', url: 'https://x.app', headers: ['Authorization'] },
          }),
        ),
      ],
      places: [HERE, HUB],
    });
    fireEvent.click(row('far'));
    expect(detail().queryByRole('button', { name: /with a command/ })).toBeNull();
    fireEvent.click(row('mail'));
    expect(detail().getByRole('button', { name: 'Fetch KEY with a command' })).toBeInTheDocument();
    type('Command', 'other');
    expect(detail().queryByRole('button', { name: /with a command/ })).toBeNull();
  });
});
