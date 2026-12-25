// Tests for the simulator pane: header, covers, control, input and the picker, over a fake stream
// and daemon.
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response, SimInfo, SimOp } from '../../protocol';
import type { OpenSimStream, SimStreamEvent } from '../../services/sim.ts';
import { SimPaneView } from './SimPaneView.tsx';
import type { SimChat } from '../../state/simSession.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { keyBinding } from '../../model/keyBinding.ts';

// The dropped copies the pane lets go, in place of deleting them through the app.
const forgotten = vi.hoisted(() => [] as string[]);
vi.mock('../../services/sim.ts', async (actual) => ({
  ...(await actual<typeof import('../../services/sim.ts')>()),
  forgetDrop: (path: string) => {
    forgotten.push(path);
    return Promise.resolve();
  },
}));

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
    mayDrive?: boolean;
    machineId?: string | null;
    reply?: (request: Request) => Response;
    revive?: number;
    chat?: () => SimChat | null;
    saveDrop?: (file: File) => Promise<string>;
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
  const clipboard = {
    readText: vi.fn(() => Promise.resolve('hello')),
    writeText: vi.fn(() => Promise.resolve()),
  };
  const saveDrop = vi.fn(
    props.saveDrop ?? ((file: File) => Promise.resolve(`C:\\drops\\1\\${file.name}`)),
  );
  const onDriven = vi.fn();
  const onEnded = vi.fn();
  const pane = (revive: number) => (
    <SimPaneView
      revive={revive}
      onDriven={onDriven}
      saveDrop={saveDrop}
      {...(props.chat === undefined ? {} : { chat: props.chat })}
      onEnded={onEnded}
      projectRoot="/p"
      machineId={props.machineId ?? null}
      machineName="Studio"
      simId={props.simId === undefined ? 'S1' : props.simId}
      simName="Pixel 9"
      onWindows
      mayDrive={props.mayDrive ?? true}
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
    />
  );
  const { rerender, unmount } = render(pane(0));
  const send = async (event: SimStreamEvent) => {
    await act(async () => {
      await Promise.resolve();
      emit(event);
    });
  };
  const revive = (n: number) => {
    rerender(pane(n));
  };
  return {
    sent,
    requests,
    send,
    onChoose,
    opens,
    clipboard,
    revive,
    onDriven,
    onEnded,
    saveDrop,
    unmount,
  };
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
  });
}

describe('SimPaneView', () => {
  it('connects, then shows who is driving and the buttons this simulator has', async () => {
    const { send, onChoose } = setup();
    expect(screen.getByTestId('sim-cover')).toHaveTextContent('Connecting to Pixel 9…');
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('builder is driving');
    for (const name of [
      'Back',
      'Home',
      'App Switcher',
      'Rotate',
      'Switch to Dark',
      'Take Screenshot',
      'Record',
    ]) {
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
    fireEvent.click(screen.getByRole('button', { name: 'Switch to Dark' }));
    await send({ type: 'sim', sim: sim({ driver: 'human' }) });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('You’re driving');
    fireEvent.click(screen.getByRole('button', { name: /Hand Back/ }));
    expect(sent).toEqual([
      { action: 'control', driver: 'human' },
      { action: 'input', event: { kind: 'button', button: 'home' } },
      { action: 'appearance', appearance: 'dark' },
      { action: 'control', driver: 'agent' },
    ]);
  });

  it('reports when a person drives it, so pages an agent shows stay behind it', async () => {
    const { send, onDriven } = setup();
    await send({ type: 'sim', sim: sim({ driver: 'human' }) });
    await send({ type: 'live' });
    expect(onDriven).toHaveBeenLastCalledWith(true);
    await send({ type: 'sim', sim: sim() });
    expect(onDriven).toHaveBeenLastCalledWith(false);
  });

  it('reports when its stream ended, so an agent showing it again reconnects it', async () => {
    const { send, onEnded } = setup();
    await send({ type: 'live' });
    expect(onEnded).toHaveBeenLastCalledWith(false);
    await send({ type: 'closed', reason: 'removed', message: 'Gone' });
    expect(onEnded).toHaveBeenLastCalledWith(true);
  });

  it('offers Take Control only while an agent holds it', async () => {
    const { send } = setup();
    await send({ type: 'sim', sim: sim({ claim: null }) });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('No agent is using it');
    expect(screen.queryByRole('button', { name: /Take Control/ })).not.toBeInTheDocument();
  });

  it('sends each key press whole and pastes the clipboard as text', async () => {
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

  it('takes the Simulator app’s shortcuts with Ctrl', async () => {
    const { send, sent } = setup();
    await send({
      type: 'sim',
      sim: sim({
        buttons: ['home', 'back'],
        screen: { width: 400, height: 800, orientation: 'portrait' },
      }),
    });
    await send({ type: 'live' });
    const canvas = screen.getByTestId('sim-canvas');
    fireEvent.keyDown(canvas, { key: 'H', code: 'KeyH', ctrlKey: true, shiftKey: true });
    fireEvent.keyDown(canvas, { key: 'ArrowLeft', code: 'ArrowLeft', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 'ArrowRight', code: 'ArrowRight', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 's', code: 'KeyS', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 'r', code: 'KeyR', ctrlKey: true });
    // No lock button: Ctrl+L is not the simulator's, and goes nowhere.
    fireEvent.keyDown(canvas, { key: 'l', code: 'KeyL', ctrlKey: true });
    expect(sent).toEqual([
      { action: 'input', event: { kind: 'button', button: 'home' } },
      // Left: the daemon picks the orientation (C7).
      { action: 'rotate', left: true },
      { action: 'rotate' },
      { action: 'screenshot' },
      { action: 'record', on: true },
    ]);
    expect(screen.getByRole('button', { name: 'Rotate' })).toHaveAttribute(
      'title',
      'Rotate (Ctrl+Right)',
    );
  });

  it('acts once on a held shortcut, and swallows its repeats', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const canvas = screen.getByTestId('sim-canvas');
    fireEvent.keyDown(canvas, { key: 'r', code: 'KeyR', ctrlKey: true });
    const repeats = [1, 2, 3].map(() =>
      fireEvent.keyDown(canvas, { key: 'r', code: 'KeyR', ctrlKey: true, repeat: true }),
    );
    fireEvent.keyDown(canvas, { key: 's', code: 'KeyS', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 's', code: 'KeyS', ctrlKey: true, repeat: true });
    expect(sent).toEqual([{ action: 'record', on: true }, { action: 'screenshot' }]);
    // fireEvent returns false for a prevented event: the repeats were the pane's.
    expect(repeats).toEqual([false, false, false]);
  });

  it('leaves a shortcut the person bound to an app action to the app', async () => {
    const store = useKeyBindingStore.getState();
    store.setBinding(keyBinding('KeyS', 'ctrl'), 'newTab');
    try {
      const { send, sent } = setup();
      await send({ type: 'sim', sim: sim() });
      await send({ type: 'live' });
      fireEvent.keyDown(screen.getByTestId('sim-canvas'), {
        key: 's',
        code: 'KeyS',
        ctrlKey: true,
      });
      expect(sent).toEqual([]);
    } finally {
      useKeyBindingStore.getState().resetBinding('newTab');
    }
  });

  it('opens a web address or deep link from the More menu (Open Link)', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    fireEvent.click(screen.getByRole('button', { name: 'More' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Open Link…' }));
    const field = screen.getByRole('textbox', { name: 'Web address or app link' });
    expect(screen.getByRole('button', { name: 'Open' })).toBeDisabled();
    fireEvent.change(field, { target: { value: 'localhost:3000/a' } });
    fireEvent.click(screen.getByRole('button', { name: 'Open' }));
    expect(sent).toEqual([{ action: 'open_url', url: 'http://localhost:3000/a' }]);
    expect(screen.queryByRole('form', { name: 'Open Link' })).not.toBeInTheDocument();
  });

  it('sets the location, the text size and the buttons the simulator lists, from More', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim({ buttons: ['home', 'back', 'volume_up', 'shake'] }) });
    await send({ type: 'live' });
    const more = () => {
      fireEvent.click(screen.getByRole('button', { name: 'More' }));
    };
    more();
    expect(screen.queryByRole('menuitem', { name: 'Volume Down' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Volume Up' }));
    more();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Shake' }));
    more();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Text Size' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Extra Large' }));
    more();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Set Location…' }));
    fireEvent.change(screen.getByRole('textbox', { name: 'Latitude, longitude' }), {
      target: { value: '37.33, -122.03' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Set' }));
    expect(sent).toEqual([
      { action: 'input', event: { kind: 'button', button: 'volume_up' } },
      { action: 'input', event: { kind: 'button', button: 'shake' } },
      { action: 'text_size', size: 'extra_large' },
      { action: 'location', at: { latitude: 37.33, longitude: -122.03 } },
    ]);
  });

  it('selects an element without a touch, outlines it, and adds it to the chat', async () => {
    const original = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      constructor(private readonly report: () => void) {}
      observe() {
        this.report();
      }
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    const box = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockReturnValue({ width: 400, height: 800, left: 0, top: 0 } as DOMRect);
    try {
      const added: string[] = [];
      const element = {
        kind: 'button',
        label: 'Sign in',
        enabled: true,
        x: 0.25,
        y: 0.5,
        width: 0.5,
        height: 0.05,
      };
      const { send, sent, requests } = setup({
        chat: () => ({ name: 'builder', sharesFiles: true, add: (text) => added.push(text) }),
        reply: (request) =>
          request.type === 'sim' && request.op.action === 'pick'
            ? { type: 'sim_picked', element, path: '/shots/pick.png' }
            : { type: 'ok' },
      });
      await send({
        type: 'sim',
        sim: sim({ screen: { width: 400, height: 800, orientation: 'portrait' } }),
      });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 1, data: 'x', width: 400, height: 800, rotation: 0 });
      fireEvent.click(screen.getByRole('button', { name: 'Select Element' }));
      expect(screen.getByTestId('sim-select-card')).toHaveTextContent('Click an element');
      fireEvent.pointerDown(screen.getByTestId('sim-canvas'), {
        clientX: 200,
        clientY: 410,
        button: 0,
        pointerType: 'mouse',
        pointerId: 1,
      });
      await flush();
      expect(requests.at(-1)).toEqual({
        type: 'sim',
        project_root: '/p',
        op: { action: 'pick', sim_id: 'S1', x: 0.5, y: 410 / 800 },
      });
      // No touch, and no control taken.
      expect(sent.filter((op) => op.action !== 'frame_ack' && op.action !== 'resize')).toEqual([]);
      expect(screen.getByTestId('sim-select-card')).toHaveTextContent('Sign in');
      expect(screen.getByTestId('sim-select-card')).toHaveTextContent('Button');
      expect(screen.getByTestId('sim-select-outline')).toBeInTheDocument();
      fireEvent.click(screen.getByRole('button', { name: 'Add to Chat' }));
      expect(added).toEqual(['On Pixel 9: button "Sign in". Picture: /shots/pick.png']);
      expect(screen.queryByTestId('sim-select-card')).not.toBeInTheDocument();
    } finally {
      box.mockRestore();
      globalThis.ResizeObserver = original;
    }
  });

  it('lets only Escape and the shortcuts reach the simulator while selecting, and lifts a finger first', async () => {
    const original = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      constructor(private readonly report: () => void) {}
      observe() {
        this.report();
      }
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    const box = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockReturnValue({ width: 400, height: 800, left: 0, top: 0 } as DOMRect);
    // jsdom has no pointer capture.
    Object.defineProperty(HTMLElement.prototype, 'setPointerCapture', {
      value: vi.fn(),
      configurable: true,
    });
    try {
      const { send, sent, clipboard } = setup();
      await send({
        type: 'sim',
        sim: sim({ screen: { width: 400, height: 800, orientation: 'portrait' } }),
      });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 1, data: 'x', width: 400, height: 800, rotation: 0 });
      const canvas = screen.getByTestId('sim-canvas');
      const input = () => sent.filter((op) => op.action !== 'frame_ack' && op.action !== 'resize');
      fireEvent.pointerDown(canvas, {
        clientX: 200,
        clientY: 400,
        button: 0,
        pointerType: 'mouse',
        pointerId: 1,
      });
      fireEvent.pointerMove(canvas, {
        clientX: 100,
        clientY: 200,
        pointerType: 'mouse',
        pointerId: 1,
      });
      // A key held into selecting keeps its release out of the simulator too.
      fireEvent.keyDown(canvas, { key: 'Shift', code: 'ShiftLeft', shiftKey: true });
      const before = input().length;
      fireEvent.click(screen.getByRole('button', { name: 'Select Element' }));
      // The finger that was down is lifted where it was.
      expect(input().slice(before)).toEqual([
        { action: 'input', event: { kind: 'touch', phase: 'end', x: 0.25, y: 0.25 } },
      ]);
      const lifted = input().length;
      fireEvent.pointerUp(canvas, {
        clientX: 100,
        clientY: 200,
        pointerType: 'mouse',
        pointerId: 1,
      });
      fireEvent.keyDown(canvas, { key: 'a', code: 'KeyA' });
      fireEvent.keyUp(canvas, { key: 'a', code: 'KeyA' });
      fireEvent.keyDown(canvas, { key: 'v', code: 'KeyV', ctrlKey: true });
      fireEvent.wheel(canvas, { clientX: 200, clientY: 400, deltaY: 120 });
      fireEvent.compositionEnd(canvas, { data: 'か' });
      await flush();
      expect(clipboard.readText).not.toHaveBeenCalled();
      expect(input().length).toBe(lifted);
      fireEvent.keyDown(canvas, { key: 's', code: 'KeyS', ctrlKey: true });
      expect(input().slice(lifted)).toEqual([{ action: 'screenshot' }]);
      fireEvent.keyDown(canvas, { key: 'Escape', code: 'Escape' });
      expect(screen.queryByTestId('sim-select-card')).not.toBeInTheDocument();
      fireEvent.keyUp(canvas, { key: 'Escape', code: 'Escape' });
      fireEvent.keyUp(canvas, { key: 'Shift', code: 'ShiftLeft' });
      expect(input().slice(lifted + 1)).toEqual([]);
      // Selecting over, keys reach the simulator again.
      fireEvent.keyDown(canvas, { key: 'a', code: 'KeyA' });
      expect(input().slice(lifted + 1)).toEqual([
        { action: 'input', event: { kind: 'key', action: 'down', code: 'KeyA' } },
        { action: 'input', event: { kind: 'key', action: 'up', code: 'KeyA' } },
      ]);
    } finally {
      box.mockRestore();
      Reflect.deleteProperty(HTMLElement.prototype, 'setPointerCapture');
      globalThis.ResizeObserver = original;
    }
  });

  it('offers no Select Element to a pane that may only watch (C2 v2)', async () => {
    const { send } = setup({ mayDrive: false });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    expect(screen.queryByRole('button', { name: 'Select Element' })).not.toBeInTheDocument();
  });

  it('installs and opens an app dropped on a simulator on this computer', async () => {
    const { send, sent, saveDrop } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const body = screen.getByTestId('sim-canvas').parentElement as HTMLElement;
    const file = new File(['PK'], 'Example.apk');
    fireEvent.dragOver(body, { dataTransfer: { types: ['Files'], files: [file] } });
    expect(screen.getByTestId('sim-drop')).toHaveTextContent('Drop to install and open');
    fireEvent.drop(body, { dataTransfer: { types: ['Files'], files: [file] } });
    await flush();
    expect(saveDrop).toHaveBeenCalledWith(file);
    expect(sent).toEqual([{ action: 'install', path: 'C:\\drops\\1\\Example.apk' }]);
    expect(screen.queryByTestId('sim-drop')).not.toBeInTheDocument();
  });

  it('deletes a drop whose copy arrives after the pane closed, and installs nothing', async () => {
    let saved: (path: string) => void = () => undefined;
    const { send, sent, unmount } = setup({
      saveDrop: () =>
        new Promise<string>((resolve) => {
          saved = resolve;
        }),
    });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const body = screen.getByTestId('sim-canvas').parentElement as HTMLElement;
    fireEvent.drop(body, {
      dataTransfer: { types: ['Files'], files: [new File(['PK'], 'Late.apk')] },
    });
    forgotten.length = 0;
    unmount();
    saved('C:\\drops\\2\\Late.apk');
    await flush();
    expect(sent).toEqual([]);
    expect(forgotten).toEqual(['C:\\drops\\2\\Late.apk']);
  });

  it('says why a dropped file is not installed on another machine’s simulator', async () => {
    const { send, sent, saveDrop } = setup({ machineId: 'm-mac' });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const body = screen.getByTestId('sim-canvas').parentElement as HTMLElement;
    fireEvent.drop(body, {
      dataTransfer: { types: ['Files'], files: [new File(['PK'], 'Example.apk')] },
    });
    await flush();
    expect(saveDrop).not.toHaveBeenCalled();
    expect(sent).toEqual([]);
    expect(
      screen.getByText(
        'This simulator is on Studio. Only one on this computer can take a dropped app.',
      ),
    ).toBeInTheDocument();
  });

  it('types what an input method composed, and nothing for its keys', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const field = screen.getByTestId('sim-keys');
    fireEvent.keyDown(field, { key: 'Process', code: 'KeyN' });
    fireEvent.compositionStart(field);
    fireEvent.compositionEnd(field, { data: 'にほん' });
    expect(sent).toEqual([{ action: 'input', event: { kind: 'text', text: 'にほん' } }]);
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
    expect(screen.getByTestId('sim-cover')).toHaveTextContent(
      'Downloading simulator tools (first use only)',
    );
    await send({ type: 'sim', sim: sim({ power: 'off' }) });
    expect(screen.getByTestId('sim-cover')).toHaveTextContent('Pixel 9 is off.');
    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    await flush();
    expect(requests).toEqual([
      { type: 'sim', project_root: '/p', op: { action: 'open', sim: 'S1', wait: false } },
    ]);
  });

  it('offers Try Again and Choose Another for a simulator that is gone', async () => {
    const { send, opens } = setup({
      reply: () => ({ type: 'sim_list', sims: [sim()], support: [] }),
    });
    await send({ type: 'closed', reason: 'removed', message: 'No simulator S1 here.' });
    expect(screen.getByTestId('sim-cover')).toHaveTextContent('No simulator S1 here.');
    fireEvent.click(screen.getByRole('button', { name: 'Try Again' }));
    await flush();
    expect(opens).toHaveLength(2);
    await send({ type: 'closed', reason: 'removed', message: 'No simulator S1 here.' });
    fireEvent.click(screen.getByRole('button', { name: 'Choose Another…' }));
    await flush();
    expect(screen.getByRole('dialog', { name: 'Simulators' })).toBeInTheDocument();
  });

  it('attaches again when the same simulator is chosen after its stream ended', async () => {
    const { send, opens, onChoose } = setup({
      reply: () => ({ type: 'sim_list', sims: [sim()], support: [] }),
    });
    await send({ type: 'closed', reason: 'removed', message: 'It is gone.' });
    fireEvent.click(screen.getByRole('button', { name: 'Choose Another…' }));
    await flush();
    const picker = screen.getByRole('dialog', { name: 'Simulators' });
    fireEvent.click(within(picker).getByRole('button', { name: /^Pixel 9/ }));
    await flush();
    expect(opens).toEqual(['S1', 'S1']);
    expect(onChoose).toHaveBeenLastCalledWith(sim());
  });

  it('attaches again when an agent shows it again after its stream ended, and not while live', async () => {
    const { send, opens, revive } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    revive(1);
    await flush();
    expect(opens).toHaveLength(1);
    await send({ type: 'closed', reason: 'removed', message: 'Gone' });
    revive(2);
    await flush();
    expect(opens).toHaveLength(2);
  });

  it('shows any other refused attach as an error with Try Again, not as a removed simulator', async () => {
    const { send } = setup();
    await send({ type: 'failed', code: 'SIM_NOT_READY', message: 'It is reconnecting.' });
    expect(screen.getByTestId('sim-cover')).toHaveTextContent('It is reconnecting.');
    expect(screen.getByRole('button', { name: 'Try Again' })).toBeInTheDocument();
    expect(screen.getByTestId('sim-cover')).not.toHaveTextContent(/removed|no longer/i);
  });

  it('says SIM_UNAVAILABLE’s reason without offering another simulator', async () => {
    const { send } = setup();
    await send({
      type: 'failed',
      code: 'SIM_UNAVAILABLE',
      message: 'Simulators are not ready on this machine yet.',
    });
    expect(screen.getByTestId('sim-cover')).toHaveTextContent(
      'Simulators are not ready on this machine yet.',
    );
    expect(screen.queryByRole('button', { name: 'Choose Another…' })).not.toBeInTheDocument();
  });

  it('with a View grant shows the screen and View Only, and no controls', async () => {
    const { send, sent } = setup({ mayDrive: false });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    expect(screen.getByTestId('sim-driver')).toHaveTextContent('builder is driving');
    expect(screen.getByTestId('sim-view-only')).toHaveAttribute(
      'title',
      'You can watch this simulator. Driving it needs Control access to Studio.',
    );
    expect(screen.queryByRole('button', { name: /Take Control/ })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Home' })).not.toBeInTheDocument();
    fireEvent.keyDown(screen.getByTestId('sim-canvas'), { key: 'a', code: 'KeyA' });
    expect(sent).toEqual([]);
    await send({ type: 'sim', sim: sim({ power: 'off' }) });
    expect(screen.queryByRole('button', { name: 'Start' })).not.toBeInTheDocument();
  });

  it.each([
    { mayDrive: false, sizes: 0 },
    { mayDrive: true, sizes: 1 },
  ])('sends a size when measured only if it may drive ($mayDrive)', async ({ mayDrive, sizes }) => {
    // jsdom has no ResizeObserver; give the canvas one that reports at once.
    const original = globalThis.ResizeObserver;
    globalThis.ResizeObserver = class {
      constructor(private readonly report: () => void) {}
      observe() {
        this.report();
      }
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
    const box = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockReturnValue({ width: 400, height: 800, left: 0, top: 0 } as DOMRect);
    try {
      const { send, sent } = setup({ mayDrive });
      await send({
        type: 'sim',
        sim: sim({ screen: { width: 400, height: 800, orientation: 'portrait' } }),
      });
      await send({ type: 'live' });
      await flush();
      expect(sent.filter((op) => op.action === 'resize')).toHaveLength(sizes);
      expect(sent.filter((op) => op.action !== 'frame_ack' && op.action !== 'resize')).toEqual([]);
    } finally {
      box.mockRestore();
      globalThis.ResizeObserver = original;
    }
  });

  it('never leaves a key down: each press goes whole on key-down, and blur or key-up sends nothing', async () => {
    const { send, sent } = setup();
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    const canvas = screen.getByTestId('sim-canvas');
    fireEvent.keyDown(canvas, { key: 'Shift', code: 'ShiftLeft', shiftKey: true });
    fireEvent.keyDown(canvas, { key: 'A', code: 'KeyA', shiftKey: true });
    fireEvent.keyDown(canvas, { key: 'Control', code: 'ControlLeft', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 'c', code: 'KeyC', ctrlKey: true });
    fireEvent.keyDown(canvas, { key: 'v', code: 'KeyV', ctrlKey: true });
    // Focus leaves with Shift and Control still held: nothing is down on the simulator.
    fireEvent.blur(canvas);
    fireEvent.keyUp(canvas, { key: 'Shift', code: 'ShiftLeft' });
    await flush();
    const keys = sent.flatMap((op) =>
      op.action === 'input' && op.event.kind === 'key' ? [op.event] : [],
    );
    const held = new Map<string, number>();
    for (const key of keys) {
      held.set(key.code, (held.get(key.code) ?? 0) + (key.action === 'down' ? 1 : -1));
      expect(held.get(key.code)).toBeGreaterThanOrEqual(0);
    }
    expect([...held.values()].every((count) => count === 0)).toBe(true);
    expect(keys.map((key) => `${key.action} ${key.code}`)).toEqual([
      'down ShiftLeft',
      'down KeyA',
      'up KeyA',
      'up ShiftLeft',
      'down ControlLeft',
      'down KeyC',
      'up KeyC',
      'up ControlLeft',
    ]);
  });

  it('offers Copy Path for a screenshot saved on another machine', async () => {
    const { send, clipboard } = setup({ machineId: 'm-mac' });
    await send({ type: 'sim', sim: sim() });
    await send({ type: 'live' });
    await send({ type: 'saved', what: 'screenshot', path: '/Users/j/shot.png' });
    expect(screen.getByText('Screenshot saved on Studio')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Copy Path' }));
    expect(clipboard.writeText).toHaveBeenCalledWith('/Users/j/shot.png');
  });
});

describe('SimPaneView picker', () => {
  it('lists simulators by platform, says iOS needs a Mac on Windows, and starts the one chosen', async () => {
    const off = sim({ sim_id: 'S2', name: 'Pixel 8', power: 'off', claim: null });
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
    const android = screen.getByRole('region', { name: 'Android' });
    expect(within(android).getByText('Android 16 · On · Used by builder')).toBeInTheDocument();
    expect(
      within(screen.getByRole('region', { name: 'iPhone and iPad' })).getByText(
        'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Shut down Pixel 9' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Pixel 8/ }));
    await flush();
    expect(requests.at(-1)).toEqual({
      type: 'sim',
      project_root: '/p',
      op: { action: 'open', sim: 'S2', wait: false },
    });
    expect(onChoose).toHaveBeenCalledWith({ ...off, power: 'booting' });
  });

  it('sets up PurePoint’s own simulator on a platform with none', async () => {
    const made = sim({ sim_id: 'PP', name: 'PurePoint Pixel', made_by_purepoint: true });
    const { requests, onChoose } = setup({
      simId: null,
      reply: (request) =>
        request.type === 'sim' && request.op.action === 'list'
          ? { type: 'sim_list', sims: [], support: [{ platform: 'android', available: true }] }
          : { type: 'sim', sim: made },
    });
    await flush();
    fireEvent.click(screen.getByRole('button', { name: 'Set Up an Android Phone' }));
    await flush();
    expect(requests.at(-1)).toEqual({
      type: 'sim',
      project_root: '/p',
      op: { action: 'open', platform: 'android', wait: false },
    });
    expect(onChoose).toHaveBeenCalledWith(made);
  });

  it('says when the machine can’t run simulators, and what is missing', async () => {
    setup({
      simId: null,
      reply: () => ({
        type: 'sim_list',
        sims: [],
        support: [{ platform: 'android', available: false, reason: 'No Android SDK found.' }],
      }),
    });
    await flush();
    expect(screen.getByTestId('sim-missing')).toHaveTextContent(
      'This machine can’t run simulators yet',
    );
    expect(screen.getByText('No Android SDK found.')).toBeInTheDocument();
    expect(
      screen.getByText(
        'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
      ),
    ).toBeInTheDocument();
  });
});
