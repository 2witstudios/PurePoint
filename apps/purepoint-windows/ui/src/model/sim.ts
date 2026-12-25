// Simulator panes (SIM, docs/product/simulator.md): live views of an iOS simulator or Android
// emulator on the project's machine, which the person can watch and drive beside the chat.
//
// Everything here is pure, so the pane (views/sim/SimPaneView.tsx) only reads DOM events and
// sends what these return.
//
// - The daemon sends each frame as it comes off the simulator: portrait pixels even when the
//   simulator is turned, plus how far to turn them (`rotation`, clockwise). The pane turns it
//   upright and fits it in the pane, letterboxed (`fitScreen`).
// - Every position sent is a fraction (0–1) of that upright screen, so a click maps through
//   the letterbox only; the turn is already undone (`screenFraction`).
// - "Device" means a paired phone in the mesh, so nothing here says it: a simulator is a
//   "simulator", a real phone a "phone".
//
// The rules and words follow the Mac and iPad pane (apps/shared/Simulator/: SimSession.swift's
// cover and driver text, SimInput.swift's geometry, touches and keys, SimTypes.swift's joined
// ops, SimPicker.swift's rows), so every app says the same thing.

import type {
  SimAppearance,
  SimButton,
  SimElement,
  SimInfo,
  SimInputEvent,
  SimOp,
  SimOrientation,
  SimPlace,
  SimPlatform,
  SimSupport,
  SimTextSize,
} from '../protocol';
import type { SfSymbolName } from '../theme/icons';
import type { MeshEffectiveGrants } from './meshGrants';
import { type KeyInput, type Size, WHEEL_LINE_PX } from './browser';

// MARK: - Names

/**
 * A simulator pane shows the simulators of the project's machine, so any connected project can
 * open one (the pane says when that machine has none).
 */
export function canOpenProjectSimulator(project: { readonly isRemote: boolean } | null): boolean {
  return project !== null;
}

/** A pane tab's title: the simulator's name, or "Simulator" while the pane is choosing one. */
export function simTabTitle(name: string | null): string {
  return name === null || name === '' ? 'Simulator' : name;
}

/** "iPhone 17 · iOS 26.3", "Pixel 9 · Android 16". */
export function simSubtitle(sim: Pick<SimInfo, 'platform' | 'os_version'>): string {
  return `${platformName(sim.platform)} ${sim.os_version}`.trim();
}

export function platformName(platform: SimPlatform): string {
  return platform === 'ios' ? 'iOS' : 'Android';
}

/** What a platform's section of the simulator list is called. */
export function platformTitle(platform: SimPlatform): string {
  return platform === 'ios' ? 'iPhone and iPad' : 'Android';
}

export const SIM_PLATFORMS: readonly SimPlatform[] = ['ios', 'android'];

/** A picker row's detail: "iOS 26.3 · On · Used by builder". */
export function simDetail(sim: SimInfo, agentName: (agentId: string) => string | null): string {
  const parts = [simSubtitle(sim)];
  if (sim.power === 'on') parts.push('On');
  else if (sim.power === 'booting') parts.push('Starting');
  else if (sim.power === 'shutting_down') parts.push('Turning off');
  if (sim.claim != null) {
    const agentId = sim.claim.agent_id ?? null;
    parts.push(`Used by ${(agentId === null ? null : agentName(agentId)) ?? 'an agent'}`);
  } else if (sim.made_by_purepoint === true) {
    parts.push('Made by PurePoint');
  }
  return parts.join(' \u00B7 ');
}

export function isTablet(sim: Pick<SimInfo, 'name'>): boolean {
  const name = sim.name.toLowerCase();
  return name.includes('ipad') || name.includes('tablet');
}

// MARK: - Session state

export type SimPhase =
  | { readonly kind: 'connecting' }
  | { readonly kind: 'live' }
  /** The stream ended: the simulator was removed, or another project's agent has it. */
  | { readonly kind: 'closed'; readonly message: string }
  | { readonly kind: 'failed'; readonly code: string | null; readonly message: string };

/** After this many failed attempts in a row the pane says the connection failed. */
export const SIM_FAILED_AFTER = 3;

/** How long a notice stays over the screen. */
export const SIM_NOTICE_MS = 4000;

/**
 * Who is driving, for the header (shown while it is on). `drivingHere`: this pane's person took
 * control (another pane's may have). `agentName` names an agent of a project this app shows.
 */
export function driverText(
  sim: SimInfo | null,
  drivingHere: boolean,
  agentName: (agentId: string) => string | null,
): string {
  if (sim === null) return '';
  if (sim.driver === 'human') return drivingHere ? 'You\u2019re driving' : 'A person is driving';
  if (sim.claim == null) return 'No agent is using it';
  const agentId = sim.claim.agent_id ?? null;
  return `${(agentId === null ? null : agentName(agentId)) ?? 'An agent'} is driving`;
}

/**
 * Whether this computer may drive simulators on a mesh machine whose grants are `grants`, in
 * project `projectId` (its `p-…` ID): touching one, its buttons and starting it are `sim`;
 * watching is `sim_attach`. Unknown grants allow (the machine itself decides, and a refusal
 * shows its message). A hint, never a decision.
 */
export function canDriveSims(
  grants: MeshEffectiveGrants | null,
  projectId: string | null,
): boolean {
  if (grants === null || grants.all) return true;
  return grants.ops.some((entry) => {
    if (entry.op !== 'sim') return false;
    const projects = entry.projects ?? null;
    return projects === null || (projectId !== null && projects.includes(projectId));
  });
}

/** What the pane shows instead of a picture (Swift `SimSession.Cover`). */
export interface SimCover {
  readonly text: string;
  /** Something is under way: a spinner, or a bar with `percent`. */
  readonly working: boolean;
  readonly percent: number | null;
  /** `start` boots it; `retry` attaches again. */
  readonly action: 'start' | 'retry' | null;
  /** Choose Another… is offered with the action. */
  readonly offersOthers: boolean;
}

function cover(text: string, fields: Partial<Omit<SimCover, 'text'>> = {}): SimCover {
  return { text, working: false, percent: null, action: null, offersOthers: true, ...fields };
}

/** Null while there is a picture to show (or none is due). `name` before the state arrives. */
export function simCover(
  phase: SimPhase,
  sim: SimInfo | null,
  hasFrame: boolean,
  name: string,
): SimCover | null {
  switch (phase.kind) {
    case 'closed':
      return cover(phase.message, { action: 'retry' });
    case 'failed':
      // The machine can't run simulators at all: another won't help.
      return cover(phase.message, {
        action: 'retry',
        offersOthers: phase.code !== 'SIM_UNAVAILABLE',
      });
    case 'connecting':
      return hasFrame ? null : cover(`Connecting to ${name}\u2026`, { working: true });
    case 'live':
      break;
  }
  if (sim === null) return null;
  if (sim.problem != null) return cover(sim.problem.message, { action: 'start' });
  switch (sim.power) {
    case 'off':
      return cover(`${sim.name} is off.`, { action: 'start' });
    case 'booting':
      return cover(sim.progress?.message ?? `Starting ${sim.name}\u2026`, {
        working: true,
        percent: sim.progress?.percent ?? null,
      });
    case 'shutting_down':
      return cover(`Turning off ${sim.name}\u2026`, { working: true });
    case 'on':
      return hasFrame
        ? null
        : cover(sim.progress?.message ?? 'Waiting for the picture\u2026', {
            working: true,
            percent: sim.progress?.percent ?? null,
          });
  }
}

/** Why a person can only watch. */
export function viewOnlyReason(machineName: string | null): string {
  return `You can watch this simulator. Driving it needs Control access to ${machineName ?? 'its machine'}.`;
}

// MARK: - Picking one

/**
 * What the picker says about platforms this machine can't run, from `sim_list`'s `support`.
 * On a Windows project (`onWindows`), iOS always gets the plain answer: it runs on a Mac.
 */
export function supportNotes(
  support: readonly SimSupport[],
  onWindows: boolean,
): readonly string[] {
  const notes: string[] = [];
  for (const entry of support) {
    if (entry.available) continue;
    if (entry.platform === 'ios' && onWindows) {
      notes.push(
        'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
      );
      continue;
    }
    notes.push(
      entry.reason ?? `This machine cannot run ${platformName(entry.platform)} simulators.`,
    );
  }
  if (onWindows && !support.some((entry) => entry.platform === 'ios')) {
    notes.push(
      'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
    );
  }
  return notes;
}

// MARK: - Header

/** A header control. */
export type SimControl =
  | { readonly kind: 'button'; readonly button: SimButton }
  | { readonly kind: 'rotate' }
  | { readonly kind: 'appearance'; readonly next: SimAppearance }
  | { readonly kind: 'screenshot' }
  | { readonly kind: 'record'; readonly on: boolean };

/**
 * The header's controls for what this simulator supports, while it is on and this person may
 * drive (Swift `SimView.buttons` and `tools`): its buttons, then Rotate, appearance, Screenshot,
 * Record and Lock.
 */
export function simControls(sim: SimInfo | null): readonly SimControl[] {
  if (sim?.power !== 'on') return [];
  const has = (button: SimButton) => sim.buttons.includes(button);
  const controls: SimControl[] = (['back', 'home', 'app_switcher'] as const)
    .filter(has)
    .map((button) => ({ kind: 'button', button }));
  controls.push({ kind: 'rotate' });
  if (sim.appearance != null) {
    controls.push({ kind: 'appearance', next: sim.appearance === 'dark' ? 'light' : 'dark' });
  }
  controls.push({ kind: 'screenshot' }, { kind: 'record', on: sim.recording !== true });
  if (has('lock')) controls.push({ kind: 'button', button: 'lock' });
  return controls;
}

export function controlLabel(control: SimControl): string {
  switch (control.kind) {
    case 'button':
      switch (control.button) {
        case 'home':
          return 'Home';
        case 'back':
          return 'Back';
        case 'app_switcher':
          return 'App Switcher';
        case 'lock':
          return 'Lock';
      }
      return control.button;
    case 'rotate':
      return 'Rotate';
    case 'appearance':
      return control.next === 'dark' ? 'Switch to Dark' : 'Switch to Light';
    case 'screenshot':
      return 'Take Screenshot';
    case 'record':
      return control.on ? 'Record' : 'Stop Recording';
  }
}

/** The SF Symbol a control shows, as on the Mac (Apple's Home is a house, Android's a circle). */
export function controlIcon(control: SimControl, platform: SimPlatform): SfSymbolName {
  switch (control.kind) {
    case 'button':
      switch (control.button) {
        case 'home':
          return platform === 'android' ? 'circle' : 'house';
        case 'back':
          return 'chevron.backward';
        case 'app_switcher':
          return 'square.stack';
        case 'lock':
          return 'lock';
      }
      return 'circle';
    case 'rotate':
      return 'rotate.right';
    case 'appearance':
      return 'circle.lefthalf.filled';
    case 'screenshot':
      return 'camera';
    case 'record':
      return control.on ? 'record.circle' : 'stop.circle.fill';
  }
}

/** What a saved screenshot or recording says, and where it is when not on this computer. */
export function savedText(recording: boolean, machineName: string | null, local: boolean): string {
  const what = recording ? 'Recording saved' : 'Screenshot saved';
  return local ? what : `${what} on ${machineName ?? 'its machine'}`;
}

/** The most text one paste sends (Swift `PhoneBrowserPaste.maxBytes`). */
export const SIM_PASTE_MAX_BYTES = 20 * 1024 * 1024;

// MARK: - Geometry

/** Degrees to turn a picture clockwise to show it upright: 0, 90, 180 or 270. */
export type Rotation = 0 | 90 | 180 | 270;

export function asRotation(degrees: number): Rotation {
  const turned = (((Math.round(degrees / 90) * 90) % 360) + 360) % 360;
  return turned as Rotation;
}

/** A picture's size once turned upright. */
export function uprightSize(picture: Size, rotation: Rotation): Size {
  return rotation === 90 || rotation === 270
    ? { width: picture.height, height: picture.width }
    : picture;
}

export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/** The upright screen fitted in the pane, keeping its proportions (letterboxed), centred. */
export function fitScreen(view: Size, screen: Size): Rect {
  if (view.width <= 0 || view.height <= 0 || screen.width <= 0 || screen.height <= 0) {
    return { x: 0, y: 0, width: Math.max(view.width, 0), height: Math.max(view.height, 0) };
  }
  const scale = Math.min(view.width / screen.width, view.height / screen.height);
  const width = screen.width * scale;
  const height = screen.height * scale;
  return { x: (view.width - width) / 2, y: (view.height - height) / 2, width, height };
}

/**
 * A point in the pane (CSS pixels from its top-left) as a fraction of the upright screen
 * drawn in `rect`. `null` outside it, unless `clamp` (a drag that leaves the screen keeps
 * moving along its edge, and lifts there).
 */
export function screenFraction(
  x: number,
  y: number,
  rect: Rect,
  clamp: boolean,
): { x: number; y: number } | null {
  if (rect.width <= 0 || rect.height <= 0) return null;
  const fx = (x - rect.x) / rect.width;
  const fy = (y - rect.y) / rect.height;
  if (clamp) return { x: clamp01(fx), y: clamp01(fy) };
  if (fx < 0 || fx > 1 || fy < 0 || fy > 1) return null;
  return { x: fx, y: fy };
}

function clamp01(value: number): number {
  return Math.min(1, Math.max(0, value));
}

/**
 * How to draw a picture turned by `rotation` into `rect` (device pixels): translate to the
 * centre, turn, then draw the picture `width` x `height` centred on the origin.
 */
export function drawPlan(
  rect: Rect,
  rotation: Rotation,
): { cx: number; cy: number; radians: number; width: number; height: number } {
  const sideways = rotation === 90 || rotation === 270;
  return {
    cx: rect.x + rect.width / 2,
    cy: rect.y + rect.height / 2,
    radians: (rotation * Math.PI) / 180,
    width: sideways ? rect.height : rect.width,
    height: sideways ? rect.width : rect.height,
  };
}

/**
 * The size to ask the daemon for: the upright screen as the pane draws it, in physical pixels
 * (or the whole pane before the screen's shape is known). `null` for an empty pane.
 */
export function streamSize(
  view: Size,
  screen: Size | null,
  devicePixelRatio: number,
): { width: number; height: number } | null {
  const scale = devicePixelRatio > 0 ? devicePixelRatio : 1;
  const area =
    screen === null ? { width: view.width, height: view.height } : fitScreen(view, screen);
  const width = Math.round(area.width * scale);
  const height = Math.round(area.height * scale);
  if (width < 1 || height < 1) return null;
  return { width, height };
}

// MARK: - Input

/** A touch. With `pinch`, a second finger mirrors the first through the screen's centre. */
export function touchInput(
  phase: 'begin' | 'move' | 'end',
  point: { x: number; y: number },
  pinch: boolean,
): SimInputEvent {
  return pinch
    ? { kind: 'touch', phase, x: point.x, y: point.y, x2: 1 - point.x, y2: 1 - point.y }
    : { kind: 'touch', phase, x: point.x, y: point.y };
}

export interface SimWheelInput {
  readonly deltaX: number;
  readonly deltaY: number;
  /** `WheelEvent.deltaMode`: 0 pixels, 1 lines, 2 pages. */
  readonly deltaMode: number;
}

/**
 * A wheel turn over `point` as a scroll in fractions of the screen drawn in `rect`. DOM deltas
 * are positive towards what is further down, which is what `dy` means.
 */
export function scrollInput(
  point: { x: number; y: number },
  wheel: SimWheelInput,
  rect: Rect,
): SimInputEvent | null {
  if (rect.width <= 0 || rect.height <= 0) return null;
  const factor = wheel.deltaMode === 1 ? WHEEL_LINE_PX : wheel.deltaMode === 2 ? rect.height : 1;
  const dx = (wheel.deltaX * factor) / rect.width;
  const dy = (wheel.deltaY * factor) / rect.height;
  if (dx === 0 && dy === 0) return null;
  return { kind: 'scroll', x: point.x, y: point.y, dx, dy };
}

/** What a key press in the pane means. */
export type SimKeyAction =
  | { readonly kind: 'send'; readonly events: readonly SimInputEvent[] }
  /** Ctrl+V (or Ctrl+Shift+V): type the clipboard as committed text. */
  | { readonly kind: 'paste' }
  /** Not the simulator's: a lone modifier, a key it has no use for, or the app's shortcut. */
  | { readonly kind: 'ignore' };

/**
 * Shortcuts that edit text (Ctrl here, Command on the Mac), which go to the simulator, by the
 * letter typed: on AZERTY, Ctrl+A is the key a US keyboard calls Q.
 */
const EDITING_LETTERS: ReadonlySet<string> = new Set(['a', 'c', 'x', 'z']);

const US_SYMBOLS: Readonly<Record<string, string>> = {
  Digit1: '1!',
  Digit2: '2@',
  Digit3: '3#',
  Digit4: '4$',
  Digit5: '5%',
  Digit6: '6^',
  Digit7: '7&',
  Digit8: '8*',
  Digit9: '9(',
  Digit0: '0)',
  Minus: '-_',
  Equal: '=+',
  BracketLeft: '[{',
  BracketRight: ']}',
  Backslash: '\\|',
  Semicolon: ';:',
  Quote: '\'"',
  Backquote: '`~',
  Comma: ',<',
  Period: '.>',
  Slash: '/?',
  Space: '  ',
};

/** What a US keyboard types with the key at `code` (Swift `SimKeyPress.typed`). */
export function usTyped(code: string, shift: boolean): string | null {
  if (/^Key[A-Z]$/.test(code)) {
    const letter = code.slice(3);
    return shift ? letter : letter.toLowerCase();
  }
  const pair = US_SYMBOLS[code];
  if (pair === undefined) return null;
  return shift ? pair.charAt(1) : pair.charAt(0);
}

const MODIFIER_CODES: ReadonlySet<string> = new Set([
  'ShiftLeft',
  'ShiftRight',
  'ControlLeft',
  'ControlRight',
  'AltLeft',
  'AltRight',
  'MetaLeft',
  'MetaRight',
  'CapsLock',
]);

function chord(modifiers: readonly string[], code: string): SimInputEvent[] {
  return [
    ...[...modifiers, code].map((each): SimInputEvent => ({
      kind: 'key',
      action: 'down',
      code: each,
    })),
    ...[code, ...[...modifiers].reverse()].map((each): SimInputEvent => ({
      kind: 'key',
      action: 'up',
      code: each,
    })),
  ];
}

/**
 * A key pressed in the pane as the simulator's own (Swift `SimKeyPress`). Every press is sent
 * whole on key-down (modifiers and key down, then up), and a held key as this keyboard's
 * repeats, so losing focus or the connection never leaves a key down. The simulator reads a key
 * by its place on a US keyboard, so a character this layout types elsewhere goes as text.
 * Ctrl+A/C/X/Z edit text in the simulator (Command on iOS, Control on Android); Ctrl+V pastes
 * this computer's clipboard; other Ctrl chords are the app's.
 */
export function simKeyPress(
  input: KeyInput & { readonly isComposing?: boolean },
  down: boolean,
  platform: SimPlatform,
): SimKeyAction {
  if (!down) return { kind: 'ignore' };
  // A dead key or an input method's key only starts a character: what it composes arrives
  // as text (a dead key's next press, or `compositionend`), never by the key's position.
  if (input.isComposing === true || input.key === 'Dead' || input.key === 'Process') {
    return { kind: 'ignore' };
  }
  const code = input.code === '' || input.code === 'Unidentified' ? null : input.code;
  if (code !== null && MODIFIER_CODES.has(code)) return { kind: 'ignore' };
  // AltGr arrives as Ctrl+Alt and types its character.
  const altGr = input.ctrlKey && input.altKey;
  const command = input.ctrlKey && !altGr;
  if (command && !input.metaKey && input.key.toLowerCase() === 'v') return { kind: 'paste' };
  const printable = /^.$/u.test(input.key);
  if (!command && !input.metaKey && printable) {
    if (code !== null && usTyped(code, input.shiftKey) === input.key) {
      return { kind: 'send', events: chord(input.shiftKey ? ['ShiftLeft'] : [], code) };
    }
    return { kind: 'send', events: [{ kind: 'text', text: input.key }] };
  }
  if (code === null || input.metaKey) return { kind: 'ignore' };
  const modifiers: string[] = [];
  if (input.altKey && !altGr) modifiers.push('AltLeft');
  if (input.shiftKey) modifiers.push('ShiftLeft');
  if (command) {
    // Matched by the letter this layout types, and sent as that letter's US key, which is how
    // the simulator reads a key.
    const letter = input.key.toLowerCase();
    if (!EDITING_LETTERS.has(letter)) return { kind: 'ignore' };
    const commandKey = platform === 'ios' ? 'MetaLeft' : 'ControlLeft';
    return {
      kind: 'send',
      events: chord([commandKey, ...modifiers], `Key${letter.toUpperCase()}`),
    };
  }
  return { kind: 'send', events: chord(modifiers, code) };
}

// MARK: - Shortcuts

/**
 * The shortcuts of Apple's Simulator app (SIM-36), with Ctrl for Command: Home Ctrl+Shift+H,
 * Lock Ctrl+L, Rotate Ctrl+Left and Ctrl+Right, Screenshot Ctrl+S, Record Ctrl+R. None is one of
 * the app's own defaults; a chord the person has bound to an app action stays the app's.
 */
export type SimShortcut =
  | { readonly kind: 'button'; readonly button: 'home' | 'lock' }
  | { readonly kind: 'rotate'; readonly clockwise: boolean }
  | { readonly kind: 'screenshot' }
  | { readonly kind: 'record' };

/** What each shortcut is called, for the header's tooltips and the docs. */
export const SIM_SHORTCUT_KEYS = {
  home: 'Ctrl+Shift+H',
  lock: 'Ctrl+L',
  rotateLeft: 'Ctrl+Left',
  rotateRight: 'Ctrl+Right',
  screenshot: 'Ctrl+S',
  record: 'Ctrl+R',
} as const;

/** The shortcut a key-down is, matched by the letter typed (as Ctrl+A/C/X/Z are), or null. */
export function simShortcut(input: KeyInput): SimShortcut | null {
  // Ctrl alone or with Shift; Ctrl+Alt is AltGr on many layouts.
  if (!input.ctrlKey || input.altKey || input.metaKey) return null;
  if (input.code === 'ArrowLeft' || input.key === 'ArrowLeft') {
    return input.shiftKey ? null : { kind: 'rotate', clockwise: false };
  }
  if (input.code === 'ArrowRight' || input.key === 'ArrowRight') {
    return input.shiftKey ? null : { kind: 'rotate', clockwise: true };
  }
  const letter = input.key.toLowerCase();
  if (input.shiftKey) return letter === 'h' ? { kind: 'button', button: 'home' } : null;
  switch (letter) {
    case 'l':
      return { kind: 'button', button: 'lock' };
    case 's':
      return { kind: 'screenshot' };
    case 'r':
      return { kind: 'record' };
    default:
      return null;
  }
}

/** Whether `sim`, which is on, can do `shortcut`: Home and Lock only where it has them. */
export function canDoShortcut(shortcut: SimShortcut, sim: SimInfo): boolean {
  return shortcut.kind !== 'button' || sim.buttons.includes(shortcut.button);
}

/**
 * A quarter turn against the clock: the engine's own turn without an orientation is clockwise.
 * `isPhone`: an iPhone, which skips upside down.
 */
export function quarterTurnLeft(from: SimOrientation, isPhone = false): SimOrientation {
  switch (from) {
    case 'portrait':
      return 'landscape_right';
    case 'landscape_right':
      // An iPhone is never upside down (Swift `turnedLeft(isPhone:)`).
      return isPhone ? 'landscape_left' : 'portrait_upside_down';
    case 'portrait_upside_down':
      return 'landscape_left';
    case 'landscape_left':
      return 'portrait';
  }
}

/** The shortcut a header control has, for its tooltip, or null. */
export function controlShortcut(control: SimControl): string | null {
  switch (control.kind) {
    case 'button':
      return control.button === 'home'
        ? SIM_SHORTCUT_KEYS.home
        : control.button === 'lock'
          ? SIM_SHORTCUT_KEYS.lock
          : null;
    case 'rotate':
      return SIM_SHORTCUT_KEYS.rotateRight;
    case 'screenshot':
      return SIM_SHORTCUT_KEYS.screenshot;
    case 'record':
      return SIM_SHORTCUT_KEYS.record;
    case 'appearance':
      return null;
  }
}

// MARK: - Picked elements

/** How many Unicode code points of a picked text are kept (C5). */
export const PICK_TEXT_MOST = 200;

/** Removed from a picked text first (C5 v4): what would hide words from the person. */
function hidden(code: number, char: string): boolean {
  if (code === 0x200c || code === 0x200d) return false; // the joiners words and emoji need
  if (code >= 0xe0000 && code <= 0xe0fff) return true; // tags and the rest of their plane
  if (code >= 0xfe00 && code <= 0xfe0d) return true; // variation selectors but U+FE0E, U+FE0F
  return /^\p{Cf}$/u.test(char);
}

/**
 * A picked element's text as the chat gets it (C5): it comes from whatever app is on the phone,
 * so it is untrusted. Invisible characters are removed; control characters and line and
 * paragraph separators become a space each; double quotes become apostrophes; past 200 code
 * points it is cut and gets an ellipsis. Null when nothing but spaces is left.
 */
export function pickedText(text: string | null | undefined): string | null {
  if (text == null) return null;
  const kept: string[] = [];
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    if (hidden(code, char)) continue;
    if (/^\p{Cc}$/u.test(char) || code === 0x2028 || code === 0x2029) kept.push(' ');
    else if (char === '"') kept.push("'");
    else kept.push(char);
  }
  if (kept.every((char) => char === ' ')) return null;
  return kept.length > PICK_TEXT_MOST
    ? `${kept.slice(0, PICK_TEXT_MOST).join('')}\u2026`
    : kept.join('');
}

/**
 * What Add to Chat puts in the chat box for a picked element (C5), the same in every app:
 * `On <simulator>: <kind> "<label>" (id <identifier>, value "<value>"). Picture: <path>`,
 * leaving out what is empty. `picture` is null when the chat runs on another machine than the
 * simulator, whose path would mean nothing there.
 */
export function pickChatText(
  simulator: string,
  element: Pick<SimElement, 'kind' | 'label' | 'value' | 'identifier'>,
  picture: string | null,
): string {
  const label = pickedText(element.label);
  const identifier = pickedText(element.identifier);
  const value = pickedText(element.value);
  let text = `On ${simulator}: ${element.kind}`;
  if (label !== null) text += ` "${label}"`;
  const details = [
    ...(identifier === null ? [] : [`id ${identifier}`]),
    ...(value === null ? [] : [`value "${value}"`]),
  ];
  if (details.length > 0) text += ` (${details.join(', ')})`;
  text += '.';
  if (picture !== null) text += ` Picture: ${picture}`;
  return text;
}

// MARK: - Dropped apps

/** The app files a simulator installs (C6): `.app` or `.ipa` on iOS, `.apk` on Android. */
const APP_FILES: readonly string[] = ['.app', '.ipa', '.apk'];

/**
 * Whether a file dropped on a pane can be installed (C6, Swift `SimSession.install`): an app
 * file, and only on a simulator on this computer, whose daemon reads it from its own disk.
 * Otherwise what the pane says. An app for the other platform is the daemon's to refuse.
 */
export function droppedApp(
  name: string,
  local: boolean,
  machineName: string | null,
): { readonly ok: true } | { readonly ok: false; readonly message: string } {
  const lower = name.toLowerCase();
  if (!APP_FILES.some((end) => lower.endsWith(end))) {
    return { ok: false, message: 'Drop an app here: a .app, .ipa or .apk file.' };
  }
  if (!local) {
    return {
      ok: false,
      message: `This simulator is on ${machineName ?? 'another machine'}. Only one on this computer can take a dropped app.`,
    };
  }
  return { ok: true };
}

// MARK: - Links

/**
 * What Open Link sends (Swift `SimEntry.link`): a web address or an app's deep link as typed,
 * or, without a scheme, a web page: `http://` for this machine's own names and addresses
 * (`localhost:3000`, `192.168.1.5`), `https://` for the rest. `localhost:3000` has a port, not
 * a scheme. Null for nothing to open.
 */
export function linkToOpen(typed: string): string | null {
  const text = typed.trim();
  if (text === '') return null;
  const colon = text.indexOf(':');
  if (colon > 0) {
    const scheme = text.slice(0, colon);
    const rest = text.slice(colon + 1);
    const isScheme = /^[A-Za-z][A-Za-z0-9+.-]*$/.test(scheme);
    const port = /^[^/?#]*/.exec(rest)?.[0] ?? '';
    const isPort =
      port !== '' && /^\d+$/.test(port) && !['tel', 'sms'].includes(scheme.toLowerCase());
    if (isScheme && !isPort) return text;
  }
  const host = /^[^:/?#]*/.exec(text)?.[0] ?? '';
  const local = host.toLowerCase() === 'localhost' || /^[\d.]+$/.test(host);
  return `${local ? 'http' : 'https'}://${text}`;
}

/** A location as a person types it, `37.33, -122.03` as maps copy it (Swift `SimEntry.location`). */
export function locationFrom(typed: string): SimPlace | null {
  const parts = typed.split(/[\s,]+/).filter((part) => part !== '');
  if (parts.length !== 2) return null;
  const [latitude, longitude] = parts.map(Number) as [number, number];
  if (!Number.isFinite(latitude) || !Number.isFinite(longitude)) return null;
  if (Math.abs(latitude) > 90 || Math.abs(longitude) > 180) return null;
  return { latitude, longitude };
}

/** What Set Location says when it cannot read what was typed. */
export const LOCATION_HELP = 'Type a location as latitude, longitude: 51.5074, -0.1278';

/** The text sizes, in order, as the menu names them (Swift `SimTextSize.title`). */
export const TEXT_SIZES: readonly { readonly size: SimTextSize; readonly title: string }[] = [
  { size: 'small', title: 'Small' },
  { size: 'default', title: 'Default' },
  { size: 'large', title: 'Large' },
  { size: 'extra_large', title: 'Extra Large' },
  { size: 'accessibility', title: 'Largest (Accessibility)' },
];

/** A button the More menu offers, with the Mac's symbol for it. */
export type MoreButton = {
  readonly button: SimButton;
  readonly title: string;
  readonly icon: SfSymbolName;
};

/** The menu's buttons beyond the header's (SIM-33): only those `SimInfo.buttons` lists (C1). */
export function moreButtons(sim: SimInfo): readonly MoreButton[] {
  const named: readonly MoreButton[] = [
    { button: 'volume_up', title: 'Volume Up', icon: 'speaker.plus' },
    { button: 'volume_down', title: 'Volume Down', icon: 'speaker.minus' },
    { button: 'shake', title: 'Shake', icon: 'iphone.radiowaves.left.and.right' },
  ];
  return named.filter(({ button }) => sim.buttons.includes(button));
}

// MARK: - The chat a picked element goes to

/**
 * The chat a picked element goes to among a workspace's chats (Swift `SimPicked.chat`): the one
 * used last, else the first on screen, else the first.
 */
export function chooseChat<Chat>(
  chats: readonly Chat[],
  usedAt: (chat: Chat) => number | null,
  isShown: (chat: Chat) => boolean,
): Chat | null {
  let last: Chat | null = null;
  let lastAt = -Infinity;
  for (const chat of chats) {
    const at = usedAt(chat);
    if (at !== null && at > lastAt) {
      last = chat;
      lastAt = at;
    }
  }
  return last ?? chats.find(isShown) ?? chats[0] ?? null;
}

/** `draft` with `text` on a line of its own after it, ready for more (Swift `SimPicked.draft`). */
export function draftAdding(draft: string, text: string): string {
  const gap = draft === '' || draft.endsWith('\n') ? '' : '\n';
  return `${draft}${gap}${text}\n`;
}

/** A picked element's card: its first text, else its kind; then its kind, and if disabled. */
export function pickedCard(element: SimElement): { readonly title: string; readonly kind: string } {
  // A kind is named in words, as the Mac's SimSelectionView does: text-field is "Text field"
  // on the card's kind line, and "Text Field" (Swift's `capitalized`) as a title.
  const words = element.kind.replaceAll('-', ' ');
  const kind = words.charAt(0).toUpperCase() + words.slice(1);
  const title =
    pickedText(element.label) ??
    pickedText(element.value) ??
    pickedText(element.identifier) ??
    words
      .toLowerCase()
      .replace(/(^|\s)(\S)/g, (_, space: string, letter: string) => space + letter.toUpperCase());
  return { title, kind: element.enabled ? kind : `${kind}, disabled` };
}

// MARK: - Fingers

type Point = { readonly x: number; readonly y: number };

/**
 * Turns fingers on a touchscreen into the simulator's one- or two-finger gestures (Swift
 * `SimTouchTracker`). Two fingers rarely land together, and a gesture keeps the number it began
 * with, so the first one waits a moment (`waiting`, then `flush`) for the second; otherwise every
 * pinch would start with a tap.
 */
export class SimTouchTracker {
  /** How far a waiting finger may move, in fractions of the screen, before it is a drag. */
  static readonly slop = 0.01;
  static readonly waitMs = 50;
  private fingers: { id: number; point: Point }[] = [];
  /** Fingers of the gesture the simulator has begun; 0 while the first one waits. */
  private begun = 0;
  /** A two-finger gesture ended with a finger still down, which starts nothing by itself. */
  private spent = false;

  get waiting(): boolean {
    return this.begun === 0 && this.fingers.length === 1 && !this.spent;
  }

  get active(): boolean {
    return this.fingers.length > 0;
  }

  began(id: number, point: Point): SimInputEvent[] {
    if (this.spent || this.fingers.length >= 2) return [];
    this.fingers.push({ id, point });
    if (this.fingers.length !== 2) return [];
    const [first, second] = this.fingers;
    if (first === undefined || second === undefined) return [];
    const events: SimInputEvent[] = [];
    if (this.begun === 1) events.push(touchAt('end', first.point));
    this.begun = 2;
    events.push(touchAt('begin', first.point, second.point));
    return events;
  }

  /** The moment is over: a finger still alone begins its own gesture. */
  flush(): SimInputEvent[] {
    const first = this.fingers[0];
    if (!this.waiting || first === undefined) return [];
    this.begun = 1;
    return [touchAt('begin', first.point)];
  }

  moved(points: ReadonlyMap<number, Point>): SimInputEvent[] {
    if (this.spent || !this.fingers.some((finger) => points.has(finger.id))) return [];
    const first = this.fingers[0];
    if (first === undefined) return [];
    const now = points.get(first.id);
    if (
      this.waiting &&
      now !== undefined &&
      Math.hypot(now.x - first.point.x, now.y - first.point.y) < SimTouchTracker.slop
    ) {
      return [];
    }
    const events = this.flush();
    for (const finger of this.fingers) finger.point = points.get(finger.id) ?? finger.point;
    return [...events, this.current('move')];
  }

  ended(id: number, point: Point): SimInputEvent[] {
    const index = this.fingers.findIndex((finger) => finger.id === id);
    const finger = this.fingers[index];
    if (finger === undefined) return [];
    let events: SimInputEvent[] = [];
    if (!this.spent) {
      events = this.flush();
      finger.point = point;
      events.push(this.current('end'));
      this.spent = this.begun === 2;
      this.begun = 0;
    }
    this.fingers.splice(index, 1);
    if (this.fingers.length === 0) this.spent = false;
    return events;
  }

  /** The touches were taken away: lift what is down. */
  cancelled(): SimInputEvent[] {
    const events = this.begun > 0 && !this.spent ? [this.current('end')] : [];
    this.fingers = [];
    this.begun = 0;
    this.spent = false;
    return events;
  }

  private current(phase: 'move' | 'end'): SimInputEvent {
    const [first, second] = this.fingers;
    return touchAt(
      phase,
      first?.point ?? { x: 0, y: 0 },
      this.begun === 2 ? second?.point : undefined,
    );
  }
}

function touchAt(phase: 'begin' | 'move' | 'end', point: Point, second?: Point): SimInputEvent {
  return second === undefined
    ? { kind: 'touch', phase, x: point.x, y: point.y }
    : { kind: 'touch', phase, x: point.x, y: point.y, x2: second.x, y2: second.y };
}

// MARK: - Slow links

/**
 * `op` and one still waiting to be sent, as one (Swift `SimOp.joined`): on a slow link a drag
 * keeps only where the finger is now, scrolls add up, and only the newest size counts. `null`
 * when both must go.
 */
export function joinSimOps(waiting: SimOp, op: SimOp): SimOp | null {
  if (waiting.action === 'resize' && op.action === 'resize') return op;
  if (waiting.action !== 'input' || op.action !== 'input') return null;
  const before = waiting.event;
  const now = op.event;
  if (
    before.kind === 'touch' &&
    now.kind === 'touch' &&
    before.phase === 'move' &&
    now.phase === 'move' &&
    (before.x2 == null) === (now.x2 == null)
  ) {
    return op;
  }
  if (before.kind === 'scroll' && now.kind === 'scroll') {
    return { ...op, event: { ...now, dx: before.dx + now.dx, dy: before.dy + now.dy } };
  }
  return null;
}
