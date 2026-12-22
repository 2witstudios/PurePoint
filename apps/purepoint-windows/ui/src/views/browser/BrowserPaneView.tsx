// Port of apps/purepoint-macos/purepoint-macos/Views/Browser/BrowserPaneView.swift and
// BrowserCanvas.swift: a browser pane, a live view of a project's tab in the browser that runs
// headless on its machine (this PC, or a mesh machine). Agents
// drive the same tab with `pu browser`; Take Control stops them until the person hands it back.
//
// The toolbar (back, forward, reload, address, Take Control / Hand Back) sits over a canvas that
// draws the tab's frames and turns mouse, wheel and keyboard input into page input in CSS
// pixels (model/browser.ts). The pane's size and `devicePixelRatio` become the page's viewport.
//
// Differences from Swift:
// - Ctrl+V pastes the clipboard as typed text and Ctrl+C copies the page's selection (Cmd on
//   the Mac). Other Ctrl chords go to the page and on to the app's shortcuts too (they are not
//   swallowed), where the Mac sends Cmd chords to its menus first.
// - SF Symbols without a Lucide entry in the parity matrix: Take Control shows `keyboard`
//   (the Mac's `hand.raised`), Hand Back `person` (`person.fill`).
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type Ref,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { useStore } from 'zustand';
import {
  HOVER_INTERVAL_MS,
  addressFieldText,
  hoverInput,
  isHumanDriving,
  keyInput,
  mouseInput,
  signInDismissalKey,
  signInNotice,
  signingIn,
  viewportOf,
  wheelInput,
  type Size,
} from '../../model/browser.ts';
import type { BrowserInputEvent } from '../../protocol';
import type { OpenBrowserStream } from '../../services/browser.ts';
import {
  BrowserSession,
  type BrowserFrame,
  type BrowserSessionOptions,
} from '../../state/browserSession.ts';
import { Icon } from '../../theme/Icon.tsx';
import './browser.css';

export interface BrowserPaneViewProps {
  /** The project's root on its machine. */
  projectRoot: string;
  /** A remote project's machine; `null` for this PC. */
  machineId: string | null;
  /** That machine's name, when known: where a person has to sign in. */
  machineName?: string | null;
  tabId: string | null;
  url: string | null;
  isFocused: boolean;
  onFocus: () => void;
  /** The pane now shows another tab or page (`WorkspaceRegistry.updateBrowser`). */
  onTabChange: (tabId: string, url: string | null) => void;
  /** Tests stream from a fake; the app from the backend. */
  open?: OpenBrowserStream;
  /** Tests answer the sign-in window's requests; the app sends them to the daemon. */
  request?: BrowserSessionOptions['request'];
  clipboard?: Pick<Clipboard, 'readText' | 'writeText'>;
}

function systemClipboard(): Pick<Clipboard, 'readText' | 'writeText'> | null {
  return typeof navigator !== 'undefined' && 'clipboard' in navigator ? navigator.clipboard : null;
}

export function BrowserPaneView({
  projectRoot,
  machineId,
  machineName = null,
  tabId,
  url,
  isFocused,
  onFocus,
  onTabChange,
  open,
  request,
  clipboard,
}: BrowserPaneViewProps) {
  const clip = clipboard ?? systemClipboard();
  const [session] = useState(
    () =>
      new BrowserSession({
        projectRoot,
        machineId,
        tabId,
        url,
        ...(open === undefined ? {} : { open }),
        ...(request === undefined ? {} : { request }),
        copy: (text) => {
          void clip?.writeText(text).catch(() => undefined);
        },
      }),
  );
  useLayoutEffect(() => {
    session.setOnTabChange(onTabChange);
  }, [onTabChange, session]);
  const [startsBlank] = useState(tabId === null && url === null);
  /** What the person is typing in the address field; `null` while it shows the page's URL. */
  const [draft, setDraft] = useState<string | null>(null);
  const addressRef = useRef<HTMLInputElement>(null);
  const canvasRef = useRef<HTMLDivElement>(null);

  const phase = useStore(session.store, (s) => s.phase);
  const tab = useStore(session.store, (s) => s.tab);
  const frame = useStore(session.store, (s) => s.frame);
  const frameSize = useStore(session.store, (s) => s.frameSize);
  const stream = useStore(session.store, (s) => s.stream);
  const notice = useStore(session.store, (s) => s.notice);
  const host = { isLocal: machineId === null, name: machineName };
  /** The sign-in banner the person closed (`signInDismissalKey`). */
  const [dismissedSignIn, setDismissedSignIn] = useState<string | null>(null);
  const needsWindow = signInNotice(tab, host, dismissedSignIn);
  const inWindow = signingIn(tab, host);

  useEffect(() => {
    session.start();
    return () => {
      session.stop();
    };
  }, [session]);

  useEffect(() => {
    if (startsBlank) addressRef.current?.focus();
  }, [startsBlank]);

  // The field follows the tab's URL unless the person is typing an address.
  const address = draft ?? addressFieldText(tab?.url ?? url);

  // A pane with no page yet keeps the address field's focus; once a page shows, a pane
  // that takes the grid's focus gives the page the keyboard.
  const isBlank = addressFieldText(tab?.url ?? url) === '';
  useEffect(() => {
    if (isFocused && !isBlank && document.activeElement !== addressRef.current) {
      canvasRef.current?.focus({ preventScroll: true });
    }
  }, [isFocused, isBlank]);

  // Paste goes to the stream that took the shortcut: text read after the pane closed, or
  // after it moved to another (or reopened) tab, is dropped rather than typed there.
  // A layout effect, so the flag clears as the pane leaves the page, before passive
  // cleanup: a clipboard read finishing in between types nothing.
  const mounted = useRef(true);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const paste = useCallback(() => {
    const started = session.store.getState();
    if (started.phase.kind !== 'live') return;
    clip?.readText().then(
      (text) => {
        const now = session.store.getState();
        if (!mounted.current || now.phase.kind !== 'live' || now.stream !== started.stream) return;
        if (text !== '') session.input({ kind: 'text', text });
      },
      () => undefined,
    );
  }, [clip, session]);

  const human = isHumanDriving(tab);
  // The window opens on the project's machine: offered for this machine's projects only.
  const canSignIn = host.isLocal && inWindow === null;
  return (
    <div className="browser-pane" data-testid="browser-pane">
      <form
        className="browser-toolbar"
        onSubmit={(event) => {
          event.preventDefault();
          session.navigate(address);
          setDraft(null);
          canvasRef.current?.focus({ preventScroll: true });
        }}
      >
        <button
          type="button"
          className="browser-toolbar-button"
          aria-label="Back"
          title="Back"
          disabled={!(tab?.can_go_back ?? false)}
          onClick={() => {
            session.goBack();
          }}
        >
          <Icon name="chevron.left" size={14} />
        </button>
        <button
          type="button"
          className="browser-toolbar-button"
          aria-label="Forward"
          title="Forward"
          disabled={!(tab?.can_go_forward ?? false)}
          onClick={() => {
            session.goForward();
          }}
        >
          <Icon name="chevron.right" size={14} />
        </button>
        <button
          type="button"
          className="browser-toolbar-button"
          aria-label="Reload"
          title="Reload"
          data-loading={tab?.loading === true}
          onClick={() => {
            session.reload();
          }}
        >
          <Icon name="arrow.clockwise" size={14} />
        </button>
        <input
          ref={addressRef}
          className="browser-address"
          aria-label="Address"
          placeholder="Address, e.g. localhost:3000"
          spellCheck={false}
          autoCapitalize="off"
          autoComplete="off"
          value={address}
          onChange={(event) => {
            setDraft(event.target.value);
          }}
          onFocus={(event) => {
            setDraft(address);
            event.target.select();
          }}
          onBlur={() => {
            setDraft(null);
          }}
        />
        {canSignIn && (
          <button
            type="button"
            className="browser-toolbar-button"
            aria-label="Sign In in a Window"
            title="Sign in to this site in a browser window, with Google, a passkey or a password manager"
            disabled={phase.kind !== 'live'}
            onClick={() => {
              session.signIn();
            }}
          >
            <Icon name="key" size={14} />
          </button>
        )}
        {human ? (
          <button
            type="button"
            className="browser-toolbar-button browser-driver"
            data-driver="human"
            title="You are driving: agents' page actions are refused until you hand the tab back or the last pane watching this tab closes."
            onClick={() => {
              session.setHumanDriving(false);
            }}
          >
            <Icon name="person" size={14} />
            <span>Hand Back</span>
          </button>
        ) : (
          <button
            type="button"
            className="browser-toolbar-button browser-driver"
            data-driver="agent"
            title="Take the tab from agents: their page actions are refused until you hand it back or the last pane watching this tab closes."
            onClick={() => {
              session.setHumanDriving(true);
            }}
          >
            <Icon name="keyboard" size={14} />
            <span>Take Control</span>
          </button>
        )}
      </form>
      <div className="browser-body">
        <BrowserCanvas
          ref={canvasRef}
          frame={frame}
          stream={stream}
          liveStream={() => session.store.getState().stream}
          cssSize={frameSize}
          onInput={(event) => {
            session.input(event);
          }}
          onResize={(width, height, scale) => {
            session.resize(width, height, scale);
          }}
          onDrawn={(seq) => {
            session.frameDrawn(seq);
          }}
          onCopy={() => {
            session.copySelection();
          }}
          onPaste={paste}
          onFocus={() => {
            addressRef.current?.blur();
            onFocus();
          }}
        />
        {phase.kind === 'connecting' && frame === null && (
          <div className="browser-overlay" data-testid="browser-connecting">
            <span className="browser-spinner" aria-hidden="true" />
            <span className="browser-overlay-text">Connecting to the browser…</span>
          </div>
        )}
        {phase.kind === 'closed' && (
          <BrowserMessage
            text="This browser tab was closed."
            action="Reopen"
            onAction={() => {
              session.reopen();
            }}
          />
        )}
        {phase.kind === 'failed' && (
          <BrowserMessage
            text={phase.message}
            action="Try Again"
            onAction={() => {
              session.reopen();
            }}
          />
        )}
        {inWindow !== null && (
          <div className="browser-sign-in" role="status" data-testid="browser-sign-in">
            <Icon name="key" size={14} />
            <span className="browser-sign-in-text">{inWindow.text}</span>
            {inWindow.canFinish && (
              <button
                type="button"
                className="browser-message-button"
                onClick={() => {
                  session.finishSignIn();
                }}
              >
                Done
              </button>
            )}
          </div>
        )}
        {needsWindow !== null && (
          <div className="browser-sign-in" role="alert" data-testid="browser-sign-in-needed">
            <Icon name="key" size={14} />
            <span className="browser-sign-in-text">{needsWindow}</span>
            {canSignIn && (
              <button
                type="button"
                className="browser-message-button browser-sign-in-action"
                disabled={phase.kind !== 'live'}
                onClick={() => {
                  session.signIn();
                }}
              >
                Sign In…
              </button>
            )}
            <button
              type="button"
              className="browser-sign-in-dismiss"
              aria-label="Dismiss"
              onClick={() => {
                const needed = tab?.sign_in_needed ?? null;
                setDismissedSignIn(needed === null ? null : signInDismissalKey(needed));
              }}
            >
              <Icon name="xmark" size={12} />
            </button>
          </div>
        )}
        {notice !== null && (
          <div className="browser-notice" role="status">
            {notice}
          </div>
        )}
      </div>
    </div>
  );
}

function BrowserMessage({
  text,
  action,
  onAction,
}: {
  text: string;
  action: string;
  onAction: () => void;
}) {
  return (
    <div className="browser-overlay browser-message" data-testid="browser-message">
      <Icon name="globe" size={28} className="browser-message-icon" />
      <span className="browser-overlay-text">{text}</span>
      <button type="button" className="browser-message-button" onClick={onAction}>
        {action}
      </button>
    </div>
  );
}

interface BrowserCanvasProps {
  ref: Ref<HTMLDivElement>;
  frame: BrowserFrame | null;
  /** The attach stream now live; a new one drops the old stream's pending frames. */
  stream: number;
  /**
   * The live stream right now, read from the session: it moves on before React re-renders,
   * so a decode finishing in between still sees that its frame's stream has ended.
   */
  liveStream: () => number;
  /** The CSS viewport of the newest frame; input maps with it until a frame is drawn. */
  cssSize: Size;
  onInput: (event: BrowserInputEvent) => void;
  onResize: (width: number, height: number, scale: number) => void;
  onDrawn: (seq: number) => void;
  onCopy: () => void;
  onPaste: () => void;
  onFocus: () => void;
}

/** Decodes a frame's base64 JPEG (an `ImageBitmap` where the page has one). */
async function decodeFrame(data: string): Promise<CanvasImageSource> {
  const image = new Image();
  image.src = `data:image/jpeg;base64,${data}`;
  await image.decode();
  return image;
}

/** Swift `BrowserCanvas`: draws frames, reports its size, and maps input to the page. */
function BrowserCanvas({
  ref,
  frame,
  stream,
  liveStream,
  cssSize,
  onInput,
  onResize,
  onDrawn,
  onCopy,
  onPaste,
  onFocus,
}: BrowserCanvasProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const box = useRef<HTMLDivElement | null>(null);
  const lastHover = useRef(0);
  const drawnSeq = useRef(-1);
  /**
   * The CSS viewport of the frame on screen. A newer frame's size arrives before its
   * picture decodes; until it draws, clicks land on the old picture, so they map with this.
   */
  const drawnSize = useRef<Size | null>(null);
  /** Bumped when the tab closes or a new stream starts, so a decode started before it never draws. */
  const epoch = useRef(0);
  /** The attach stream whose frames the canvas shows. */
  const frameStream = useRef<number | null>(null);
  const unmounted = useRef(false);
  const handlers = useRef({ onResize, onDrawn, liveStream });
  useLayoutEffect(() => {
    handlers.current = { onResize, onDrawn, liveStream };
  });

  const setBox = useCallback(
    (element: HTMLDivElement | null) => {
      box.current = element;
      if (typeof ref === 'function') ref(element);
      else if (ref !== null) ref.current = element;
    },
    [ref],
  );

  // The pane's size (and density) is the page's viewport.
  useEffect(() => {
    const element = box.current;
    if (element === null || typeof ResizeObserver === 'undefined') return;
    const report = () => {
      const rect = element.getBoundingClientRect();
      const viewport = viewportOf(rect.width, rect.height, window.devicePixelRatio);
      if (viewport === null) return;
      const target = canvas.current;
      if (target !== null) {
        target.width = Math.round(viewport.width * viewport.scale);
        target.height = Math.round(viewport.height * viewport.scale);
      }
      handlers.current.onResize(viewport.width, viewport.height, viewport.scale);
    };
    const observer = new ResizeObserver(report);
    observer.observe(element);
    report();
    return () => {
      observer.disconnect();
    };
  }, []);

  // A new attach stream (a reconnect, or a lost tab replaced without a close) starts
  // a new epoch as soon as it is live, before its first frame: a frame of the old
  // stream still decoding then neither draws nor acks on the new one. Declared
  // before the draw effect, so it runs first when both change together.
  useEffect(() => {
    if (stream === frameStream.current) return;
    frameStream.current = stream;
    epoch.current += 1;
    drawnSeq.current = -1;
  }, [stream]);

  // Draw each frame, then ack it: the daemon sends at most two ahead of the screen.
  // A newer frame never cancels an older one's decode (when decoding is slower
  // than frames arrive, that would starve the canvas); `seq` keeps an older frame
  // from painting over a newer one. Only unmounting, a closed tab or a new attach
  // stream (a reconnect, or a lost tab replaced without a close) starts a new
  // `epoch`, which drops pending draws: a replaced tab numbers its frames from 1.
  useEffect(() => {
    if (frame === null) {
      // The tab closed (or reopens): blank the page; a new tab numbers its frames afresh.
      epoch.current += 1;
      if (drawnSeq.current >= 0) {
        const target = canvas.current;
        target?.getContext('2d')?.clearRect(0, 0, target.width, target.height);
        drawnSeq.current = -1;
      }
      drawnSize.current = null;
      return;
    }
    const { seq, data } = frame;
    if (frame.stream !== frameStream.current) {
      // A frame from a stream the canvas has not seen go live yet (the stream effect
      // normally runs first). The old picture stays until this frame replaces it.
      frameStream.current = frame.stream;
      epoch.current += 1;
      drawnSeq.current = -1;
    }
    const startedIn = epoch.current;
    decodeFrame(data)
      .then((image) => {
        const target = canvas.current;
        const current =
          startedIn === epoch.current && frame.stream === handlers.current.liveStream();
        if (unmounted.current || !current || target === null) return;
        if (seq < drawnSeq.current) return; // a newer frame is already on screen
        drawnSeq.current = seq;
        target.getContext('2d')?.drawImage(image, 0, 0, target.width, target.height);
        drawnSize.current = { width: frame.width, height: frame.height };
      })
      .catch(() => undefined)
      .finally(() => {
        // Ack frames this stream sent once they are handled: drawn, superseded by a
        // newer drawn frame, or undecodable (unacked, it would pin one of only two
        // flow-control slots and stall the pane). A frame from before the tab closed
        // or the stream changed belongs to an old stream and is never acked on the new one,
        // and nothing is acked once the canvas is gone.
        if (unmounted.current || canvas.current === null || startedIn !== epoch.current) return;
        if (frame.stream !== handlers.current.liveStream()) return;
        handlers.current.onDrawn(seq);
      });
  }, [frame]);

  // A layout effect, so the flag flips as the canvas leaves the page, before passive
  // cleanup: a decode settling in between neither draws nor acks.
  useLayoutEffect(() => {
    unmounted.current = false;
    return () => {
      unmounted.current = true;
    };
  }, []);

  /** The page size input maps to: the picture on screen, else the newest frame's. */
  const pageSize = (): Size => drawnSize.current ?? cssSize;

  const geometry = (clientX: number, clientY: number) => {
    const rect = box.current?.getBoundingClientRect();
    const view = { width: rect?.width ?? 0, height: rect?.height ?? 0 };
    return { x: clientX - (rect?.left ?? 0), y: clientY - (rect?.top ?? 0), view };
  };

  const mouse = (event: ReactMouseEvent<HTMLDivElement>) => {
    const { x, y, view } = geometry(event.clientX, event.clientY);
    return {
      view,
      input: {
        x,
        y,
        button: event.button,
        // The click count on `mousedown`/`mouseup` (0 on moves).
        detail: event.detail,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
      },
    };
  };

  return (
    <div
      ref={setBox}
      className="browser-canvas"
      data-testid="browser-canvas"
      tabIndex={0}
      onPointerDown={(event) => {
        // Captured, so a drag that leaves the pane keeps reaching the page until release.
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onMouseDown={(event) => {
        event.currentTarget.focus({ preventScroll: true });
        onFocus();
        const { view, input } = mouse(event);
        onInput(mouseInput('down', input, view, pageSize()));
      }}
      onMouseUp={(event) => {
        const { view, input } = mouse(event);
        onInput(mouseInput('up', input, view, pageSize()));
      }}
      onMouseMove={(event) => {
        const { view, input } = mouse(event);
        if ((event.buttons & 1) !== 0) {
          onInput(mouseInput('move', { ...input, button: 0, detail: 0 }, view, pageSize()));
          return;
        }
        const now = performance.now();
        if (now - lastHover.current < HOVER_INTERVAL_MS) return;
        lastHover.current = now;
        onInput(hoverInput(input, view, pageSize()));
      }}
      onContextMenu={(event) => {
        event.preventDefault();
      }}
      onWheel={(event) => {
        const { x, y, view } = geometry(event.clientX, event.clientY);
        onInput(
          wheelInput(
            {
              x,
              y,
              deltaX: event.deltaX,
              deltaY: event.deltaY,
              deltaMode: event.deltaMode,
              altKey: event.altKey,
              ctrlKey: event.ctrlKey,
              metaKey: event.metaKey,
              shiftKey: event.shiftKey,
            },
            view,
            pageSize(),
          ),
        );
      }}
      onKeyDown={(event) => {
        handleKey(event, true);
      }}
      onKeyUp={(event) => {
        handleKey(event, false);
      }}
    >
      <canvas ref={canvas} className="browser-canvas-surface" />
    </div>
  );

  function handleKey(event: ReactKeyboardEvent<HTMLDivElement>, down: boolean) {
    const action = keyInput(event, down);
    switch (action.kind) {
      case 'paste':
        event.preventDefault();
        onPaste();
        return;
      case 'copy':
        event.preventDefault();
        onCopy();
        return;
      case 'ignore':
        return;
      case 'send':
        onInput(action.event);
        // A chord also reaches the app's shortcuts (hotkeys skip prevented keys); everything
        // else is the page's alone (Tab must not move focus out of the pane).
        if (!(event.ctrlKey && !event.altKey) && !event.metaKey) event.preventDefault();
        return;
    }
  }
}
