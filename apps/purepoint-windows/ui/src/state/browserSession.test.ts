// Tests for the BrowserSession.swift port's state and actions, over a fake backend stream.
import { describe, expect, it, vi } from 'vitest';
import type { BrowserOp, BrowserTabInfo } from '../protocol';
import type {
  BrowserOpenOptions,
  BrowserStream,
  BrowserStreamEvent,
  OpenBrowserStream,
} from '../services/browser';
import { BrowserSession, type BrowserSessionOptions } from './browserSession';

interface FakeStream {
  readonly projectRoot: string;
  readonly options: BrowserOpenOptions;
  readonly emit: (event: BrowserStreamEvent) => void;
  readonly sent: BrowserOp[];
  /** The stream each sent op was bound to. */
  readonly bound: (number | undefined)[];
  closed: boolean;
}

/** A backend whose streams the test drives; each open resolves at once unless held. */
function fakeBackend() {
  const streams: FakeStream[] = [];
  const open: OpenBrowserStream = (projectRoot, options, onEvent) => {
    const fake: FakeStream = {
      projectRoot,
      options,
      emit: onEvent,
      sent: [],
      bound: [],
      closed: false,
    };
    streams.push(fake);
    const stream: BrowserStream = {
      id: streams.length,
      send: (op, live) => {
        fake.sent.push(op);
        fake.bound.push(live);
        return Promise.resolve();
      },
      close: () => {
        fake.closed = true;
        return Promise.resolve();
      },
    };
    return Promise.resolve(stream);
  };
  return { open, streams };
}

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

async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

function makeSession(overrides: Partial<BrowserSessionOptions> = {}) {
  const backend = fakeBackend();
  const onTabChange = vi.fn();
  const copy = vi.fn();
  const session = new BrowserSession({
    projectRoot: '/p',
    machineId: 'm1',
    tabId: null,
    url: 'http://localhost:3000/',
    onTabChange,
    open: backend.open,
    copy,
    ...overrides,
  });
  const stream = (index = 0): FakeStream => {
    const found = backend.streams[index];
    if (found === undefined) throw new Error(`no stream ${String(index)}`);
    return found;
  };
  return { session, backend, onTabChange, copy, stream };
}

describe('BrowserSession', () => {
  it('givenStartShouldOpenAStreamOnTheProjectsMachineWithItsTabAndPage', async () => {
    const { session, stream, backend } = makeSession({ tabId: 't0' });
    session.start();
    session.start(); // once only
    await settle();
    expect(backend.streams).toHaveLength(1);
    expect(stream().projectRoot).toBe('/p');
    expect(stream().options).toEqual({
      tabId: 't0',
      url: 'http://localhost:3000/',
      machineId: 'm1',
    });
    expect(session.state.phase).toEqual({ kind: 'connecting' });
  });

  it('givenTabEventsShouldRecordANewTabOrPageOnlyWhenItChanges', async () => {
    const { session, stream, onTabChange } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'tab', tab: tab() });
    stream().emit({ type: 'tab', tab: tab({ loading: true }) });
    stream().emit({ type: 'tab', tab: tab({ url: 'http://localhost:3000/b' }) });
    // A blank page keeps the last real page as the one to reopen.
    stream().emit({ type: 'tab', tab: tab({ url: 'about:blank' }) });
    stream().emit({ type: 'live' });
    expect(onTabChange.mock.calls).toEqual([
      ['t1', 'http://localhost:3000/'],
      ['t1', 'http://localhost:3000/b'],
      ['t1', 'http://localhost:3000/b'],
    ]);
    expect(session.state.phase).toEqual({ kind: 'live' });
    expect(session.state.tab?.url).toBe('about:blank');
  });

  it('givenResizeBeforeTheStreamExistsShouldSendItOnceItDoesAndSkipRepeats', async () => {
    const { session, stream } = makeSession();
    session.start();
    session.resize(640, 400, 1.5);
    await settle();
    session.resize(640, 400, 1.5);
    session.resize(0, 400, 1.5);
    session.resize(800, 400, 1.5);
    expect(stream().sent).toEqual([
      { action: 'resize', width: 640, height: 400, scale: 1.5 },
      { action: 'resize', width: 800, height: 400, scale: 1.5 },
    ]);
  });

  it('givenFramesShouldShowThemAndAckOnlyOnceDrawn', async () => {
    const { session, stream } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'live' });
    stream().emit({ type: 'frame', seq: 3, data: '/9j/', width: 1024, height: 768 });
    expect(session.state.frame).toEqual({
      stream: 1,
      seq: 3,
      data: '/9j/',
      width: 1024,
      height: 768,
    });
    expect(session.state.frameSize).toEqual({ width: 1024, height: 768 });
    expect(stream().sent).toEqual([]);
    session.frameDrawn(3);
    expect(stream().sent).toEqual([{ action: 'frame_ack', seq: 3 }]);
  });

  it('givenActionsShouldSendTheirOpsOnTheStream', async () => {
    const { session, stream } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'live' });
    session.navigate('  localhost:5173 ');
    session.navigate('   ');
    session.goBack();
    session.goForward();
    session.reload();
    session.setHumanDriving(true);
    session.setHumanDriving(false);
    session.input({ kind: 'text', text: 'hi' });
    expect(stream().sent).toEqual([
      { action: 'navigate', url: 'localhost:5173' },
      { action: 'history', direction: 'back' },
      { action: 'history', direction: 'forward' },
      { action: 'history', direction: 'reload' },
      { action: 'control', driver: 'human' },
      { action: 'control', driver: 'agent' },
      { action: 'input', event: { kind: 'text', text: 'hi' } },
    ]);
  });

  it('givenOpsShouldBeBoundToTheLiveStreamAsTheBackendNumbersIt', async () => {
    const { session, stream, backend } = makeSession();
    session.start();
    await settle();
    // Before any stream is live, ops name stream 0, which none has (the backend keeps
    // only the resize).
    session.resize(640, 400, 1);
    stream().emit({ type: 'live' });
    session.frameDrawn(1);
    // An ack made while reconnecting still names the stream that ended, so the backend
    // drops it if it arrives after the next stream is live.
    stream().emit({ type: 'retrying', attempt: 1, delayMs: 300, message: 'down' });
    session.frameDrawn(2);
    // The backend's second live stream.
    stream().emit({ type: 'live' });
    session.frameDrawn(1);
    expect(stream().bound).toEqual([0, 1, 1, 2]);
    // A reopen starts a new backend session, which numbers its streams from 1 again,
    // while the store's own count (for the canvas) carries on.
    session.reopen();
    await settle();
    const reopened = backend.streams[1];
    if (reopened === undefined) throw new Error('no reopened stream');
    reopened.emit({ type: 'live' });
    session.frameDrawn(1);
    expect(reopened.bound.at(-1)).toBe(1);
    expect(session.state.stream).toBe(3);
  });

  it('givenCopyShouldPutTheSelectionOnTheClipboardOnce', async () => {
    const { session, stream, copy } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'live' });
    session.copySelection();
    expect(stream().sent[0]).toMatchObject({ action: 'eval' });
    stream().emit({ type: 'eval_result', value: 'selected' });
    stream().emit({ type: 'eval_result', value: 'again' });
    expect(copy.mock.calls).toEqual([['selected']]);
  });

  it('givenRetriesShouldSayConnectingThenFailedAfterThree', async () => {
    const { session, stream } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'retrying', attempt: 3, delayMs: 300, message: 'down' });
    expect(session.state.phase).toEqual({ kind: 'connecting' });
    stream().emit({ type: 'retrying', attempt: 4, delayMs: 2000, message: 'down' });
    expect(session.state.phase).toEqual({ kind: 'failed', message: 'down' });
    stream().emit({ type: 'live' });
    expect(session.state.phase).toEqual({ kind: 'live' });
  });

  it('givenClosedTabShouldReopenANewTabOnTheLastPage', async () => {
    const { session, stream } = makeSession({ tabId: 't0', url: null });
    session.start();
    await settle();
    stream().emit({ type: 'tab', tab: tab({ tab_id: 't0', url: 'http://localhost:8080/x' }) });
    stream().emit({ type: 'frame', seq: 1, data: 'x', width: 1, height: 1 });
    stream().emit({ type: 'closed' });
    expect(session.state.phase).toEqual({ kind: 'closed' });
    expect(session.state.frame).toBeNull();
    expect(stream().closed).toBe(true);

    session.reopen();
    await settle();
    expect(stream(1).options).toEqual({
      tabId: null,
      url: 'http://localhost:8080/x',
      machineId: 'm1',
    });
    expect(session.state.phase).toEqual({ kind: 'connecting' });
  });

  it('givenFinalFailureShouldShowItsMessage', async () => {
    const { session, stream } = makeSession();
    session.start();
    await settle();
    stream().emit({ type: 'failed', code: 'BROWSER_NOT_FOUND', message: 'Install Chrome' });
    expect(session.state.phase).toEqual({ kind: 'failed', message: 'Install Chrome' });
  });

  it('givenOpenFailsShouldFail', async () => {
    const session = new BrowserSession({
      projectRoot: '/p',
      machineId: null,
      tabId: null,
      url: null,
      open: () => Promise.reject(new Error('no backend')),
    });
    session.start();
    await settle();
    expect(session.state.phase).toEqual({ kind: 'failed', message: 'no backend' });
  });

  it('givenStopShouldCloseTheStreamAndDropItsLateEvents', async () => {
    const { session, stream } = makeSession();
    session.start();
    await settle();
    session.stop();
    expect(stream().closed).toBe(true);
    stream().emit({ type: 'tab', tab: tab() });
    expect(session.state.tab).toBeNull();
    session.goBack();
    expect(stream().sent).toEqual([]);
  });

  it('givenStopBeforeTheStreamOpensShouldCloseItWhenItArrives', async () => {
    const { session, stream } = makeSession();
    session.start();
    session.stop();
    await settle();
    expect(stream().closed).toBe(true);
  });

  it('givenNoticeShouldShowItForAWhile', async () => {
    const timers: (() => void)[] = [];
    const { session, stream } = makeSession({
      setTimer: (run) => timers.push(run),
      clearTimer: () => undefined,
    });
    session.start();
    await settle();
    stream().emit({ type: 'notice', code: 'BROWSER_NAVIGATION_FAILED', message: 'net::ERR' });
    expect(session.state.notice).toBe('net::ERR');
    timers.forEach((run) => {
      run();
    });
    expect(session.state.notice).toBeNull();
  });
});
