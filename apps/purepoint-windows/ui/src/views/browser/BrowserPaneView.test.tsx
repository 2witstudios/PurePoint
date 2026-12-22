// Tests for the BrowserPaneView.swift port: toolbar, overlays and input, over a fake stream.
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { BrowserOp, BrowserTabInfo } from '../../protocol';
import type { BrowserStreamEvent, OpenBrowserStream } from '../../services/browser.ts';
import { BrowserPaneView, type BrowserPaneViewProps } from './BrowserPaneView.tsx';

function tab(overrides: Partial<BrowserTabInfo> = {}): BrowserTabInfo {
  return {
    tab_id: 't1',
    url: 'http://localhost:3000/',
    title: '',
    loading: false,
    driver: 'agent',
    can_go_back: false,
    can_go_forward: false,
    width: 1280,
    height: 800,
    ...overrides,
  };
}

function setup(
  props: {
    tabId?: string | null;
    url?: string | null;
    machineId?: string | null;
    machineName?: string | null;
    request?: BrowserPaneViewProps['request'];
  } = {},
) {
  const sent: BrowserOp[] = [];
  const opens: { tabId: string | null; url: string | null }[] = [];
  let emit: (event: BrowserStreamEvent) => void = () => undefined;
  const open: OpenBrowserStream = (_root, options, onEvent) => {
    opens.push({ tabId: options.tabId, url: options.url });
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
  const onTabChange = vi.fn();
  const clipboard = {
    readText: vi.fn(() => Promise.resolve('pasted')),
    writeText: vi.fn(() => Promise.resolve()),
  };
  const { unmount } = render(
    <BrowserPaneView
      projectRoot="/p"
      machineId={props.machineId ?? null}
      machineName={props.machineName ?? null}
      {...(props.request === undefined ? {} : { request: props.request })}
      tabId={props.tabId ?? 't1'}
      url={props.url ?? null}
      isFocused
      onFocus={() => undefined}
      onTabChange={onTabChange}
      open={open}
      clipboard={clipboard}
    />,
  );
  const send = async (event: BrowserStreamEvent) => {
    await act(async () => {
      await Promise.resolve();
      emit(event);
    });
  };
  return { sent, opens, send, onTabChange, clipboard, unmount };
}

describe('BrowserPaneView', () => {
  it('connects, then follows the tab: address, history buttons and the driver', async () => {
    const { send, onTabChange } = setup();
    expect(screen.getByTestId('browser-connecting')).toBeInTheDocument();
    await send({ type: 'tab', tab: tab({ can_go_back: true }) });
    await send({ type: 'live' });
    expect(screen.queryByTestId('browser-connecting')).not.toBeInTheDocument();
    expect(screen.getByLabelText('Address')).toHaveValue('http://localhost:3000/');
    expect(screen.getByRole('button', { name: 'Back' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Forward' })).toBeDisabled();
    expect(onTabChange).toHaveBeenCalledWith('t1', 'http://localhost:3000/');
    expect(screen.getByRole('button', { name: /Take Control/ })).toBeInTheDocument();
    await send({ type: 'tab', tab: tab({ driver: 'human' }) });
    expect(screen.getByRole('button', { name: /Hand Back/ })).toBeInTheDocument();
  });

  it('navigates to a typed address and sends toolbar actions', async () => {
    const { send, sent } = setup();
    await send({ type: 'live' });
    const field = screen.getByLabelText('Address');
    fireEvent.focus(field);
    fireEvent.change(field, { target: { value: 'localhost:5173' } });
    fireEvent.submit(field);
    fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
    fireEvent.click(screen.getByRole('button', { name: /Take Control/ }));
    expect(sent).toEqual([
      { action: 'navigate', url: 'localhost:5173' },
      { action: 'history', direction: 'reload' },
      { action: 'control', driver: 'human' },
    ]);
  });

  it('types into the page, pastes the clipboard as text and copies the selection', async () => {
    const { send, sent, clipboard } = setup();
    await send({ type: 'live' });
    const canvas = screen.getByTestId('browser-canvas');
    fireEvent.keyDown(canvas, { key: 'x', code: 'KeyX' });
    fireEvent.keyUp(canvas, { key: 'x', code: 'KeyX' });
    await act(async () => {
      fireEvent.keyDown(canvas, { key: 'v', code: 'KeyV', ctrlKey: true });
      await Promise.resolve();
    });
    fireEvent.keyDown(canvas, { key: 'c', code: 'KeyC', ctrlKey: true });
    await send({ type: 'eval_result', value: 'chosen' });
    expect(sent).toEqual([
      {
        action: 'input',
        event: { kind: 'key', action: 'down', key: 'x', code: 'KeyX', text: 'x', modifiers: 0 },
      },
      {
        action: 'input',
        event: { kind: 'key', action: 'up', key: 'x', code: 'KeyX', text: null, modifiers: 0 },
      },
      { action: 'input', event: { kind: 'text', text: 'pasted' } },
      { action: 'eval', expression: "String(getSelection ? getSelection() : '')" },
    ]);
    expect(clipboard.writeText).toHaveBeenCalledWith('chosen');
  });

  it('drops a paste whose clipboard read finishes on a newer stream', async () => {
    const { send, sent, clipboard } = setup();
    await send({ type: 'live' });
    let release: (text: string) => void = () => undefined;
    clipboard.readText.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          release = resolve;
        }),
    );
    const canvas = screen.getByTestId('browser-canvas');
    fireEvent.keyDown(canvas, { key: 'v', code: 'KeyV', ctrlKey: true });
    // The pane reconnects (or moves to a replacement tab) before the clipboard answers.
    await send({ type: 'live' });
    await act(async () => {
      release('secret');
      await Promise.resolve();
    });
    expect(sent.filter((op) => op.action === 'input')).toEqual([]);
  });

  it('drops a paste whose clipboard read finishes after the pane closed', async () => {
    const { send, sent, clipboard, unmount } = setup();
    await send({ type: 'live' });
    let release: (text: string) => void = () => undefined;
    clipboard.readText.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          release = resolve;
        }),
    );
    fireEvent.keyDown(screen.getByTestId('browser-canvas'), {
      key: 'v',
      code: 'KeyV',
      ctrlKey: true,
    });
    unmount();
    await act(async () => {
      release('secret');
      await Promise.resolve();
    });
    expect(sent.filter((op) => op.action === 'input')).toEqual([]);
  });

  it('offers to reopen a closed tab, on its last page', async () => {
    const { send, opens } = setup({ tabId: 't1', url: 'http://localhost:8080/' });
    await send({ type: 'tab', tab: tab({ url: 'http://localhost:8080/x' }) });
    await send({ type: 'closed' });
    expect(screen.getByText('This browser tab was closed.')).toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Reopen' }));
      await Promise.resolve();
    });
    expect(opens.at(-1)).toEqual({ tabId: null, url: 'http://localhost:8080/x' });
  });

  it('shows a failure with Try Again, and a notice over the page', async () => {
    const { send } = setup();
    await send({ type: 'notice', code: 'BROWSER_NAVIGATION_FAILED', message: 'net::ERR' });
    expect(screen.getByRole('status')).toHaveTextContent('net::ERR');
    await send({ type: 'failed', code: 'BROWSER_NOT_FOUND', message: 'Install Chrome there' });
    expect(screen.getByText('Install Chrome there')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Try Again' })).toBeInTheDocument();
  });

  // BSI-8
  it('moves its tab to the sign-in window and back on one stream', async () => {
    const request = vi.fn<NonNullable<BrowserPaneViewProps['request']>>(() =>
      Promise.resolve({ type: 'ok' }),
    );
    const { send, opens } = setup({ request });
    await send({ type: 'tab', tab: tab() });
    await send({ type: 'live' });
    fireEvent.click(screen.getByRole('button', { name: 'Sign In in a Window' }));
    expect(request).toHaveBeenLastCalledWith({
      type: 'browser',
      project_root: '/p',
      op: { action: 'sign_in', tab_id: 't1', url: null },
    });
    await send({ type: 'tab', tab: tab({ sign_in: true, sign_in_owner: true }) });
    expect(screen.getByTestId('browser-sign-in')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Sign In in a Window' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    expect(request).toHaveBeenLastCalledWith({
      type: 'browser',
      project_root: '/p',
      op: { action: 'sign_in', done: true },
    });
    await send({ type: 'tab', tab: tab() });
    expect(screen.queryByTestId('browser-sign-in')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Reopen' })).not.toBeInTheDocument();
    expect(opens).toHaveLength(1);
  });

  it('waits without Done while another project signs in', async () => {
    const { send } = setup();
    await send({ type: 'live' });
    await send({ type: 'tab', tab: tab({ sign_in: true }) });
    expect(screen.getByTestId('browser-sign-in')).toHaveTextContent('from another project');
    expect(screen.queryByRole('button', { name: 'Done' })).not.toBeInTheDocument();
  });

  it('offers Sign In… on the page that needs it, until dismissed or for another site', async () => {
    const request = vi.fn<NonNullable<BrowserPaneViewProps['request']>>(() =>
      Promise.resolve({ type: 'ok' }),
    );
    const { send } = setup({ request });
    const asked = (site: string) =>
      tab({ sign_in_needed: { site, reason: 'passkey', url: `https://${site}/login` } });
    await send({ type: 'live' });
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    await send({ type: 'tab', tab: asked('example.com') });
    expect(screen.getByRole('alert')).toHaveTextContent(
      'example.com needs a browser window to sign in.',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Sign In…' }));
    expect(request).toHaveBeenLastCalledWith({
      type: 'browser',
      project_root: '/p',
      op: { action: 'sign_in', tab_id: 't1', url: 'https://example.com/login' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    await send({ type: 'tab', tab: asked('other.com') });
    expect(screen.getByRole('alert')).toHaveTextContent('other.com');
    await send({ type: 'tab', tab: tab() });
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('says where to sign in, without a button, for another machine', async () => {
    const { send } = setup({ machineId: 'm1', machineName: 'studio' });
    await send({ type: 'live' });
    await send({
      type: 'tab',
      tab: tab({
        sign_in_needed: {
          site: 'accounts.google.com',
          reason: 'google',
          url: 'https://app.test/',
        },
      }),
    });
    expect(screen.getByRole('alert')).toHaveTextContent('Sign in on studio');
    for (const name of ['Sign In…', 'Sign In in a Window']) {
      expect(screen.queryByRole('button', { name })).not.toBeInTheDocument();
    }
    await send({ type: 'tab', tab: tab({ sign_in: true, sign_in_owner: true }) });
    expect(screen.queryByRole('button', { name: 'Done' })).not.toBeInTheDocument();
  });

  it('draws a frame whose decode outlasts the next frame, and acks both', async () => {
    const decodes: (() => void)[] = [];
    // jsdom has no `decode`: stand one in whose completion the test controls.
    const original = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
    Object.defineProperty(HTMLImageElement.prototype, 'decode', {
      configurable: true,
      value: () => new Promise<void>((resolve) => decodes.push(resolve)),
    });
    const drawImage = vi.fn();
    const getContext = vi
      .spyOn(HTMLCanvasElement.prototype, 'getContext')
      .mockImplementation(() => ({ drawImage, clearRect: vi.fn() }) as never);
    try {
      const { send, sent } = setup();
      await send({ type: 'tab', tab: tab() });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 1, data: 'AAAA', width: 1280, height: 800 });
      // Frame 2 arrives while frame 1 is still decoding.
      await send({ type: 'frame', seq: 2, data: 'BBBB', width: 1280, height: 800 });
      expect(decodes).toHaveLength(2);
      await act(async () => {
        decodes[0]?.();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(drawImage).toHaveBeenCalledTimes(1);
      await act(async () => {
        decodes[1]?.();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(drawImage).toHaveBeenCalledTimes(2);
      const acks = sent.filter((op) => op.action === 'frame_ack').map((op) => op.seq);
      expect(acks).toEqual([1, 2]);
    } finally {
      if (original) Object.defineProperty(HTMLImageElement.prototype, 'decode', original);
      else delete (HTMLImageElement.prototype as { decode?: unknown }).decode;
      getContext.mockRestore();
    }
  });

  it('acks an undecodable frame but never a frame from before the tab reopened', async () => {
    const decodes: { resolve: () => void; reject: (e: Error) => void }[] = [];
    const original = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
    Object.defineProperty(HTMLImageElement.prototype, 'decode', {
      configurable: true,
      value: () => new Promise<void>((resolve, reject) => decodes.push({ resolve, reject })),
    });
    const getContext = vi
      .spyOn(HTMLCanvasElement.prototype, 'getContext')
      .mockImplementation(() => ({ drawImage: vi.fn(), clearRect: vi.fn() }) as never);
    try {
      const { send, sent } = setup();
      const acks = () => sent.filter((op) => op.action === 'frame_ack').map((op) => op.seq);
      await send({ type: 'tab', tab: tab() });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 1, data: 'AAAA', width: 1280, height: 800 });
      await act(async () => {
        decodes[0]?.reject(new Error('corrupt'));
        await Promise.resolve();
        await Promise.resolve();
      });
      // Undecodable, but handled: acked so it cannot pin a flow-control slot.
      expect(acks()).toEqual([1]);
      await send({ type: 'frame', seq: 2, data: 'BBBB', width: 1280, height: 800 });
      // The tab closes while frame 2 decodes; its late decode must not ack.
      await send({ type: 'closed' });
      await act(async () => {
        decodes[1]?.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(acks()).toEqual([1]);
    } finally {
      if (original) Object.defineProperty(HTMLImageElement.prototype, 'decode', original);
      else delete (HTMLImageElement.prototype as { decode?: unknown }).decode;
      getContext.mockRestore();
    }
  });

  it("drops an old tab's pending frame when a lost tab is replaced without a close", async () => {
    const decodes: (() => void)[] = [];
    const original = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
    Object.defineProperty(HTMLImageElement.prototype, 'decode', {
      configurable: true,
      value: () => new Promise<void>((resolve) => decodes.push(resolve)),
    });
    const drawImage = vi.fn();
    const getContext = vi
      .spyOn(HTMLCanvasElement.prototype, 'getContext')
      .mockImplementation(() => ({ drawImage, clearRect: vi.fn() }) as never);
    try {
      const { send, sent } = setup();
      const acks = () => sent.filter((op) => op.action === 'frame_ack').map((op) => op.seq);
      await send({ type: 'tab', tab: tab() });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 5, data: 'AAAA', width: 1280, height: 800 });
      // The connection drops; the backend reopens the lost tab as t2 and reattaches.
      await send({ type: 'tab', tab: tab({ tab_id: 't2' }) });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 1, data: 'BBBB', width: 1280, height: 800 });
      await act(async () => {
        decodes[0]?.(); // t1's frame 5 finishes late
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(drawImage).not.toHaveBeenCalled();
      expect(acks()).toEqual([]);
      await act(async () => {
        decodes[1]?.();
        await Promise.resolve();
        await Promise.resolve();
      });
      // t2's frame 1 draws although t1 had reached frame 5.
      expect(drawImage).toHaveBeenCalledTimes(1);
      expect(acks()).toEqual([1]);
    } finally {
      if (original) Object.defineProperty(HTMLImageElement.prototype, 'decode', original);
      else delete (HTMLImageElement.prototype as { decode?: unknown }).decode;
      getContext.mockRestore();
    }
  });

  it("never draws or acks an old stream's frame once a new stream is live", async () => {
    const decodes: (() => void)[] = [];
    const original = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
    Object.defineProperty(HTMLImageElement.prototype, 'decode', {
      configurable: true,
      value: () => new Promise<void>((resolve) => decodes.push(resolve)),
    });
    const drawImage = vi.fn();
    const getContext = vi
      .spyOn(HTMLCanvasElement.prototype, 'getContext')
      .mockImplementation(() => ({ drawImage, clearRect: vi.fn() }) as never);
    try {
      const { send, sent } = setup();
      const acks = () => sent.filter((op) => op.action === 'frame_ack').map((op) => op.seq);
      await send({ type: 'tab', tab: tab() });
      await send({ type: 'live' });
      await send({ type: 'frame', seq: 5, data: 'AAAA', width: 1280, height: 800 });
      // The lost tab is replaced and the new stream is live, before its first frame.
      await send({ type: 'tab', tab: tab({ tab_id: 't2' }) });
      await send({ type: 'live' });
      await act(async () => {
        decodes[0]?.(); // t1's frame 5 finishes in that gap
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(drawImage).not.toHaveBeenCalled();
      expect(acks()).toEqual([]);
      await send({ type: 'frame', seq: 1, data: 'BBBB', width: 1280, height: 800 });
      await act(async () => {
        decodes[1]?.();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(drawImage).toHaveBeenCalledTimes(1);
      expect(acks()).toEqual([1]);
    } finally {
      if (original) Object.defineProperty(HTMLImageElement.prototype, 'decode', original);
      else delete (HTMLImageElement.prototype as { decode?: unknown }).decode;
      getContext.mockRestore();
    }
  });
});
