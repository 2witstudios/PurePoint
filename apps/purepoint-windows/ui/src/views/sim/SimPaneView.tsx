// A simulator pane (SIM): a live view of an iOS simulator or Android emulator on the project's
// machine (a Mac's iOS simulators for a project on a Mac in the mesh; this PC's Android
// emulators for a project here). Agents drive it with `pu sim`; the person's first touch takes
// control until they hand it back.
//
// The header names the simulator (a menu to switch, start or shut it down), says who is
// driving, and has the buttons this simulator supports. The canvas draws each frame turned
// upright and letterboxed, and turns clicks, drags, the wheel and keys into input as fractions
// of that upright screen (model/sim.ts). Its size, in physical pixels, is what the daemon
// streams at. Shares the browser pane's frame drawing (views/browser/liveFrames.ts) and
// styles.
//
// A grant that only lets this computer watch (`sim_attach` without `sim`) shows the screen
// and who is driving, and no controls.
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type Ref,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { useStore } from 'zustand';
import type { Size } from '../../model/browser.ts';
import {
  type Rect,
  asRotation,
  controlIcon,
  controlLabel,
  drawPlan,
  driverText,
  fitScreen,
  isHumanDriving,
  screenFraction,
  scrollInput,
  simControls,
  simCover,
  simKeyInput,
  simNoun,
  simSubtitle,
  sortSims,
  streamSize,
  touchInput,
  uprightSize,
  type SimControl,
} from '../../model/sim.ts';
import type { SimInfo, SimInputEvent, SimScreen } from '../../protocol';
import type { OpenSimStream } from '../../services/sim.ts';
import {
  SimSession,
  type SimFrame,
  type SimRequest,
  listSims,
  openSim,
} from '../../state/simSession.ts';
import { Icon } from '../../theme/Icon.tsx';
import { useLiveFrames } from '../browser/liveFrames.ts';
import { SimPicker } from './SimPicker.tsx';
import '../browser/browser.css';
import './sim.css';

export interface SimPaneViewProps {
  /** The project's root on its machine. */
  projectRoot: string;
  /** A remote project's machine; `null` for this PC. */
  machineId: string | null;
  /** The simulator shown; `null` while choosing one. */
  simId: string | null;
  /** Its name, for the header before the first state arrives. */
  simName: string | null;
  /** The project runs on a Windows machine: iOS needs a Mac. */
  onWindows: boolean;
  /** This computer may watch but not drive (a View grant). */
  viewOnly: boolean;
  isFocused: boolean;
  onFocus: () => void;
  /** The pane now shows `sim`, or (with `null`) goes back to choosing. */
  onChoose: (sim: SimInfo | null) => void;
  /** An agent of a project this app shows, by name. */
  agentName: (agentId: string) => string | null;
  /** Sends one request to the project's daemon. */
  request: SimRequest;
  /** Tests stream from a fake; the app from the backend. */
  open?: OpenSimStream;
  clipboard?: Pick<Clipboard, 'readText'>;
}

function systemClipboard(): Pick<Clipboard, 'readText'> | null {
  return typeof navigator !== 'undefined' && 'clipboard' in navigator ? navigator.clipboard : null;
}

export function SimPaneView(props: SimPaneViewProps) {
  const { simId } = props;
  if (simId === null) {
    return (
      <div className="browser-pane sim-pane" data-testid="sim-pane">
        <SimPicker
          projectRoot={props.projectRoot}
          request={props.request}
          onWindows={props.onWindows}
          viewOnly={props.viewOnly}
          onChoose={props.onChoose}
        />
      </div>
    );
  }
  // A different simulator is a new session.
  return <SimViewer key={simId} {...props} simId={simId} />;
}

function SimViewer({
  projectRoot,
  machineId,
  simId,
  simName,
  viewOnly,
  isFocused,
  onFocus,
  onChoose,
  agentName,
  request,
  open,
  clipboard,
}: SimPaneViewProps & { simId: string }) {
  const clip = clipboard ?? systemClipboard();
  const [session] = useState(
    () =>
      new SimSession({
        projectRoot,
        machineId,
        simId,
        request,
        ...(open === undefined ? {} : { open }),
      }),
  );
  useLayoutEffect(() => {
    session.setOnSim(onChoose);
  }, [onChoose, session]);
  useEffect(() => {
    session.start();
    return () => {
      session.stop();
    };
  }, [session]);

  const phase = useStore(session.store, (s) => s.phase);
  const sim = useStore(session.store, (s) => s.sim);
  const frame = useStore(session.store, (s) => s.frame);
  const stream = useStore(session.store, (s) => s.stream);
  const notice = useStore(session.store, (s) => s.notice);
  const canvasRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (isFocused) canvasRef.current?.focus({ preventScroll: true });
  }, [isFocused]);

  // Paste goes to the stream that took the shortcut, as in the browser pane.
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

  const cover = simCover(phase, sim, frame !== null);
  const human = isHumanDriving(sim);
  const name = sim?.name ?? simName ?? 'Simulator';
  const control = (item: SimControl) => {
    switch (item.kind) {
      case 'button':
        session.input({ kind: 'button', button: item.button });
        return;
      case 'rotate':
        session.rotate();
        return;
      case 'appearance':
        session.setAppearance(item.next);
        return;
      case 'screenshot':
        session.screenshot();
        return;
      case 'record':
        session.record(item.on);
        return;
    }
  };

  return (
    <div className="browser-pane sim-pane" data-testid="sim-pane">
      <div className="browser-toolbar sim-toolbar">
        <SimMenu
          name={name}
          sim={sim}
          projectRoot={projectRoot}
          request={request}
          viewOnly={viewOnly}
          onPick={onChoose}
          onStart={() => {
            session.boot();
          }}
          onShutDown={() => {
            session.shutDown();
          }}
        />
        <span className="sim-driver-text" data-testid="sim-driver">
          {viewOnly ? `View only · ${driverText(sim, agentName)}` : driverText(sim, agentName)}
        </span>
        <span className="sim-toolbar-spacer" />
        {!viewOnly &&
          simControls(sim).map((item) => (
            <button
              key={`${item.kind}${item.kind === 'button' ? item.button : ''}`}
              type="button"
              className="browser-toolbar-button"
              aria-label={controlLabel(item)}
              title={controlLabel(item)}
              data-recording={item.kind === 'record' && !item.on}
              onClick={() => {
                control(item);
              }}
            >
              <Icon name={controlIcon(item)} size={14} />
            </button>
          ))}
        {!viewOnly &&
          sim !== null &&
          (human ? (
            <button
              type="button"
              className="browser-toolbar-button browser-driver"
              data-driver="human"
              title={`You are driving: agents' actions on this ${simNoun(sim)} are refused until you hand it back or the last pane showing it closes.`}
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
              title={`Take this ${simNoun(sim)} from agents. Touching it does the same.`}
              onClick={() => {
                session.setHumanDriving(true);
              }}
            >
              <Icon name="keyboard" size={14} />
              <span>Take Control</span>
            </button>
          ))}
      </div>
      <div className="browser-body">
        <SimCanvas
          ref={canvasRef}
          frame={frame}
          stream={stream}
          screen={sim?.screen ?? null}
          liveStream={() => session.store.getState().stream}
          interactive={!viewOnly && phase.kind === 'live' && sim?.power === 'on'}
          onInput={(event) => {
            session.input(event);
          }}
          onResize={(width, height) => {
            session.resize(width, height);
          }}
          onDrawn={(seq) => {
            session.frameDrawn(seq);
          }}
          onPaste={paste}
          onFocus={onFocus}
        />
        <SimCoverView
          cover={cover}
          viewOnly={viewOnly}
          onStart={() => {
            session.boot();
          }}
          onRetry={() => {
            session.reopen();
          }}
          onChoose={() => {
            onChoose(null);
          }}
        />
        {notice !== null && (
          <div className="browser-notice" role="status">
            {notice}
          </div>
        )}
      </div>
    </div>
  );
}

function SimCoverView({
  cover,
  viewOnly,
  onStart,
  onRetry,
  onChoose,
}: {
  cover: ReturnType<typeof simCover>;
  viewOnly: boolean;
  onStart: () => void;
  onRetry: () => void;
  onChoose: () => void;
}) {
  switch (cover.kind) {
    case 'none':
      return null;
    case 'connecting':
      return (
        <div className="browser-overlay" data-testid="sim-connecting">
          <span className="browser-spinner" aria-hidden="true" />
          <span className="browser-overlay-text">Connecting to the simulator…</span>
        </div>
      );
    case 'progress':
      return (
        <div className="browser-overlay" data-testid="sim-progress" role="status">
          <span className="browser-spinner" aria-hidden="true" />
          <span className="browser-overlay-text">{cover.message}</span>
          {cover.percent !== null && (
            <progress className="sim-progress" max={100} value={cover.percent} />
          )}
        </div>
      );
    case 'shutting_down':
      return (
        <div className="browser-overlay" data-testid="sim-progress" role="status">
          <span className="browser-spinner" aria-hidden="true" />
          <span className="browser-overlay-text">Shutting down…</span>
        </div>
      );
    case 'off':
      return (
        <div className="browser-overlay browser-message" data-testid="sim-off">
          <Icon name="iphone" size={28} className="browser-message-icon" />
          <span className="browser-overlay-text">{cover.message}</span>
          {!viewOnly && (
            <button type="button" className="browser-message-button" onClick={onStart}>
              Start
            </button>
          )}
        </div>
      );
    case 'ended':
      return (
        <div className="browser-overlay browser-message" data-testid="sim-ended" role="alert">
          <Icon name="iphone" size={28} className="browser-message-icon" />
          <span className="browser-overlay-text">{cover.message}</span>
          <span className="sim-message-buttons">
            {cover.retry && (
              <button type="button" className="browser-message-button" onClick={onRetry}>
                Try Again
              </button>
            )}
            {cover.choose && (
              <button type="button" className="browser-message-button" onClick={onChoose}>
                Choose Another
              </button>
            )}
          </span>
        </div>
      );
  }
}

/** The header's simulator menu: switch to another, start this one, or shut it down. */
function SimMenu({
  name,
  sim,
  projectRoot,
  request,
  viewOnly,
  onPick,
  onStart,
  onShutDown,
}: {
  name: string;
  sim: SimInfo | null;
  projectRoot: string;
  request: SimRequest;
  viewOnly: boolean;
  onPick: (sim: SimInfo) => void;
  onStart: () => void;
  onShutDown: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [others, setOthers] = useState<readonly SimInfo[] | null>(null);
  const menu = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    listSims(request, projectRoot).then(
      (listing) => {
        if (!cancelled) setOthers(sortSims(listing.sims));
      },
      () => {
        if (!cancelled) setOthers([]);
      },
    );
    const close = (event: MouseEvent) => {
      if (!menu.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener('mousedown', close);
    return () => {
      cancelled = true;
      document.removeEventListener('mousedown', close);
    };
  }, [open, projectRoot, request]);

  const pick = (other: SimInfo) => {
    setOpen(false);
    if (other.power === 'off' && !viewOnly) {
      openSim(request, projectRoot, other.sim_id).then(onPick, () => {
        onPick(other);
      });
      return;
    }
    onPick(other);
  };

  return (
    <div className="sim-menu" ref={menu}>
      <button
        type="button"
        className="browser-toolbar-button sim-menu-button"
        aria-haspopup="menu"
        aria-expanded={open}
        title={sim === null ? name : `${name} · ${simSubtitle(sim)}`}
        onClick={() => {
          if (!open) setOthers(null);
          setOpen(!open);
        }}
      >
        <Icon name="iphone" size={14} />
        <span className="sim-menu-name">{name}</span>
        <Icon name="chevron.down" size={10} />
      </button>
      {open && (
        <div className="sim-menu-list" role="menu">
          {others === null && <div className="sim-menu-item sim-menu-note">Looking…</div>}
          {others?.map((other) => (
            <button
              key={other.sim_id}
              type="button"
              role="menuitemradio"
              aria-checked={other.sim_id === sim?.sim_id}
              className="sim-menu-item"
              onClick={() => {
                pick(other);
              }}
            >
              <span>{other.name}</span>
              <span className="sim-menu-note">{simSubtitle(other)}</span>
            </button>
          ))}
          {!viewOnly && sim !== null && (
            <>
              <div className="sim-menu-separator" role="separator" />
              {sim.power === 'off' ? (
                <button
                  type="button"
                  role="menuitem"
                  className="sim-menu-item"
                  onClick={() => {
                    setOpen(false);
                    onStart();
                  }}
                >
                  Start {sim.name}
                </button>
              ) : (
                <button
                  type="button"
                  role="menuitem"
                  className="sim-menu-item"
                  disabled={sim.power !== 'on'}
                  onClick={() => {
                    setOpen(false);
                    onShutDown();
                  }}
                >
                  Shut Down {sim.name}
                </button>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

interface SimCanvasProps {
  ref: Ref<HTMLDivElement>;
  frame: SimFrame | null;
  stream: number;
  /** The upright screen in points, once the simulator is on: its shape before a frame. */
  screen: SimScreen | null;
  liveStream: () => number;
  /** Input goes to the simulator (it is on, live, and this computer may drive it). */
  interactive: boolean;
  onInput: (event: SimInputEvent) => void;
  /** The upright screen as drawn, in physical pixels. */
  onResize: (width: number, height: number) => void;
  onDrawn: (seq: number) => void;
  onPaste: () => void;
  onFocus: () => void;
}

/** Draws frames turned upright and letterboxed, reports its size, and maps input. */
function SimCanvas({
  ref,
  frame,
  stream,
  screen,
  liveStream,
  interactive,
  onInput,
  onResize,
  onDrawn,
  onPaste,
  onFocus,
}: SimCanvasProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const box = useRef<HTMLDivElement | null>(null);
  /** The picture on screen, redrawn when the pane changes size (a still screen sends none). */
  const shown = useRef<{ image: HTMLImageElement; frame: SimFrame } | null>(null);
  /** Where the upright screen is drawn, in CSS pixels of the pane: input maps through it. */
  const drawnRect = useRef<Rect | null>(null);
  /** The touch in progress (a pinch when it began with Alt held). */
  const touch = useRef<{ pointerId: number; pinch: boolean } | null>(null);
  const live = useRef({ onResize, screen });
  useLayoutEffect(() => {
    live.current = { onResize, screen };
  });

  const setBox = useCallback(
    (element: HTMLDivElement | null) => {
      box.current = element;
      if (typeof ref === 'function') ref(element);
      else if (ref !== null) ref.current = element;
    },
    [ref],
  );

  /** The pane's size in CSS pixels. */
  const viewSize = (): Size => {
    const rect = box.current?.getBoundingClientRect();
    return { width: rect?.width ?? 0, height: rect?.height ?? 0 };
  };

  /** The upright screen's shape: the picture on screen, else what the simulator reports. */
  const screenShape = (): Size | null => {
    const current = shown.current;
    if (current !== null) {
      return uprightSize(
        { width: current.frame.width, height: current.frame.height },
        asRotation(current.frame.rotation),
      );
    }
    const reported = live.current.screen;
    return reported === null ? null : { width: reported.width, height: reported.height };
  };

  const paint = useCallback(() => {
    const target = canvas.current;
    const current = shown.current;
    if (target === null) return false;
    const view = viewSize();
    const scale = window.devicePixelRatio > 0 ? window.devicePixelRatio : 1;
    const width = Math.max(1, Math.round(view.width * scale));
    const height = Math.max(1, Math.round(view.height * scale));
    if (target.width !== width) target.width = width;
    if (target.height !== height) target.height = height;
    const context = target.getContext('2d');
    context?.clearRect(0, 0, width, height);
    if (current === null) {
      drawnRect.current = null;
      return true;
    }
    const rotation = asRotation(current.frame.rotation);
    const upright = uprightSize(
      { width: current.frame.width, height: current.frame.height },
      rotation,
    );
    const rect = fitScreen(view, upright);
    drawnRect.current = rect;
    if (context !== null) {
      const plan = drawPlan(
        {
          x: rect.x * scale,
          y: rect.y * scale,
          width: rect.width * scale,
          height: rect.height * scale,
        },
        rotation,
      );
      context.save();
      context.translate(plan.cx, plan.cy);
      context.rotate(plan.radians);
      context.drawImage(current.image, -plan.width / 2, -plan.height / 2, plan.width, plan.height);
      context.restore();
    }
    return true;
  }, []);

  /** Tells the session the size to stream at (the drawn screen, in physical pixels). */
  const report = useCallback(() => {
    const size = streamSize(viewSize(), screenShape(), window.devicePixelRatio);
    if (size !== null) live.current.onResize(size.width, size.height);
  }, []);

  useEffect(() => {
    const element = box.current;
    if (element === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      paint();
      report();
    });
    observer.observe(element);
    paint();
    report();
    return () => {
      observer.disconnect();
    };
  }, [paint, report]);

  // The screen's reported shape changes when it turns: ask for the new size.
  const screenKey = screen === null ? '' : `${String(screen.width)}x${String(screen.height)}`;
  useEffect(() => {
    report();
  }, [screenKey, report]);

  useLiveFrames({
    frame,
    stream,
    liveStream,
    onDrawn,
    draw: (image, drawn) => {
      const before = shown.current;
      shown.current = { image, frame: drawn };
      if (!paint()) return false;
      const turned =
        before === null ||
        before.frame.width !== drawn.width ||
        before.frame.height !== drawn.height ||
        before.frame.rotation !== drawn.rotation;
      if (turned) report();
      return true;
    },
    clear: () => {
      shown.current = null;
      paint();
    },
  });

  /** A pointer position as a fraction of the screen on display. */
  const fraction = (event: ReactPointerEvent, clamp: boolean) => {
    const element = box.current;
    if (element === null) return null;
    const bounds = element.getBoundingClientRect();
    const rect = drawnRect.current ?? fitScreen(viewSize(), screenShape() ?? viewSize());
    return screenFraction(event.clientX - bounds.left, event.clientY - bounds.top, rect, clamp);
  };

  const endTouch = (event: ReactPointerEvent) => {
    const current = touch.current;
    if (current?.pointerId !== event.pointerId) return;
    touch.current = null;
    const point = fraction(event, true);
    if (point !== null) onInput(touchInput('end', point, current.pinch));
  };

  return (
    <div
      ref={setBox}
      className="browser-canvas sim-canvas"
      data-testid="sim-canvas"
      data-interactive={interactive}
      tabIndex={0}
      onPointerDown={(event) => {
        event.currentTarget.focus({ preventScroll: true });
        onFocus();
        if (!interactive || event.button !== 0 || touch.current !== null) return;
        const point = fraction(event, false);
        if (point === null) return;
        // Captured, so a drag that leaves the pane keeps reaching the simulator until release.
        event.currentTarget.setPointerCapture(event.pointerId);
        touch.current = { pointerId: event.pointerId, pinch: event.altKey };
        onInput(touchInput('begin', point, event.altKey));
      }}
      onPointerMove={(event) => {
        const current = touch.current;
        if (current?.pointerId !== event.pointerId) return;
        const point = fraction(event, true);
        if (point !== null) onInput(touchInput('move', point, current.pinch));
      }}
      onPointerUp={endTouch}
      onPointerCancel={endTouch}
      onContextMenu={(event) => {
        event.preventDefault();
      }}
      onWheel={(event) => {
        if (!interactive) return;
        const element = box.current;
        const rect = drawnRect.current;
        if (element === null || rect === null) return;
        const bounds = element.getBoundingClientRect();
        const point = screenFraction(
          event.clientX - bounds.left,
          event.clientY - bounds.top,
          rect,
          true,
        );
        if (point === null) return;
        const scroll = scrollInput(
          point,
          { deltaX: event.deltaX, deltaY: event.deltaY, deltaMode: event.deltaMode },
          rect,
        );
        if (scroll !== null) onInput(scroll);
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
    if (!interactive) return;
    const action = simKeyInput(event, down);
    switch (action.kind) {
      case 'paste':
        event.preventDefault();
        onPaste();
        return;
      case 'ignore':
        return;
      case 'send':
        onInput(action.event);
        // A chord also reaches the app's shortcuts (hotkeys skip prevented keys); everything
        // else is the simulator's alone (Tab must not move focus out of the pane).
        if (!(event.ctrlKey && !event.altKey) && !event.metaKey) event.preventDefault();
        return;
    }
  }
}
