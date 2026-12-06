// The quiet scrollbar controller (design: docs/design/mockups/quiet-scrollbars, WIN-8.16).
//
// WebView2's default bar — a 17 px gutter with arrow buttons, always on — is replaced by an
// overlay capsule that follows the model macOS and Windows 11 share: nothing at rest, a 6 px
// capsule while scrolling, an 11 px thumb while the pointer is in the trailing strip or drags it.
// The capsule is drawn by this controller; the native bar is hidden with `scrollbar-width: none`
// (`quietScrollbar.css` adds the `pp-qs-scroller` class for it at attach time), as the pane tab
// strip and the command palette already did.
//
// The canvas's twelve rules, as implemented here:
// - R1 nothing at rest: the layer starts at opacity 0 with no pointer events.
// - R2 show on intent: wheel and trackpad input, the keyboard's scrolling keys, a strip drag or
//   page click, and jumps (a scroll that starts away from the end) reveal the capsule.
// - R3 stay silent while work streams: a scroll that only follows growth at the end — the
//   stick-to-bottom an agent transcript does — is not input and reveals nothing.
// - R4 leave on time: 0.9 s after the last input, or as soon as the pointer leaves the strip; a
//   drag holds the thumb until release.
// - R5 tone follows the surface: tokens.css; a scroller over the always-dark terminal attaches
//   with `tone: 'invert'`.
// - R6 keep the strip clear: the 16 px zone is the only overlay; views keep controls and sticky
//   headers out of it (CSS).
// - R8 one list, one bar: the pane tab strip and the command palette keep their hidden bars and
//   are never attached.
// - R9 no track: the thumb alone; a both-axes scroller keeps the corner empty.
// - R12 keyboard users see position: while focus is inside the scroller the capsule stays on in
//   the persistent tone.
//
// Mounting: `attachQuietScroll(scroller, options)` drives the scroller's own `<QuietScrollLayer>`
// (a zero-height sticky element rendered as its first child, so the layer rides the scrollport and
// no view needs a positioning wrapper), or takes `host` to place an absolutely positioned layer
// over the scroller — for the scrollers that must not gain children (xterm's `.xterm`,
// CodeMirror's `.cm-editor`). React exposes both as `QuietScrollLayer` and `QuietScroll`.

export type QuietScrollAxis = 'y' | 'x' | 'both';

export interface QuietScrollOptions {
  /** Which axes the scroller scrolls. Default `'y'`. */
  axis?: QuietScrollAxis;
  /**
   * `'invert'` shows the light capsule on a dark surface under a light theme (the terminal).
   * Default `'auto'`: the tone comes from the theme around the scroller.
   */
  tone?: 'auto' | 'invert';
}

type Side = 'y' | 'x';

const AXES: readonly Side[] = ['y', 'x'];
const DELAY_MS = 900;
const INPUT_WINDOW_MS = 250;
const INSET_PX = 3;
const MIN_THUMB_PX = 32;
/** The strip that answers the pointer, per axis (R6 keeps content out of it). */
const REACH_PX: Record<Side, number> = { y: 16, x: 10 };
const SCROLL_KEYS = new Set([
  'ArrowUp',
  'ArrowDown',
  'ArrowLeft',
  'ArrowRight',
  'PageUp',
  'PageDown',
  'Home',
  'End',
  ' ',
]);

interface AxisState {
  on: boolean;
  length: number;
  at: number;
  prevPos: number;
  prevContent: number;
  prevPinned: boolean;
}

interface Mount {
  scroller: HTMLElement;
  layer: HTMLElement;
  host: HTMLElement;
  axis: QuietScrollAxis;
  zones: Partial<Record<Side, HTMLElement>>;
  thumbs: Partial<Record<Side, HTMLElement>>;
  state: Partial<Record<Side, AxisState>>;
  live: boolean;
  hover: Side | null;
  drag: { axis: Side; offset: number } | null;
  focus: boolean;
  lastInput: number;
  timer: number;
  frame: number;
  observer: ResizeObserver | null;
  mutations: MutationObserver;
  observed: readonly Element[];
  detached: boolean;
}

const attached = new WeakSet<HTMLElement>();

function zonesMarkup(axis: QuietScrollAxis): string {
  return AXES.filter((side) => axis === 'both' || axis === side)
    .map((side) => `<div class="pp-qs-zone pp-qs-zone-${side}"><i class="pp-qs-thumb"></i></div>`)
    .join('');
}

function buildLayer(axis: QuietScrollAxis, invert: boolean): HTMLElement {
  const layer = document.createElement('div');
  layer.className = invert ? 'pp-qs-layer pp-qs-invert' : 'pp-qs-layer';
  layer.setAttribute('aria-hidden', 'true');
  layer.innerHTML = zonesMarkup(axis);
  return layer;
}

function geometry(
  scroller: HTMLElement,
  side: Side,
): { client: number; content: number; pos: number } {
  return side === 'y'
    ? { client: scroller.clientHeight, content: scroller.scrollHeight, pos: scroller.scrollTop }
    : { client: scroller.clientWidth, content: scroller.scrollWidth, pos: scroller.scrollLeft };
}

function measure(mount: Mount): void {
  if (mount.detached) return;
  let any = false;
  for (const side of AXES) {
    if (mount.axis !== 'both' && mount.axis !== side) continue;
    const zone = mount.zones[side];
    const thumb = mount.thumbs[side];
    if (zone === undefined || thumb === undefined) continue;
    const { client, content, pos } = geometry(mount.scroller, side);
    const max = content - client;
    if (max <= 0) {
      // The axis stopped overflowing: hide its zone, or a live layer keeps eating clicks in a
      // strip nothing scrolls in.
      zone.style.display = 'none';
      mount.state[side] = {
        on: false,
        length: 0,
        at: 0,
        prevPos: pos,
        prevContent: content,
        prevPinned: false,
      };
      continue;
    }
    any = true;
    zone.style.display = '';
    const track = client - INSET_PX * 2;
    const length = Math.max(MIN_THUMB_PX, (track * client) / content);
    const at = INSET_PX + (track - length) * (pos / max);
    const prev = mount.state[side];
    // The scroll history below is onScroll's bookkeeping: rewriting it on every measure would
    // reclassify a pending bottom-follow scroll as fresh input and reveal the capsule with no
    // input. Seed it only when the axis turns on.
    const history =
      prev !== undefined && prev.on
        ? { prevPos: prev.prevPos, prevContent: prev.prevContent, prevPinned: prev.prevPinned }
        : { prevPos: pos, prevContent: content, prevPinned: pos >= max - 1 };
    mount.state[side] = {
      on: true,
      length,
      at,
      ...history,
    };
    zone.style[side === 'y' ? 'height' : 'width'] = `${String(client)}px`;
    if (side === 'x') {
      zone.style.transform = `translateY(${String(mount.scroller.clientHeight - zone.offsetHeight)}px)`;
    }
    thumb.style[side === 'y' ? 'height' : 'width'] = `${length.toFixed(2)}px`;
    thumb.style.transform =
      side === 'y' ? `translateY(${at.toFixed(2)}px)` : `translateX(${at.toFixed(2)}px)`;
  }
  if (mount.layer.dataset.scrollable !== String(any)) {
    mount.layer.dataset.scrollable = String(any);
    if (!any) {
      mount.live = false;
      mount.hover = null;
      mount.layer.classList.remove('is-live', 'is-hover');
    } else if (mount.focus) {
      // R12: a focused scroller that gains overflow shows the capsule at once, not after the next
      // input.
      mount.live = true;
      mount.layer.classList.add('is-live');
    }
  }
  // In sticky mode the layer rides the scroller's content, so horizontal scrolling would carry it
  // (and the viewport-based thumb math with it) out of view; undo the content offset. In overlay
  // mode the layer sits outside the scroll flow already.
  if (mount.host === mount.scroller && mount.axis !== 'y') {
    mount.layer.style.transform = `translateX(${String(mount.scroller.scrollLeft)}px)`;
  }
}

function schedule(mount: Mount): void {
  if (mount.frame) return;
  mount.frame = requestAnimationFrame(() => {
    mount.frame = 0;
    measure(mount);
  });
}

function reveal(mount: Mount): void {
  if (mount.detached || mount.layer.dataset.scrollable === 'false') return;
  clearTimeout(mount.timer);
  mount.live = true;
  mount.layer.classList.add('is-live');
}

function release(mount: Mount): void {
  if (mount.hover !== null || mount.drag !== null || mount.focus) return;
  mount.live = false;
  mount.layer.classList.remove('is-live');
}

function arm(mount: Mount): void {
  clearTimeout(mount.timer);
  mount.timer = window.setTimeout(() => {
    release(mount);
  }, DELAY_MS);
}

/** R2 + R3: input reveals; the only silent scroll is growth followed at the end. */
function onScroll(mount: Mount): void {
  const freshInput = performance.now() - mount.lastInput < INPUT_WINDOW_MS;
  let streamedOnly = !freshInput;
  for (const side of AXES) {
    const state = mount.state[side];
    if (!state?.on) continue;
    const { client, content, pos } = geometry(mount.scroller, side);
    const max = content - client;
    const pinned = pos >= max - 1;
    const grew = content > state.prevContent && pos > state.prevPos && state.prevPinned;
    if (freshInput || !grew || !(pos > state.prevPos) || !pinned) streamedOnly = false;
    state.prevPos = pos;
    state.prevContent = content;
    state.prevPinned = pinned;
  }
  if (streamedOnly) {
    schedule(mount);
    return;
  }
  reveal(mount);
  arm(mount);
  schedule(mount);
}

function localPoint(
  mount: Mount,
  event: { clientX: number; clientY: number },
): { x: number; y: number } {
  const rect = mount.scroller.getBoundingClientRect();
  return {
    x: ((event.clientX - rect.left) / rect.width) * mount.scroller.clientWidth,
    y: ((event.clientY - rect.top) / rect.height) * mount.scroller.clientHeight,
  };
}

function stripAt(mount: Mount, point: { x: number; y: number }): Side | null {
  if (mount.state.y?.on && point.x >= mount.scroller.clientWidth - REACH_PX.y) return 'y';
  if (mount.state.x?.on && point.y >= mount.scroller.clientHeight - REACH_PX.x) return 'x';
  return null;
}

function dragTo(mount: Mount, event: PointerEvent): void {
  const drag = mount.drag;
  if (!drag) return;
  const state = mount.state[drag.axis];
  if (!state) return;
  const point = localPoint(mount, event);
  const along = drag.axis === 'y' ? point.y : point.x;
  const { client, content } = geometry(mount.scroller, drag.axis);
  const track = client - INSET_PX * 2;
  const pos =
    ((along - drag.offset - INSET_PX) / Math.max(1, track - state.length)) * (content - client);
  if (drag.axis === 'y') mount.scroller.scrollTop = pos;
  else mount.scroller.scrollLeft = pos;
}

/** The single attachment: listeners, observers, geometry. Returns the detach function. */
function mount(
  scroller: HTMLElement,
  layer: HTMLElement,
  host: HTMLElement,
  options: QuietScrollOptions,
): () => void {
  if (attached.has(scroller)) throw new Error('QuietScroll: the scroller is already attached');
  attached.add(scroller);
  const axis = options.axis ?? 'y';
  const state: Mount = {
    scroller,
    layer,
    host,
    axis,
    zones: {},
    thumbs: {},
    state: {},
    live: false,
    hover: null,
    drag: null,
    focus: false,
    lastInput: 0,
    timer: 0,
    frame: 0,
    // jsdom has no ResizeObserver; scroll and mutation events drive the geometry there.
    observer:
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => {
            schedule(state);
          }),
    mutations: new MutationObserver((records) => {
      onMutate(records);
    }),
    observed: [],
    detached: false,
  };
  if (options.tone === 'invert') layer.classList.add('pp-qs-invert');
  for (const zone of layer.querySelectorAll<HTMLElement>('.pp-qs-zone')) {
    const side: Side = zone.classList.contains('pp-qs-zone-y') ? 'y' : 'x';
    state.zones[side] = zone;
    const thumb = zone.querySelector<HTMLElement>('.pp-qs-thumb');
    if (thumb) state.thumbs[side] = thumb;
  }
  scroller.classList.add('pp-qs-scroller');

  const markInput = () => {
    state.lastInput = performance.now();
    reveal(state);
    arm(state);
  };
  const onWheel = markInput;
  const onKeyDown = (event: KeyboardEvent) => {
    if (!SCROLL_KEYS.has(event.key)) return;
    const target = event.target;
    if (
      target instanceof HTMLElement &&
      (target.isContentEditable || target.tagName === 'TEXTAREA' || target.tagName === 'INPUT')
    ) {
      return; // typing, not scrolling; focus keeps the capsule on (R12)
    }
    markInput();
  };
  const onPointerMove = (event: PointerEvent) => {
    if (state.drag) {
      dragTo(state, event);
      return;
    }
    const strip = stripAt(state, localPoint(state, event));
    if (strip === state.hover) return;
    state.hover = strip;
    state.layer.classList.toggle('is-hover', strip !== null);
    if (strip) markInput();
    else arm(state);
  };
  const onPointerLeave = () => {
    if (state.drag) return;
    state.hover = null;
    state.layer.classList.remove('is-hover');
    arm(state);
  };
  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0 || !state.live) return;
    const point = localPoint(state, event);
    const strip = stripAt(state, point);
    if (!strip) return;
    event.preventDefault();
    const side = strip;
    const along = side === 'y' ? point.y : point.x;
    const thumb = state.thumbs[side];
    const at = state.state[side]?.at ?? 0;
    const length = state.state[side]?.length ?? 0;
    if (thumb && along >= at && along <= at + length) {
      state.drag = { axis: side, offset: along - at };
      state.layer.classList.add('is-drag');
      document.body.classList.add('pp-qs-dragging');
      clearTimeout(state.timer);
      try {
        scroller.setPointerCapture(event.pointerId);
      } catch {
        // jsdom and disabled pointers have no capture; the drag still works while held.
      }
    } else {
      const before = along < at;
      if (side === 'y') scroller.scrollTop += (before ? -1 : 1) * scroller.clientHeight * 0.9;
      else scroller.scrollLeft += (before ? -1 : 1) * scroller.clientWidth * 0.9;
      markInput();
    }
  };
  const onPointerEnd = (event: PointerEvent) => {
    if (!state.drag) return;
    state.drag = null;
    state.layer.classList.remove('is-drag');
    document.body.classList.remove('pp-qs-dragging');
    try {
      scroller.releasePointerCapture(event.pointerId);
    } catch {
      // The capture was already gone (the pointer left the window mid-drag).
    }
    arm(state);
  };
  const onFocusIn = () => {
    state.focus = true;
    state.layer.classList.add('is-focus');
    reveal(state);
  };

  const onFocusOut = (event: FocusEvent) => {
    if (event.relatedTarget instanceof Node && host.contains(event.relatedTarget)) return;
    state.focus = false;
    state.layer.classList.remove('is-focus');
    arm(state);
  };
  let onMutate: (records: MutationRecord[]) => void = () => {
    schedule(state);
  };
  const onScrollEvent = () => {
    onScroll(state);
  };
  host.addEventListener('wheel', onWheel, { passive: true, capture: true });
  host.addEventListener('keydown', onKeyDown, true);
  host.addEventListener('pointermove', onPointerMove);
  host.addEventListener('pointerleave', onPointerLeave);
  host.addEventListener('pointerdown', onPointerDown);
  host.addEventListener('pointerup', onPointerEnd);
  host.addEventListener('pointercancel', onPointerEnd);
  host.addEventListener('focusin', onFocusIn);
  host.addEventListener('focusout', onFocusOut);
  scroller.addEventListener('scroll', onScrollEvent, { passive: true });

  state.observer?.observe(scroller);
  // Every element child can carry the scroll height (in sticky mode the first child is the
  // zero-height carrier, which never resizes with the content), so observe them all and rebind
  // when the child list changes. Style writes and image loads can also change the scroll range
  // without a child-list mutation.
  const observeContent = () => {
    const content: readonly Element[] = Array.from(scroller.children);
    if (
      content.length === state.observed.length &&
      content.every((element, index) => element === state.observed[index])
    ) {
      return;
    }
    for (const element of state.observed) state.observer?.unobserve(element);
    state.observed = content;
    for (const element of content) state.observer?.observe(element);
  };
  observeContent();
  // Style writes made by this controller (the layer's own geometry) must not measure themselves.
  const ownWrite = (target: Node) =>
    target instanceof Element && (target === state.layer || state.layer.contains(target));
  onMutate = (records) => {
    if (records.every((record) => ownWrite(record.target))) return;
    observeContent();
    schedule(state);
  };
  state.mutations.observe(scroller, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
    attributeFilter: ['style'],
  });
  const onContentLoad = () => {
    schedule(state);
  };
  // A load does not bubble, but capture still reaches it: an image whose size was not declared
  // changes the layout when it loads, with no DOM mutation at all.
  scroller.addEventListener('load', onContentLoad, true);
  schedule(state);

  return () => {
    state.detached = true;
    clearTimeout(state.timer);
    if (state.frame) cancelAnimationFrame(state.frame);
    state.observer?.disconnect();
    state.mutations.disconnect();
    scroller.removeEventListener('load', onContentLoad, true);
    host.removeEventListener('wheel', onWheel, { capture: true });
    host.removeEventListener('keydown', onKeyDown, true);
    host.removeEventListener('pointermove', onPointerMove);
    host.removeEventListener('pointerleave', onPointerLeave);
    host.removeEventListener('pointerdown', onPointerDown);
    host.removeEventListener('pointerup', onPointerEnd);
    host.removeEventListener('pointercancel', onPointerEnd);
    host.removeEventListener('focusin', onFocusIn);
    host.removeEventListener('focusout', onFocusOut);
    scroller.removeEventListener('scroll', onScrollEvent);
    scroller.classList.remove('pp-qs-scroller');
    document.body.classList.remove('pp-qs-dragging');
    attached.delete(scroller);
  };
}

/**
 * Drive `scroller`'s own `<QuietScrollLayer>` (sticky mode), or place the layer over it inside
 * `host` (overlay mode, for scrollers that must not gain children). Returns the detach function.
 */
export function attachQuietScroll(
  scroller: HTMLElement,
  options: QuietScrollOptions & { host?: HTMLElement } = {},
): () => void {
  const axis = options.axis ?? 'y';
  let layer: HTMLElement | null;
  let host: HTMLElement;
  let created = false;
  if (options.host) {
    host = options.host;
    layer = host.querySelector<HTMLElement>(':scope > .pp-qs-layer');
    if (!layer) {
      layer = buildLayer(axis, options.tone === 'invert');
      host.appendChild(layer);
      created = true;
    }
  } else {
    host = scroller;
    layer =
      scroller.querySelector<HTMLElement>(':scope > .pp-qs-layer') ??
      scroller.querySelector<HTMLElement>(':scope > .pp-qs-sticky > .pp-qs-layer');
  }
  if (!layer) throw new Error('QuietScroll: no .pp-qs-layer to drive');
  const detach = mount(scroller, layer, host, options);
  if (created) {
    return () => {
      detach();
      layer.remove();
    };
  }
  return detach;
}
