// Controller tests for the quiet scrollbar (WIN-8.16). jsdom has no layout, so each test gives its
// scroller a size and drives scroll, pointer, wheel and focus events directly; the assertions are
// the design canvas's rules (R1 nothing at rest, R2 show on intent, R3 stay silent while work
// streams, R4 leave on time, R9 no track, R12 keyboard focus).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { attachQuietScroll, type QuietScrollAxis } from './quietScrollbar.ts';
import { QuietScroll, QuietScrollLayer } from './QuietScroll.tsx';
import { render, cleanup } from '@testing-library/react';

interface Sizes {
  client: number;
  scroll: number;
}

const sized = (sizes: Partial<Record<'y' | 'x', Sizes>>): HTMLElement => {
  const element = document.createElement('div');
  const rect = document.createElement('div');
  rect.appendChild(element);
  document.body.appendChild(rect);
  for (const side of ['y', 'x'] as const) {
    const s = sizes[side];
    if (!s) continue;
    let pos = 0;
    const vertical = side === 'y';
    Object.defineProperty(element, vertical ? 'clientHeight' : 'clientWidth', {
      configurable: true,
      get: () => s.client,
    });
    Object.defineProperty(element, vertical ? 'scrollHeight' : 'scrollWidth', {
      configurable: true,
      get: () => s.scroll,
    });
    Object.defineProperty(element, vertical ? 'scrollTop' : 'scrollLeft', {
      configurable: true,
      get: () => pos,
      set: (value: number) => {
        const max = element[vertical ? 'scrollHeight' : 'scrollWidth'] - s.client;
        pos = Math.max(0, Math.min(max, value));
        element.dispatchEvent(new Event('scroll'));
      },
    });
  }
  element.getBoundingClientRect = () =>
    new DOMRect(0, 0, sizes.x?.client ?? sizes.y?.client ?? 0, sizes.y?.client ?? 0);
  return element;
};

const withLayer = (axis: QuietScrollAxis = 'y'): HTMLElement => {
  const scroller = sized({ y: { client: 100, scroll: 400 } });
  scroller.innerHTML = `
    <div class="pp-qs-sticky" aria-hidden="true">
      <div class="pp-qs-layer" aria-hidden="true">
        <div class="pp-qs-zone pp-qs-zone-y"><i class="pp-qs-thumb"></i></div>
      </div>
    </div>
    <div class="rows"></div>`;
  scroller.dataset.axis = axis;
  return scroller;
};

const layer = (scroller: HTMLElement): HTMLElement => {
  const found = scroller.querySelector<HTMLElement>(':scope .pp-qs-layer');
  if (!found) throw new Error('no layer');
  return found;
};

const thumb = (scroller: HTMLElement): HTMLElement => {
  const found = scroller.querySelector<HTMLElement>('.pp-qs-thumb');
  if (!found) throw new Error('no thumb');
  return found;
};

const raf = async () => {
  await new Promise<void>((resolve) => {
    requestAnimationFrame(() => {
      resolve();
    });
  });
};

const pointer = (type: string, x: number, y: number): Event => {
  const event = new Event(type, { bubbles: true });
  Object.assign(event, { clientX: x, clientY: y, button: 0, pointerId: 1 });
  return event;
};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
});

afterEach(() => {
  vi.useRealTimers();
  document.body.textContent = '';
  cleanup();
});

describe('quiet scrollbar controller', () => {
  it('measures the thumb for the scroller and hides the native bar (R1)', async () => {
    const scroller = withLayer();
    const detach = attachQuietScroll(scroller);
    await raf();
    expect(scroller.classList.contains('pp-qs-scroller')).toBe(true);
    expect(layer(scroller).dataset.scrollable).toBe('true');
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
    // 300 px of travel in a 94 px track: the capsule is proportional, at least 32 px.
    expect(thumb(scroller).style.height).toBe('32px');
    expect(thumb(scroller).style.transform).toBe('translateY(3px)');
    expect(scroller.querySelector<HTMLElement>('.pp-qs-zone-y')?.style.height).toBe('100px');
    detach();
  });

  it('shows nothing on a scroller that does not overflow (R1)', async () => {
    const scroller = sized({ y: { client: 100, scroll: 100 } });
    scroller.innerHTML = `<div class="pp-qs-sticky"><div class="pp-qs-layer"><div class="pp-qs-zone pp-qs-zone-y"><i class="pp-qs-thumb"></i></div></div></div>`;
    attachQuietScroll(scroller);
    await raf();
    expect(layer(scroller).dataset.scrollable).toBe('false');
    scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: 40, bubbles: true }));
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
  });

  it('reveals on wheel input and leaves on time (R2, R4)', async () => {
    const scroller = withLayer();
    attachQuietScroll(scroller);
    await raf();
    scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: 40, bubbles: true }));
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    vi.advanceTimersByTime(899);
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    vi.advanceTimersByTime(2);
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
  });

  it('reveals a user-initiated jump and keeps streaming output silent (R2, R3)', async () => {
    const scroller = withLayer();
    attachQuietScroll(scroller);
    await raf();
    // A jump: the view was not pinned to the end, so the capsule shows.
    scroller.scrollTop = 80;
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    vi.advanceTimersByTime(1000);
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
    // Stick to bottom: pinned, content grows, the position follows. No capsule.
    scroller.scrollTop = 300;
    vi.advanceTimersByTime(1000);
    const rows = scroller.querySelector<HTMLElement>('.rows');
    if (!rows) throw new Error('no rows');
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, get: () => 600 });
    scroller.scrollTop = 500;
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
    // And a real scroll afterwards still reveals.
    scroller.scrollTop = 400;
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
  });

  it('grows under the pointer and drags (states)', async () => {
    const scroller = withLayer();
    attachQuietScroll(scroller);
    await raf();
    scroller.dispatchEvent(pointer('pointermove', 92, 50));
    expect(layer(scroller).classList.contains('is-hover')).toBe(true);
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    // Drag from the thumb (at 3 px, 32 long): down, then up.
    scroller.dispatchEvent(pointer('pointerdown', 95, 10));
    expect(layer(scroller).classList.contains('is-drag')).toBe(true);
    scroller.dispatchEvent(pointer('pointermove', 95, 43));
    expect(scroller.scrollTop).toBeCloseTo(159.68, 0);
    scroller.dispatchEvent(pointer('pointerup', 95, 43));
    expect(layer(scroller).classList.contains('is-drag')).toBe(false);
  });

  it('pages when the strip is clicked off the thumb', async () => {
    const scroller = withLayer();
    attachQuietScroll(scroller);
    await raf();
    scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: 10, bubbles: true }));
    scroller.dispatchEvent(pointer('pointerdown', 95, 90));
    expect(scroller.scrollTop).toBe(90);
  });

  it('keeps the capsule on while keyboard focus is inside (R12)', async () => {
    const scroller = withLayer();
    const button = document.createElement('button');
    scroller.appendChild(button);
    attachQuietScroll(scroller);
    await raf();
    button.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    vi.advanceTimersByTime(1200);
    expect(layer(scroller).classList.contains('is-live')).toBe(true);
    button.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
    vi.advanceTimersByTime(1000);
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
  });

  it('does not treat typing as scrolling input (R3)', async () => {
    const scroller = withLayer();
    const input = document.createElement('textarea');
    scroller.appendChild(input);
    attachQuietScroll(scroller);
    await raf();
    input.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
  });

  it('detaches: no listeners, no hidden native bar', async () => {
    const scroller = withLayer();
    const detach = attachQuietScroll(scroller);
    await raf();
    detach();
    expect(scroller.classList.contains('pp-qs-scroller')).toBe(false);
    scroller.dispatchEvent(new WheelEvent('wheel', { deltaY: 40, bubbles: true }));
    expect(layer(scroller).classList.contains('is-live')).toBe(false);
    expect(() => attachQuietScroll(scroller)).not.toThrow();
  });

  it('places the layer over the scroller when a host is given (xterm, CodeMirror)', async () => {
    const scroller = sized({ y: { client: 100, scroll: 400 } });
    const host = document.createElement('div');
    host.appendChild(scroller);
    document.body.appendChild(host);
    const detach = attachQuietScroll(scroller, { host });
    await raf();
    const added = host.querySelector<HTMLElement>(':scope > .pp-qs-layer');
    expect(added).not.toBeNull();
    expect(added?.dataset.scrollable).toBe('true');
    detach();
    expect(host.querySelector(':scope > .pp-qs-layer')).toBeNull();
  });
});

describe('QuietScroll components', () => {
  it('wraps a scroller and attaches to it', () => {
    const { container } = render(
      <QuietScroll axis="y" className="host">
        <div data-testid="scroller" style={{ height: 100 }} />
      </QuietScroll>,
    );
    const scroller = container.querySelector<HTMLElement>('[data-testid="scroller"]');
    expect(scroller?.classList.contains('pp-qs-scroller')).toBe(true);
    expect(container.querySelector('.pp-qs-layer')).not.toBeNull();
  });

  it('renders the sticky layer for the axes and lists', () => {
    const { container, rerender } = render(<QuietScrollLayer axis="both" />);
    expect(container.querySelectorAll('.pp-qs-zone')).toHaveLength(2);
    rerender(<QuietScrollLayer axis="y" as="li" />);
    expect(container.querySelector('li.pp-qs-sticky')).not.toBeNull();
  });

  it('attaches itself to the scroller it is rendered in', () => {
    const { container } = render(
      <div data-testid="scroller">
        <QuietScrollLayer axis="y" />
      </div>,
    );
    const scroller = container.querySelector<HTMLElement>('[data-testid="scroller"]');
    expect(scroller?.classList.contains('pp-qs-scroller')).toBe(true);
  });
});
