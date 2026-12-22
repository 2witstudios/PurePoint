// Port of the pure parts of apps/purepoint-macos/purepoint-macos/State/BrowserSession.swift
// (`BrowserAddress`, `BrowserLinks.isLoopback`) and Views/Browser/BrowserCanvas.swift (the input
// mapping), for browser panes: live views of a tab in the headless browser of the project's machine.
//
// Everything here is pure, so the pane's DOM handlers (views/browser/BrowserPaneView.tsx) only
// read the event and send what these return.
//
// Differences from Swift:
// - Keys come from DOM `KeyboardEvent`s, whose `key` is already the DOM key name the daemon
//   wants, so there is no virtual-key-code table. `code` is passed through.
// - Paste and copy are Ctrl+V / Ctrl+C (Cmd on the Mac); Ctrl+Shift+V pastes too.
// - Wheel deltas arrive in pixels (`deltaMode` 0) or lines/pages, scaled like the Mac's
//   non-precise wheel (40 px a line).

import type {
  BrowserInputEvent,
  BrowserMouseButton,
  BrowserSignInNeeded,
  BrowserTabInfo,
} from '../protocol';

/** A browser runs on the selected project’s daemon. */
export function canOpenProjectBrowser(project: { readonly isRemote: boolean } | null): boolean {
  return project !== null;
}

// MARK: - Addresses

/** A pane tab's title: the page's host (and port), or "Browser" before a page loads. */
export function browserTabTitle(url: string | null): string {
  if (url === null || url === '' || url === 'about:blank') return 'Browser';
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return url;
  }
  if (parsed.hostname === '') return url;
  return parsed.port === '' ? parsed.hostname : `${parsed.hostname}:${parsed.port}`;
}

/** What the address field shows: blank for a blank page. */
export function addressFieldText(url: string | null): string {
  if (url === null || url === 'about:blank') return '';
  return url;
}

/**
 * Whether a link points at the machine it was printed on: `localhost` (and `*.localhost`),
 * any of 127.0.0.0/8, 0.0.0.0 or [::1], over http(s). Swift `BrowserLinks.isLoopback`.
 */
export function isLoopbackUrl(url: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
  const host = parsed.hostname.toLowerCase();
  return (
    host === 'localhost' ||
    host.endsWith('.localhost') ||
    /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host) ||
    host === '0.0.0.0' ||
    host === '::1' ||
    host === '[::1]'
  );
}

// MARK: - Session state

/** Swift `BrowserSession.Phase`. */
export type BrowserPhase =
  | { readonly kind: 'connecting' }
  | { readonly kind: 'live' }
  /** The tab closed (from `pu browser close`, or the browser exited). */
  | { readonly kind: 'closed' }
  | { readonly kind: 'failed'; readonly message: string };

/** After this many failed attempts in a row the pane says the connection failed (Swift: > 3). */
export const BROWSER_FAILED_AFTER = 3;

/** How long a notice stays over the page. */
export const BROWSER_NOTICE_MS = 4000;

/** The viewport the pane assumes before the first frame (Swift `frameSize`). */
export const DEFAULT_FRAME_SIZE = { width: 1280, height: 800 } as const;

/** Whether the person drives the tab (agents' actions wait). */
export function isHumanDriving(tab: BrowserTabInfo | null): boolean {
  return tab?.driver === 'human';
}

/** The machine whose browser a pane shows, for what its sign-in banners say. */
export type BrowserHost =
  | { readonly isLocal: true }
  /** Another machine, by name when known. A window can only be opened on that machine. */
  | { readonly isLocal: false; readonly name: string | null };

/**
 * What dismissing the banner remembers (Swift `BrowserSignInNeeded.dismissalKey`): it returns
 * for another site, and for a Google sign-in that another site starts.
 */
export function signInDismissalKey(needed: BrowserSignInNeeded): string {
  let start = needed.url;
  try {
    start = new URL(needed.url).host;
  } catch {
    // Not an address: compared as it is.
  }
  return `${needed.reason} ${needed.site} ${start}`;
}

/**
 * The banner for a page that can only be signed in to in a browser window (`sign_in_needed`),
 * or `null` when there is none or the person dismissed it (Swift `BrowserTabInfo.signInNotice`).
 */
export function signInNotice(
  tab: BrowserTabInfo | null,
  host: BrowserHost,
  dismissed: string | null,
): string | null {
  const needed = tab?.sign_in_needed ?? null;
  if (needed === null || signInDismissalKey(needed) === dismissed) return null;
  const why =
    needed.reason === 'google'
      ? 'Google only allows sign-in in a browser window.'
      : `${needed.site} needs a browser window to sign in.`;
  return host.isLocal
    ? `${why} You'll stay signed in here afterwards.`
    : `${why} Sign in on ${host.name ?? 'the machine this project is on'}, from this page in PurePoint.`;
}

/**
 * What a pane says while a sign-in window is open on its machine, and whether it may close it:
 * only a project of this machine that started it (Swift `BrowserTabInfo.signingIn`).
 */
export function signingIn(
  tab: BrowserTabInfo | null,
  host: BrowserHost,
): { readonly text: string; readonly canFinish: boolean } | null {
  if (tab?.sign_in !== true) return null;
  if (!host.isLocal) {
    const where = host.name ?? "this project's machine";
    return {
      text: `Someone is signing in on ${where}. This page comes back when they finish.`,
      canFinish: false,
    };
  }
  return tab.sign_in_owner === true
    ? {
        text: "Signing in, in a browser window. Close the window or click Done when you're finished. Agents wait until then.",
        canFinish: true,
      }
    : {
        text: 'A sign-in is open in a browser window, from another project. This page comes back when it closes.',
        canFinish: false,
      };
}

/**
 * Text an `eval` result carries for Copy: only a non-empty string (Swift `BrowserJSONValue`).
 */
export function evalText(value: unknown): string | null {
  return typeof value === 'string' && value !== '' ? value : null;
}

/** The expression Copy evaluates: the page's selected text. */
export const COPY_SELECTION_EXPRESSION = "String(getSelection ? getSelection() : '')";

// MARK: - Input mapping

/** Modifier bits, as Chromium numbers them. */
export const BROWSER_MODIFIERS = { alt: 1, control: 2, meta: 4, shift: 8 } as const;

export interface ModifierKeys {
  readonly altKey: boolean;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
}

export function browserModifiers(event: ModifierKeys): number {
  let bits = 0;
  if (event.altKey) bits |= BROWSER_MODIFIERS.alt;
  if (event.ctrlKey) bits |= BROWSER_MODIFIERS.control;
  if (event.metaKey) bits |= BROWSER_MODIFIERS.meta;
  if (event.shiftKey) bits |= BROWSER_MODIFIERS.shift;
  return bits;
}

export interface Size {
  readonly width: number;
  readonly height: number;
}

/**
 * A point in the pane (CSS pixels from its top-left) as CSS pixels in the page, whose viewport
 * (`page`) may differ from the pane's size while a resize is on its way.
 */
export function pagePoint(x: number, y: number, view: Size, page: Size): { x: number; y: number } {
  const sx = view.width > 0 ? page.width / view.width : 1;
  const sy = view.height > 0 ? page.height / view.height : 1;
  return { x: x * sx, y: y * sy };
}

/** `MouseEvent.button` as the daemon names it. */
export function mouseButton(button: number): BrowserMouseButton {
  switch (button) {
    case 0:
      return 'left';
    case 1:
      return 'middle';
    case 2:
      return 'right';
    default:
      return 'none';
  }
}

export interface PointerInput extends ModifierKeys {
  readonly x: number;
  readonly y: number;
  readonly button: number;
  readonly detail: number;
}

/** A mouse press, release or drag. */
export function mouseInput(
  action: 'down' | 'up' | 'move',
  input: PointerInput,
  view: Size,
  page: Size,
): BrowserInputEvent {
  const p = pagePoint(input.x, input.y, view, page);
  return {
    kind: 'mouse',
    action,
    x: p.x,
    y: p.y,
    button: mouseButton(input.button),
    click_count: Math.max(input.detail, action === 'move' ? 0 : 1),
    modifiers: browserModifiers(input),
  };
}

/** A hover: no button. */
export function hoverInput(input: PointerInput, view: Size, page: Size): BrowserInputEvent {
  const p = pagePoint(input.x, input.y, view, page);
  return {
    kind: 'mouse',
    action: 'move',
    x: p.x,
    y: p.y,
    button: 'none',
    click_count: 0,
    modifiers: browserModifiers(input),
  };
}

/** Hover only needs to keep up with the eye; over the mesh every line costs (Swift: 30 a second). */
export const HOVER_INTERVAL_MS = 1000 / 30;

export interface WheelInput extends ModifierKeys {
  readonly x: number;
  readonly y: number;
  readonly deltaX: number;
  readonly deltaY: number;
  /** `WheelEvent.deltaMode`: 0 pixels, 1 lines, 2 pages. */
  readonly deltaMode: number;
}

/** Pixels a wheel line scrolls (the Mac's factor for a non-precise wheel). */
export const WHEEL_LINE_PX = 40;

/**
 * A wheel turn. DOM deltas are positive scrolling down, which is what the daemon's `dx`/`dy`
 * mean, so they keep their sign (the Mac negates AppKit's opposite convention).
 */
export function wheelInput(input: WheelInput, view: Size, page: Size): BrowserInputEvent {
  const p = pagePoint(input.x, input.y, view, page);
  const factor =
    input.deltaMode === 1 ? WHEEL_LINE_PX : input.deltaMode === 2 ? Math.max(view.height, 1) : 1;
  return {
    kind: 'wheel',
    x: p.x,
    y: p.y,
    dx: input.deltaX * factor,
    dy: input.deltaY * factor,
    modifiers: browserModifiers(input),
  };
}

export interface KeyInput extends ModifierKeys {
  readonly key: string;
  readonly code: string;
}

/** What a key press in the pane means. */
export type KeyAction =
  | { readonly kind: 'send'; readonly event: BrowserInputEvent }
  /** Ctrl+V: paste the clipboard as typed text. */
  | { readonly kind: 'paste' }
  /** Ctrl+C: copy the page's selection. */
  | { readonly kind: 'copy' }
  /** Not the page's (a lone modifier, or a key the app keeps). */
  | { readonly kind: 'ignore' };

const MODIFIER_KEYS = new Set(['Alt', 'AltGraph', 'Control', 'Meta', 'Shift', 'CapsLock', 'OS']);

/**
 * A DOM key event as page input (Swift `BrowserCanvasNSView.key`). Text is typed only by a plain
 * (or shifted) press of a printable key; chords are shortcuts. AltGr arrives as Ctrl+Alt with a
 * printable key, and types its character.
 */
export function keyInput(input: KeyInput, down: boolean): KeyAction {
  if (MODIFIER_KEYS.has(input.key) || input.key === 'Unidentified' || input.key === '') {
    return { kind: 'ignore' };
  }
  const chord = input.ctrlKey && !input.altKey;
  if (down && chord && !input.metaKey) {
    const lower = input.key.toLowerCase();
    if (lower === 'v') return { kind: 'paste' };
    if (lower === 'c' && !input.shiftKey) return { kind: 'copy' };
  }
  // One character (a key name such as `ArrowLeft` is longer).
  const printable = /^.$/u.test(input.key);
  const altGr = input.ctrlKey && input.altKey;
  const typing = printable && (!input.ctrlKey || altGr) && !input.metaKey;
  let text: string | null = null;
  if (down) {
    if (input.key === 'Enter') text = '\r';
    else if (typing) text = input.key;
  }
  return {
    kind: 'send',
    event: {
      kind: 'key',
      action: down ? 'down' : 'up',
      key: input.key,
      code: input.code === '' ? null : input.code,
      text,
      modifiers: browserModifiers(input),
    },
  };
}

/** The viewport a pane asks for: its size in whole CSS pixels and its pixel density. */
export function viewportOf(
  width: number,
  height: number,
  devicePixelRatio: number,
): { width: number; height: number; scale: number } | null {
  const w = Math.round(width);
  const h = Math.round(height);
  if (w < 1 || h < 1) return null;
  return { width: w, height: h, scale: devicePixelRatio > 0 ? devicePixelRatio : 1 };
}

// MARK: - Terminal links

/**
 * Swift `BrowserLinks.handler`: a terminal's link handler. `http://localhost:3000` printed by an
 * agent on another machine means that machine, so its loopback links open in a browser pane of
 * the agent's project (whose browser runs there); every other link, and a local agent's, opens
 * in the system browser (`fallback`). `openInPane` returns false when it could not.
 */
export function terminalLinkHandler(
  isRemote: () => boolean,
  openInPane: (url: string) => boolean,
  fallback: (url: string) => void,
): (url: string) => void {
  return (url) => {
    if (isRemote() && isLoopbackUrl(url) && openInPane(url)) return;
    fallback(url);
  };
}
