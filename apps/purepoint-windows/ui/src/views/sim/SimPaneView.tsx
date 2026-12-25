// A simulator pane (SIM), the Windows port of apps/shared/Simulator/SimView.swift and
// SimCanvas.swift: a live view of an iOS simulator or Android emulator on the project's machine
// (a Mac's iOS simulators for a project on a Mac in the mesh; this PC's Android emulators for a
// project here). Agents drive it with `pu sim`; the person's first touch takes control until
// they hand it back.
//
// The header names the simulator (it opens the picker: switch, set one up, shut one down), says
// who is driving, and has the buttons this simulator supports. The canvas draws each frame
// turned upright and letterboxed, and turns clicks, drags, touches, the wheel and keys into
// input as fractions of that upright screen (model/sim.ts). Its size, in physical pixels, is
// what the daemon streams at. Shares the browser pane's frame drawing
// (views/browser/liveFrames.ts) and styles.
//
// Differences from the Mac:
// - Ctrl+A/C/X/Z go to the simulator as its Command (Control on Android), Ctrl+V pastes this
//   computer's clipboard, and other Ctrl chords stay the app's.
// - A touchscreen's two fingers pinch, as on the iPad; with a mouse, Alt-drag pinches.
// - A saved screenshot on this PC offers Show in Explorer (Show in Finder on the Mac).
// - All the header's tools are always side by side; a narrow pane clips the driver text first.
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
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
  type SimControl,
  type SimCover,
  SimTouchTracker,
  asRotation,
  controlIcon,
  controlLabel,
  drawPlan,
  driverText,
  fitScreen,
  savedText,
  screenFraction,
  scrollInput,
  simControls,
  simCover,
  simKeyPress,
  simShortcut,
  canDoShortcut,
  quarterTurnLeft,
  controlShortcut,
  linkToOpen,
  droppedApp,
  type SimShortcut,
  simSubtitle,
  streamSize,
  touchInput,
  uprightSize,
  viewOnlyReason,
} from '../../model/sim.ts';
import type { SimInfo, SimInputEvent, SimPlatform, SimScreen } from '../../protocol';
import { revealInExplorer } from '../../services/opener.ts';
import { type OpenSimStream, saveDrop as saveDropFile } from '../../services/sim.ts';
import {
  SimSession,
  type SimFrame,
  type SimNotice,
  type SimRequest,
} from '../../state/simSession.ts';
import { Icon } from '../../theme/Icon.tsx';
import { errorText } from '../../state/liveSession.ts';
import { useLiveFrames } from '../browser/liveFrames.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { SimPicker } from './SimPicker.tsx';
import '../browser/browser.css';
import './sim.css';

export interface SimPaneViewProps {
  /** The project's root on its machine. */
  projectRoot: string;
  /** A remote project's machine; `null` for this PC. */
  machineId: string | null;
  /** That machine's name, when known. */
  machineName?: string | null;
  /** The simulator shown; `null` while choosing one. */
  simId: string | null;
  /** Its name, for the header before the first state arrives. */
  simName: string | null;
  /** The project runs on a Windows machine: iOS needs a Mac. */
  onWindows: boolean;
  /** Whether this person may do more than watch, as far as the app knows (a View grant: no). */
  mayDrive: boolean;
  isFocused: boolean;
  onFocus: () => void;
  /** The pane now shows `sim` (chosen, or renamed). */
  onChoose: (sim: SimInfo) => void;
  /** An agent of a project this app shows, by name. */
  agentName: (agentId: string) => string | null;
  /** Sends one request to the project's daemon. */
  request: SimRequest;
  /** Bumped when an agent shows this simulator again: a stream that ended attaches again. */
  revive?: number;
  /** Whether a person drives it now (pages an agent shows then stay behind it). */
  onDriven?: (driven: boolean) => void;
  /** Whether its stream ended (an agent showing it again then connects to it again). */
  onEnded?: (ended: boolean) => void;
  /** Tests stream from a fake; the app from the backend. */
  open?: OpenSimStream;
  /** Copies a dropped app file to this computer and returns its path (tests: a fake). */
  saveDrop?: (file: File) => Promise<string>;
  clipboard?: Pick<Clipboard, 'readText' | 'writeText'>;
}

function systemClipboard(): Pick<Clipboard, 'readText' | 'writeText'> | null {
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
          drives={props.mayDrive}
          currentSimId={null}
          agentName={props.agentName}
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
  machineName = null,
  simId,
  simName,
  onWindows,
  mayDrive,
  isFocused,
  onFocus,
  onChoose,
  agentName,
  request,
  revive = 0,
  onDriven,
  onEnded,
  open,
  saveDrop = saveDropFile,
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
        mayDrive,
        ...(open === undefined ? {} : { open }),
      }),
  );
  useLayoutEffect(() => {
    session.setOnSim(onChoose);
  }, [onChoose, session]);
  useLayoutEffect(() => {
    session.setMayDrive(mayDrive);
  }, [mayDrive, session]);
  useEffect(() => {
    session.start();
    return () => {
      session.stop();
    };
  }, [session]);
  useEffect(() => {
    if (revive > 0) session.revive();
  }, [revive, session]);

  const phase = useStore(session.store, (s) => s.phase);
  const sim = useStore(session.store, (s) => s.sim);
  const frame = useStore(session.store, (s) => s.frame);
  const stream = useStore(session.store, (s) => s.stream);
  const notice = useStore(session.store, (s) => s.notice);
  const drivingHere = useStore(session.store, (s) => s.drivingHere);
  const refused = useStore(session.store, (s) => s.refused);
  const asking = useStore(session.store, (s) => s.asking);
  const [showsPicker, setShowsPicker] = useState(false);
  /** A file is being dragged over the screen (SIM-35). */
  const [dropping, setDropping] = useState(false);
  const canvasRef = useRef<HTMLDivElement>(null);
  const driven = phase.kind === 'live' && sim?.driver === 'human';
  useEffect(() => {
    onDriven?.(driven);
  }, [driven, onDriven]);
  useEffect(() => () => onDriven?.(false), [onDriven]);
  const ended = phase.kind === 'closed' || phase.kind === 'failed';
  useEffect(() => {
    onEnded?.(ended);
  }, [ended, onEnded]);
  useEffect(() => () => onEnded?.(false), [onEnded]);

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
        session.paste(text);
      },
      () => undefined,
    );
  }, [clip, session]);

  const drives = mayDrive && !refused;
  const isOn = phase.kind === 'live' && sim?.power === 'on';
  const name = sim?.name ?? simName ?? 'Simulator';
  const cover = simCover(phase, sim, frame !== null, name);
  const driver = isOn ? driverText(sim, drivingHere, agentName) : '';
  const reason = viewOnlyReason(machineName);
  /** Does a Simulator-app shortcut (SIM-36); false when this simulator has no such thing. */
  const shortcut = (pressed: SimShortcut): boolean => {
    if (sim === null || !isOn || !drives || !canDoShortcut(pressed, sim)) return false;
    switch (pressed.kind) {
      case 'button':
        session.input({ kind: 'button', button: pressed.button });
        return true;
      case 'rotate':
        if (pressed.clockwise) session.rotate();
        else session.rotate(quarterTurnLeft(sim.screen?.orientation ?? 'portrait'));
        return true;
      case 'screenshot':
        session.screenshot();
        return true;
      case 'record':
        session.setRecording(sim.recording !== true);
        return true;
    }
  };
  const control = (item: SimControl) => {
    switch (item.kind) {
      case 'button':
        session.input({ kind: 'button', button: item.button });
        return;
      case 'rotate':
        session.rotate();
        return;
      case 'appearance':
        session.toggleAppearance();
        return;
      case 'screenshot':
        session.screenshot();
        return;
      case 'record':
        session.setRecording(item.on);
        return;
    }
  };

  return (
    <div className="browser-pane sim-pane" data-testid="sim-pane">
      <div className="browser-toolbar sim-toolbar">
        <div className="sim-title">
          <div className="sim-menu">
            <button
              type="button"
              className="browser-toolbar-button sim-menu-button"
              aria-haspopup="dialog"
              aria-expanded={showsPicker}
              title="Choose another simulator, or shut one down"
              onClick={() => {
                setShowsPicker(!showsPicker);
              }}
            >
              <span className="sim-menu-name">{name}</span>
              <Icon name="chevron.down" size={10} />
            </button>
            {showsPicker && (
              <PickerPopover
                onClose={() => {
                  setShowsPicker(false);
                }}
              >
                <SimPicker
                  projectRoot={projectRoot}
                  request={request}
                  onWindows={onWindows}
                  drives={drives}
                  currentSimId={simId}
                  agentName={agentName}
                  onChoose={(chosen) => {
                    setShowsPicker(false);
                    // The same one again: the layout does not change, so attach again here.
                    if (chosen.sim_id === simId) session.tryAgain();
                    onChoose(chosen);
                  }}
                />
              </PickerPopover>
            )}
          </div>
          {driver !== '' && (
            <span
              className="sim-driver-text"
              data-testid="sim-driver"
              data-here={drivingHere}
              title={sim === null ? undefined : simSubtitle(sim)}
            >
              {driver}
            </span>
          )}
        </div>
        <span className="sim-toolbar-spacer" />
        {isOn &&
          drives &&
          simControls(sim).map((item) => (
            <button
              key={`${item.kind}${item.kind === 'button' ? item.button : ''}`}
              type="button"
              className="browser-toolbar-button"
              aria-label={controlLabel(item)}
              title={
                controlShortcut(item) === null
                  ? controlLabel(item)
                  : `${controlLabel(item)} (${String(controlShortcut(item))})`
              }
              data-recording={item.kind === 'record' && !item.on}
              onClick={() => {
                control(item);
              }}
            >
              <Icon name={controlIcon(item, sim.platform)} size={14} />
            </button>
          ))}
        {isOn && drives && (
          <MoreMenu
            onOpenLink={(url) => {
              session.openUrl(url);
            }}
          />
        )}
        {phase.kind === 'live' && sim !== null && (
          // The same room whoever drives, and with no agent there: a touch takes control,
          // and the picture must not move under the finger.
          <DriverControl
            sim={sim}
            drives={drives}
            isOn={isOn}
            reason={reason}
            onDrive={(human) => {
              session.setHumanDriving(human);
            }}
          />
        )}
      </div>
      <div
        className="browser-body sim-body"
        onDragOver={(event) => {
          // Files only: a pane tab dragged over the pane is the grid's.
          if (!event.dataTransfer.types.includes('Files')) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = 'copy';
          setDropping(true);
        }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDropping(false);
        }}
        onDrop={(event) => {
          if (!event.dataTransfer.types.includes('Files')) return;
          event.preventDefault();
          setDropping(false);
          const file = event.dataTransfer.files[0];
          if (file === undefined || sim === null) return;
          const check = droppedApp(file.name, sim.platform, machineId === null, machineName);
          if (!check.ok) {
            session.tell(check.message);
            return;
          }
          if (!drives) {
            session.tell(reason);
            return;
          }
          saveDrop(file).then(
            (path) => {
              session.installAndLaunch(path, file.name);
            },
            (error: unknown) => {
              session.tell(`Could not read ${file.name}: ${errorText(error)}`);
            },
          );
        }}
      >
        <SimCanvas
          ref={canvasRef}
          frame={frame}
          stream={stream}
          screen={sim?.screen ?? null}
          platform={sim?.platform ?? 'ios'}
          liveStream={() => session.store.getState().stream}
          interactive={drives && isOn}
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
          onShortcut={shortcut}
          onFocus={onFocus}
        />
        {cover !== null && (
          <SimCoverView
            cover={cover}
            drives={drives}
            asking={asking}
            reason={reason}
            onStart={() => {
              session.turnOn();
            }}
            onRetry={() => {
              session.tryAgain();
            }}
            onChoose={() => {
              setShowsPicker(true);
            }}
          />
        )}
        {dropping && (
          <div className="browser-overlay sim-drop" data-testid="sim-drop">
            <Icon name="arrow.down" size={28} className="browser-message-icon" />
            <span className="browser-overlay-text">Drop to install and open</span>
          </div>
        )}
        {notice !== null && (
          <NoticeView
            notice={notice}
            local={machineId === null}
            machineName={machineName}
            onCopy={(path) => {
              void clip?.writeText(path).catch(() => undefined);
              session.hideNotice();
            }}
            onReveal={(path) => {
              revealInExplorer(path);
              session.hideNotice();
            }}
          />
        )}
      </div>
    </div>
  );
}

/**
 * The header's More menu: what the simulator does beyond its buttons (Open Link, SIM-32). It
 * opens a small form for the address, which Enter or Open sends and Escape closes.
 */
function MoreMenu({ onOpenLink }: { onOpenLink: (url: string) => void }) {
  const [open, setOpen] = useState<'menu' | 'link' | null>(null);
  const [typed, setTyped] = useState('');
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (open === null) return;
    const outside = (event: MouseEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(null);
    };
    document.addEventListener('mousedown', outside);
    return () => {
      document.removeEventListener('mousedown', outside);
    };
  }, [open]);
  const link = linkToOpen(typed);
  const submit = () => {
    if (link === null) return;
    onOpenLink(link);
    setTyped('');
    setOpen(null);
  };
  return (
    <div className="sim-menu" ref={box}>
      <button
        type="button"
        className="browser-toolbar-button"
        aria-label="More"
        title="More"
        aria-haspopup="menu"
        aria-expanded={open !== null}
        onClick={() => {
          setOpen(open === null ? 'menu' : null);
        }}
      >
        <Icon name="ellipsis.circle" size={14} />
      </button>
      {open === 'menu' && (
        <div className="sim-menu-list sim-more-list" role="menu">
          <button
            type="button"
            role="menuitem"
            className="sim-menu-item"
            onClick={() => {
              setOpen('link');
            }}
          >
            Open Link…
          </button>
        </div>
      )}
      {open === 'link' && (
        <form
          className="sim-menu-list sim-more-list sim-link-form"
          aria-label="Open Link"
          onSubmit={(event) => {
            event.preventDefault();
            submit();
          }}
        >
          <input
            autoFocus
            className="browser-address"
            aria-label="Web address or deep link"
            placeholder="https://example.com or myapp://path"
            spellCheck={false}
            autoComplete="off"
            value={typed}
            onChange={(event) => {
              setTyped(event.target.value);
            }}
            onKeyDown={(event) => {
              event.stopPropagation();
              if (event.key === 'Escape') setOpen(null);
            }}
          />
          <button type="submit" className="browser-message-button" disabled={link === null}>
            Open
          </button>
        </form>
      )}
    </div>
  );
}

/** View Only, Hand Back or Take Control (Swift `SimView.driverControl`). */
function DriverControl({
  sim,
  drives,
  isOn,
  reason,
  onDrive,
}: {
  sim: SimInfo;
  drives: boolean;
  isOn: boolean;
  reason: string;
  onDrive: (human: boolean) => void;
}) {
  if (!drives) {
    return (
      <span className="sim-view-only" title={reason} data-testid="sim-view-only">
        <Icon name="eye" size={12} />
        View Only
      </span>
    );
  }
  if (sim.driver === 'human') {
    return (
      <button
        type="button"
        className="browser-toolbar-button browser-driver"
        data-driver="human"
        title="Agents’ actions wait while you drive. Hand the simulator back to them."
        onClick={() => {
          onDrive(false);
        }}
      >
        <Icon name="person.fill" size={14} />
        <span>Hand Back</span>
      </button>
    );
  }
  if (sim.claim == null || !isOn) return <span className="sim-driver-slot" aria-hidden="true" />;
  return (
    <button
      type="button"
      className="browser-toolbar-button browser-driver"
      data-driver="agent"
      title="Stop agents from acting here until you hand it back. Touching the simulator does this too."
      onClick={() => {
        onDrive(true);
      }}
    >
      <Icon name="hand.raised" size={14} />
      <span>Take Control</span>
    </button>
  );
}

/** The picker over the pane, closed by a click outside or Escape. */
function PickerPopover({ children, onClose }: { children: ReactNode; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  useLayoutEffect(() => {
    close.current = onClose;
  });
  useEffect(() => {
    const outside = (event: MouseEvent) => {
      if (!box.current?.parentElement?.contains(event.target as Node)) close.current();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close.current();
    };
    document.addEventListener('mousedown', outside);
    document.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('mousedown', outside);
      document.removeEventListener('keydown', escape);
    };
  }, []);
  return (
    <div ref={box} className="sim-popover" role="dialog" aria-label="Simulators">
      {children}
    </div>
  );
}

function SimCoverView({
  cover,
  drives,
  asking,
  reason,
  onStart,
  onRetry,
  onChoose,
}: {
  cover: SimCover;
  drives: boolean;
  asking: boolean;
  reason: string;
  onStart: () => void;
  onRetry: () => void;
  onChoose: () => void;
}) {
  return (
    <div className="browser-overlay sim-cover" data-testid="sim-cover" role="status">
      {cover.percent !== null ? (
        <progress className="sim-progress" max={100} value={Math.min(100, cover.percent)} />
      ) : cover.working ? (
        <span className="browser-spinner" aria-hidden="true" />
      ) : (
        <Icon name="iphone" size={28} className="browser-message-icon" />
      )}
      <span className="browser-overlay-text">{cover.text}</span>
      <span className="sim-message-buttons">
        {cover.action === 'start' &&
          (drives ? (
            <button
              type="button"
              className="browser-message-button"
              disabled={asking}
              onClick={onStart}
            >
              Start
            </button>
          ) : (
            <span className="sim-picker-note">{reason}</span>
          ))}
        {cover.action === 'retry' && (
          <button type="button" className="browser-message-button" onClick={onRetry}>
            Try Again
          </button>
        )}
        {cover.action !== null && cover.offersOthers && (
          <button type="button" className="browser-message-button" onClick={onChoose}>
            Choose Another…
          </button>
        )}
      </span>
    </div>
  );
}

function NoticeView({
  notice,
  local,
  machineName,
  onCopy,
  onReveal,
}: {
  notice: SimNotice;
  local: boolean;
  machineName: string | null;
  onCopy: (path: string) => void;
  onReveal: (path: string) => void;
}) {
  if (notice.kind === 'text') {
    return (
      <div className="browser-notice" role="status">
        {notice.text}
      </div>
    );
  }
  return (
    <div className="browser-notice sim-notice" role="status">
      <span>{savedText(notice.recording, machineName, local)}</span>
      {local ? (
        <button
          type="button"
          className="browser-message-button"
          onClick={() => {
            onReveal(notice.path);
          }}
        >
          Show in Explorer
        </button>
      ) : (
        <button
          type="button"
          className="browser-message-button"
          onClick={() => {
            onCopy(notice.path);
          }}
        >
          Copy Path
        </button>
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
  platform: SimPlatform;
  liveStream: () => number;
  /** Input goes to the simulator (it is on, live, and this person may drive it). */
  interactive: boolean;
  onInput: (event: SimInputEvent) => void;
  /** The upright screen as drawn, in physical pixels. */
  onResize: (width: number, height: number) => void;
  onDrawn: (seq: number) => void;
  onPaste: () => void;
  /** A Simulator-app shortcut was pressed: true when the pane did it. */
  onShortcut: (shortcut: SimShortcut) => boolean;
  onFocus: () => void;
}

/** Draws frames turned upright and letterboxed, reports its size, and maps input. */
function SimCanvas({
  ref,
  frame,
  stream,
  screen,
  platform,
  liveStream,
  interactive,
  onInput,
  onResize,
  onDrawn,
  onPaste,
  onShortcut,
  onFocus,
}: SimCanvasProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const box = useRef<HTMLDivElement | null>(null);
  /** Takes the keyboard, so an input method composes into it; nothing stays typed there. */
  const keys = useRef<HTMLTextAreaElement>(null);
  /** The picture on screen, redrawn when the pane changes size (a still screen sends none). */
  const shown = useRef<{ image: HTMLImageElement; frame: SimFrame } | null>(null);
  /** Where the upright screen is drawn, in CSS pixels of the pane: input maps through it. */
  const drawnRect = useRef<Rect | null>(null);
  /** The mouse or pen drag in progress (a pinch when it began with Alt held). */
  const drag = useRef<{ pointerId: number; pinch: boolean } | null>(null);
  /** Fingers on a touchscreen, and the wait for a second one. */
  const fingers = useRef(new SimTouchTracker());
  const fingerTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const live = useRef({ onResize, screen, onInput });
  useLayoutEffect(() => {
    live.current = { onResize, screen, onInput };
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

  /** The upright screen's shape: what the simulator reports, else the picture on screen. */
  const screenShape = (): Size | null => {
    const reported = live.current.screen;
    if (reported !== null) return { width: reported.width, height: reported.height };
    const current = shown.current;
    if (current === null) return null;
    return uprightSize(
      { width: current.frame.width, height: current.frame.height },
      asRotation(current.frame.rotation),
    );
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

  // Nothing is left down when input stops being the simulator's.
  useEffect(() => {
    if (interactive) return;
    drag.current = null;
    fingers.current.cancelled();
  }, [interactive]);
  useEffect(
    () => () => {
      if (fingerTimer.current !== null) clearTimeout(fingerTimer.current);
    },
    [],
  );

  /** The rectangle input maps through: the picture on screen, else the reported shape. */
  const inputRect = (): Rect =>
    drawnRect.current ?? fitScreen(viewSize(), screenShape() ?? viewSize());

  /** A pointer position as a fraction of the screen on display. */
  const fraction = (event: ReactPointerEvent, clamp: boolean) => {
    const element = box.current;
    if (element === null) return null;
    const bounds = element.getBoundingClientRect();
    return screenFraction(
      event.clientX - bounds.left,
      event.clientY - bounds.top,
      inputRect(),
      clamp,
    );
  };

  const sendAll = (events: readonly SimInputEvent[]) => {
    for (const event of events) live.current.onInput(event);
  };

  const fingerDown = (event: ReactPointerEvent) => {
    const point = fraction(event, false);
    if (point === null) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    sendAll(fingers.current.began(event.pointerId, point));
    if (fingers.current.waiting) {
      if (fingerTimer.current !== null) clearTimeout(fingerTimer.current);
      fingerTimer.current = setTimeout(() => {
        fingerTimer.current = null;
        sendAll(fingers.current.flush());
      }, SimTouchTracker.waitMs);
    }
  };

  const endDrag = (event: ReactPointerEvent) => {
    if (event.pointerType === 'touch') {
      const point = fraction(event, true);
      if (point !== null) sendAll(fingers.current.ended(event.pointerId, point));
      return;
    }
    const current = drag.current;
    if (current?.pointerId !== event.pointerId) return;
    drag.current = null;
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
      onFocus={(event) => {
        // The keyboard goes to the composing field inside.
        if (event.target === event.currentTarget) keys.current?.focus({ preventScroll: true });
      }}
      onPointerDown={(event) => {
        (keys.current ?? event.currentTarget).focus({ preventScroll: true });
        onFocus();
        if (!interactive) return;
        if (event.pointerType === 'touch') {
          fingerDown(event);
          return;
        }
        if (event.button !== 0 || drag.current !== null) return;
        const point = fraction(event, false);
        if (point === null) return;
        // Captured, so a drag that leaves the pane keeps reaching the simulator until release.
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = { pointerId: event.pointerId, pinch: event.altKey };
        onInput(touchInput('begin', point, event.altKey));
      }}
      onPointerMove={(event) => {
        if (event.pointerType === 'touch') {
          if (!fingers.current.active) return;
          const point = fraction(event, true);
          if (point !== null) sendAll(fingers.current.moved(new Map([[event.pointerId, point]])));
          return;
        }
        const current = drag.current;
        if (current?.pointerId !== event.pointerId) return;
        const point = fraction(event, true);
        if (point !== null) onInput(touchInput('move', point, current.pinch));
      }}
      onPointerUp={endDrag}
      onPointerCancel={(event) => {
        if (event.pointerType === 'touch') {
          sendAll(fingers.current.cancelled());
          return;
        }
        endDrag(event);
      }}
      onContextMenu={(event) => {
        event.preventDefault();
      }}
      onWheel={(event) => {
        if (!interactive) return;
        const element = box.current;
        if (element === null) return;
        const rect = inputRect();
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
      onCompositionEnd={(event) => {
        // What an input method composed: typed as committed text.
        if (interactive && event.data !== '') onInput({ kind: 'text', text: event.data });
        if (keys.current !== null) keys.current.value = '';
      }}
    >
      <canvas ref={canvas} className="browser-canvas-surface" />
      <textarea
        ref={keys}
        className="sim-keys"
        data-testid="sim-keys"
        aria-label="Simulator keyboard"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        tabIndex={-1}
        onInput={(event) => {
          // Keys went to the simulator; outside a composition nothing stays here.
          if (!event.nativeEvent.isComposing) event.currentTarget.value = '';
        }}
      />
    </div>
  );

  function handleKey(event: ReactKeyboardEvent<HTMLDivElement>, down: boolean) {
    if (!interactive) return;
    if (down && !event.nativeEvent.isComposing) {
      const pressed = simShortcut(event);
      // A chord the person bound to one of the app's own actions stays the app's.
      const appChord = useKeyBindingStore.getState().actionFor(event, false) !== null;
      if (pressed !== null && !appChord && onShortcut(pressed)) {
        event.preventDefault();
        return;
      }
    }
    const action = simKeyPress(
      {
        key: event.key,
        code: event.code,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
        isComposing: event.nativeEvent.isComposing,
      },
      down,
      platform,
    );
    switch (action.kind) {
      case 'paste':
        event.preventDefault();
        onPaste();
        return;
      case 'ignore':
        return;
      case 'send':
        sendAll(action.events);
        // The simulator's alone (Tab must not move focus out of the pane).
        event.preventDefault();
        return;
    }
  }
}
