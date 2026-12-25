// Tests for the simulator pane: header, covers, control and input, over a fake stream and daemon.
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, SimInfo, SimOp } from '../../protocol';
import type { OpenSimStream, SimStreamEvent } from '../../services/sim.ts';
import { SimPaneView } from './SimPaneView.tsx';

function sim(overrides: Partial<SimInfo> = {}): SimInfo {
  return {
    sim_id: 'S1',
    name: 'Pixel 9',
    platform: 'android',
    os_version: '16',
    power: 'on',
    driver: 'agent',
    buttons: ['home', 'back', 'app_switcher'],
    appearance: 'light',
    claim: { agent_id: 'ag-1' },
    ...overrides,
  };
}

function setup(
  props: {
    simId?: string | null;
    viewOnly?: boolean;
    onWindows?: boolean;
    reply?: (request: Request) => Response;
  } = {},
) {
  const sent: SimOp[] = [];
  const requests: Request[] = [];
  let emit: (event: SimStreamEvent) => void = () => undefined;
  const opens: string[] = [];
  const open: OpenSimStream = (_root, options, onEvent) => {
    opens.push(options.simId);
    emit = onEvent;
    return Promise.resolve({
      id: opens.length,
      send: (op) => {
        sent.push(op);
        return Promise.resolve();
      },
      close: () => Promise.resolve(),
    });
  };
  const onChoose = vi.fn();
  const reply = props.reply ?? ((): Response => ({ type: 'ok' }));
  const clipboard = { readText: vi.fn(() => Promise.resolve('hello')) };
  render(
    <SimPaneView
      projectRoot="/p"
      machineId={null}
      simId={props.simId === undefined ? 'S1' : props.simId}
      simName="Pixel 9"
      onWindows={props.onWindows ?? true}
      viewOnly={props.viewOnly ?? false}
      isFocused
      onFocus={() => undefined}
      onChoose={onChoose}
      agentName={(id) => (id === 'ag-1' ? 'builder' : null)}
      request={(request) => {
        requests.push(request);
        return Promise.resolve(reply(request));
      }}
      open={open}
      clipboard={clipboard}
    />,
  );
  const send = async (event: SimStreamEvent) => {
    await act(async () => {
      await Promise.resolve();
      emit(event);
    });
  };
  return { sent, requests, send, onChoose, opens, clipboard };
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
  });
}

describe('SimPaneView', () => {
  it('connects, then shows who is driving and the buttons this simulator has', async () => {
    const { send, onChoose } = setup();
    expect(screen.getByTestId('sim-connecting')).toBeInTheDocument();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('builder is driving');
    for (const name of ['Back', 'Home', 'App Switcher', 'Rotate', 'Screenshot', 'Record']) {
      expect(screen.getByRole('button', { name })).toBeInTheDocument();
    }
    expect(screen.queryByRole('button', { name: 'Lock' })).not.toBeInTheDocument();
    expect(onChoose).toHaveBeenCalledWith(sim());
  });

  it('takes control, hands it back, and sends the header’s buttons as the person', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    fireEvent.click(screen.getByRole('button', { name: /Take Control/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Home' }));
    fireEvent.click(screen.getByRole('button', { name: 'Dark Appearance' }));
    await send({ type: 'sim', sim: sim({ driver: 'human' }) });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('You are driving');
    fireEvent.click(screen.getByRole('button', { name: /Hand Back/ }));
    expect(sent).toEqual([
      { action: 'control', driver: 'human' },
      { action: 'input', event: { kind: 'button', button: 'home' } },
      { action: 'appearance', appearance: 'dark' },
      { action: 'control', driver: 'agent' },
    ]);
  });

  it('sends keys by their place and pastes the clipboard as text', async () => {
    const { send, sent, clipboard } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const canvas = screen.getByTestId('sim-canvas');
    fireEvent.keyDown(canvas, { key: 'a', code: 'KeyA' });
    fireEvent.keyUp(canvas, { key: 'a', code: 'KeyA' });
    fireEvent.keyDown(canvas, { key: 'v', code: 'KeyV', ctrlKey: true });
    await flush();
    expect(clipboard.readText).toHaveBeenCalled();
    expect(sent).toEqual([
      { action: 'input', event: { kind: 'key', action: 'down', code: 'KeyA' } },
      { action: 'input', event: { kind: 'key', action: 'up', code: 'KeyA' } },
      { action: 'input', event: { kind: 'text', text: 'hello' } },
    ]);
  });

  it('shows the first-use download while it starts, and Start when it is off', async () => {
    const { send, requests } = setup({
      reply: () => ({ type: 'sim', sim: sim({ power: 'booting' }) }),
    });
    await send({
      type: 'sim',
      sim: sim({
        power: 'booting',
        progress: { message: 'Downloading simulator tools (first use only)', percent: 30 },
      }),
    });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-progress')).toHaveTextContent(
      'Downloading simulator tools (first use only)',
    );
    await send({ type: 'sim', sim: sim({ power: 'off' }) });
    expect(screen.getByTestId('sim-off')).toHaveTextContent('Pixel 9 is off.');
    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    await flush();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'open', sim: 'S1', wait: false } },
    ]);
  });

  it('offers Try Again and Choose Another for a simulator that is gone', async () => {
    const { send, onChoose, opens } = setup();
    await send({ type: 'failed', code: 'SIM_NOT_FOUND', message: 'No simulator S1 here.' });
    expect(screen.getByTestId('sim-ended')).toHaveTextContent('No simulator S1 here.');
    fireEvent.click(screen.getByRole('button', { name: 'Try Again' }));
    await flush();
    expect(opens).toHaveLength(2);
    await send({ type: 'failed', code: 'SIM_NOT_FOUND', message: 'No simulator S1 here.' });
    fireEvent.click(screen.getByRole('button', { name: 'Choose Another' }));
    expect(onChoose).toHaveBeenLastCalledWith(null);
  });

  it('says SIM_UNAVAILABLE’s reason without offering another simulator', async () => {
    const { send } = setup();
    await send({
      type: 'failed',
      code: 'SIM_UNAVAILABLE',
      message: 'Simulators are not ready on this machine yet.',
    });
    expect(screen.getByTestId('sim-ended')).toHaveTextContent(
      'Simulators are not ready on this machine yet.',
    );
    expect(screen.queryByRole('button', { name: 'Choose Another' })).not.toBeInTheDocument();
  });

  it('with a View grant shows the screen and who drives, and no controls', async () => {
    const { send, sent } = setup({ viewOnly: true });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('View only · builder is driving');
    expect(screen.queryByRole('button', { name: /Take Control/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Home' })).not.toBeInTheDocument();
    fireEvent.keyDown(screen.getByTestId('sim-canvas'), { key: 'a', code: 'KeyA' });
    expect(sent).toEqual([]);
    await send({ type: 'sim', sim: sim({ power: 'off' }) });
    expect(screen.queryByRole('button', { name: 'Start' })).not.toBeInTheDocument();
  });
});

describe('SimPaneView picker', () => {
  it('lists the machine’s simulators, says iOS needs a Mac on Windows, and starts the one chosen', async () => {
    const off = sim({ sim_id: 'S2', name: 'Pixel 8', power: 'off' });
    const { requests, onChoose } = setup({
      simId: null,
      reply: (request) =>
        request.type === 'sim' && request.op.action === 'list'
          ? {
              type: 'sim_list',
              sims: [off, sim()],
              support: [
                { platform: 'ios', available: false, reason: 'Needs macOS' },
                { platform: 'android', available: true },
              ],
            }
          : { type: 'sim', sim: { ...off, power: 'booting' } },
    });
    await flush();
    const rows = screen.getAllByRole('button', { name: /Pixel/ });
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining('Pixel 9'),
      expect.stringContaining('Pixel 8'),
    ]);
    expect(
      screen.getByText(
        'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
      ),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Pixel 8/ }));
    await flush();
    expect(requests.at(-1)).toEqual({
      type: 'sim',
      project_root: '/p',
      op: { action: 'open', sim: 'S2', wait: false },
    });
    expect(onChoose).toHaveBeenCalledWith({ ...off, power: 'booting' });
  });

  it('says when the machine has none', async () => {
    setup({
      simId: null,
      reply: () => ({
        type: 'sim_list',
        sims: [],
        support: [{ platform: 'android', available: false, reason: 'No Android SDK found.' }],
      }),
    });
    await flush();
    expect(screen.getByText("No simulators on the project's machine.")).toBeInTheDocument();
    expect(screen.getByText('No Android SDK found.')).toBeInTheDocument();
  });
});
