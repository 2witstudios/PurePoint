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

import type {
  SimAppearance,
  SimButton,
  SimInfo,
  SimInputEvent,
  SimPlatform,
  SimSupport,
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

/** What a simulator is, in words for the person: never "device". */
export function simNoun(sim: Pick<SimInfo, 'kind'> | null): string {
  return sim?.kind === 'phone' ? 'phone' : 'simulator';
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

export function isHumanDriving(sim: SimInfo | null): boolean {
  return sim?.driver === 'human';
}

/**
 * Who is driving, for the header: the person, an agent (by name when this app knows it), or
 * nobody. `agentName` names an agent of a project this app shows.
 */
export function driverText(
  sim: SimInfo | null,
  agentName: (agentId: string) => string | null,
): string {
  if (sim === null) return '';
  if (sim.driver === 'human') return 'You are driving';
  const agentId = sim.claim?.agent_id ?? null;
  if (agentId !== null) return `${agentName(agentId) ?? agentId} is driving`;
  if (sim.claim != null) return 'An agent of another project is driving';
  return 'No agent is using it';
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

/** What covers the screen when there is no live picture to show, and what it offers. */
export type SimCover =
  | { readonly kind: 'none' }
  | { readonly kind: 'connecting' }
  /** Being set up or started: the first use downloads tools. */
  | { readonly kind: 'progress'; readonly message: string; readonly percent: number | null }
  /** Off, or stopped with a problem: `start` boots it again. */
  | { readonly kind: 'off'; readonly message: string }
  | { readonly kind: 'shutting_down' }
  /** The stream ended or failed. `choose` offers another simulator. */
  | {
      readonly kind: 'ended';
      readonly message: string;
      readonly retry: boolean;
      readonly choose: boolean;
    };

export function simCover(phase: SimPhase, sim: SimInfo | null, hasFrame: boolean): SimCover {
  switch (phase.kind) {
    case 'closed':
      return { kind: 'ended', message: phase.message, retry: true, choose: true };
    case 'failed':
      return {
        kind: 'ended',
        message: phase.message,
        retry: true,
        choose: phase.code === 'SIM_NOT_FOUND' || phase.code === null,
      };
    case 'connecting':
      if (sim === null || !hasFrame) return { kind: 'connecting' };
      break;
    case 'live':
      break;
  }
  if (sim === null) return { kind: 'connecting' };
  switch (sim.power) {
    case 'off':
      return {
        kind: 'off',
        message: sim.problem?.message ?? `${sim.name} is off.`,
      };
    case 'booting':
      return {
        kind: 'progress',
        message: sim.progress?.message ?? `Starting ${sim.name}…`,
        percent: sim.progress?.percent ?? null,
      };
    case 'shutting_down':
      return { kind: 'shutting_down' };
    case 'on':
      if (sim.problem != null) return { kind: 'off', message: sim.problem.message };
      if (!hasFrame) {
        return {
          kind: 'progress',
          message: sim.progress?.message ?? `Waiting for ${sim.name}'s screen…`,
          percent: sim.progress?.percent ?? null,
        };
      }
      return { kind: 'none' };
  }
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

/** The picker's order: on first, then PurePoint's own, then by name. */
export function sortSims(sims: readonly SimInfo[]): SimInfo[] {
  const rank = (sim: SimInfo): number =>
    sim.power === 'on' || sim.power === 'booting' ? 0 : sim.made_by_purepoint === true ? 1 : 2;
  return [...sims].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}

// MARK: - Header

/** A header control. */
export type SimControl =
  | { readonly kind: 'button'; readonly button: SimButton }
  | { readonly kind: 'rotate' }
  | { readonly kind: 'appearance'; readonly next: SimAppearance }
  | { readonly kind: 'screenshot' }
  | { readonly kind: 'record'; readonly on: boolean };

const BUTTON_ORDER: readonly SimButton[] = ['back', 'home', 'app_switcher', 'lock'];

/** The header's controls for what this simulator supports, while it is on. */
export function simControls(sim: SimInfo | null): readonly SimControl[] {
  if (sim?.power !== 'on') return [];
  const controls: SimControl[] = BUTTON_ORDER.filter((button) => sim.buttons.includes(button)).map(
    (button) => ({ kind: 'button', button }),
  );
  controls.push({ kind: 'rotate' });
  if (sim.appearance != null) {
    controls.push({ kind: 'appearance', next: sim.appearance === 'dark' ? 'light' : 'dark' });
  }
  controls.push({ kind: 'screenshot' }, { kind: 'record', on: sim.recording !== true });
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
      return control.next === 'dark' ? 'Dark Appearance' : 'Light Appearance';
    case 'screenshot':
      return 'Screenshot';
    case 'record':
      return control.on ? 'Record' : 'Stop Recording';
  }
}

/** The SF Symbol (Lucide through the parity matrix) a control shows. */
export function controlIcon(control: SimControl): SfSymbolName {
  switch (control.kind) {
    case 'button':
      switch (control.button) {
        case 'home':
          return 'house';
        case 'back':
          return 'chevron.left';
        case 'app_switcher':
          return 'square.stack';
        case 'lock':
          return 'lock.fill';
      }
      return 'circle';
    case 'rotate':
      return 'arrow.clockwise';
    case 'appearance':
      return control.next === 'dark' ? 'moon' : 'sun.max';
    case 'screenshot':
      return 'photo';
    case 'record':
      return control.on ? 'largecircle.fill.circle' : 'stop.fill';
  }
}

/** What a saved screenshot or recording says. */
export function savedText(what: 'screenshot' | 'recording', path: string, local: boolean): string {
  const noun = what === 'screenshot' ? 'Screenshot' : 'Recording';
  return local ? `${noun} saved to ${path}` : `${noun} saved on the project's machine: ${path}`;
}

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
  | { readonly kind: 'send'; readonly event: SimInputEvent }
  /** Ctrl+V (or Ctrl+Shift+V): type the clipboard as committed text. */
  | { readonly kind: 'paste' }
  | { readonly kind: 'ignore' };

/**
 * A DOM key event as simulator input. The daemon wants the key's place (`code`), not what it
 * types, and modifiers are keys of their own, so every key with a code is sent, Shift and
 * Control included. Ctrl+V pastes.
 */
export function simKeyInput(input: KeyInput, down: boolean): SimKeyAction {
  if (down && input.ctrlKey && !input.altKey && !input.metaKey && input.key.toLowerCase() === 'v') {
    return { kind: 'paste' };
  }
  if (input.code === '' || input.code === 'Unidentified') return { kind: 'ignore' };
  return { kind: 'send', event: { kind: 'key', action: down ? 'down' : 'up', code: input.code } };
}
