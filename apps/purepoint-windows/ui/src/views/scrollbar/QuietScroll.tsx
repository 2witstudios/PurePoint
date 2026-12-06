// React surface for the quiet scrollbar controller (WIN-8.16). Two ways to attach, per the
// design canvas:
//
// - `<QuietScrollLayer axis />` rendered as a scroller's first child: the layer is a zero-height
//   sticky element that rides the scrollport, so views need no positioning wrapper and no ref.
//   This is the default for the app's own scrollers.
// - `<QuietScroll axis className>…scroller…</QuietScroll>`: a positioning wrapper around the
//   scroller, for the scrollers where a first child would shift flex/grid gap layout (the sheet
//   forms, Settings, the schedule grids). The wrapper takes the layout role the parent expects
//   (a `*-host` class beside the scroller's own rule); the scroller keeps its class and CSS.
//
// xterm and CodeMirror attach with `attachQuietScroll(scroller, { host })` instead: their scrollers
// must not gain children, so the layer is placed over them inside `.xterm` / `.cm-editor`.
import { useEffect, useRef, type ReactNode } from 'react';
import { attachQuietScroll, type QuietScrollAxis } from './quietScrollbar.ts';
import './quietScrollbar.css';

function zones(axis: QuietScrollAxis): readonly ('y' | 'x')[] {
  return axis === 'both' ? ['y', 'x'] : [axis];
}

function LayerMarkup({ axis = 'y', invert = false }: { axis?: QuietScrollAxis; invert?: boolean }) {
  return (
    <div className={invert ? 'pp-qs-layer pp-qs-invert' : 'pp-qs-layer'} data-scrollable="false">
      {zones(axis).map((side) => (
        <div key={side} className={`pp-qs-zone pp-qs-zone-${side}`}>
          <i className="pp-qs-thumb" />
        </div>
      ))}
    </div>
  );
}

export interface QuietScrollLayerProps {
  /** Which axes the scroller scrolls. Default `'y'`. */
  axis?: QuietScrollAxis;
  /** The light capsule for a dark surface under a light theme (the terminal). */
  invert?: boolean;
  /** The element to render: `span` fits everywhere except lists, which take `li`. */
  as?: 'span' | 'div' | 'li';
}

/**
 * The zero-height sticky carrier of the capsule; render as the scroller's first child. It attaches
 * itself to its parent (the scroller) on mount.
 */
export function QuietScrollLayer({
  axis = 'y',
  invert = false,
  as = 'span',
}: QuietScrollLayerProps) {
  const ref = useRef<HTMLElement | null>(null);
  useEffect(() => {
    const sticky = ref.current;
    const scroller = sticky?.parentElement;
    if (!sticky || !(scroller instanceof HTMLElement)) return undefined;
    return attachQuietScroll(scroller, { axis, tone: invert ? 'invert' : 'auto' });
  }, [axis, invert]);
  const Tag = as;
  return (
    <Tag
      className="pp-qs-sticky"
      aria-hidden="true"
      ref={(element: HTMLElement | null) => {
        ref.current = element;
      }}
    >
      <LayerMarkup axis={axis} invert={invert} />
    </Tag>
  );
}

export interface QuietScrollProps {
  axis?: QuietScrollAxis;
  invert?: boolean;
  /** The layout role the parent expects from the scroller (a `*-host` rule in the view's CSS). */
  className?: string;
  /** Exactly one element child: the scroller. */
  children: ReactNode;
}

/** A positioning wrapper for scrollers that cannot carry a sticky first child. */
export function QuietScroll({ axis = 'y', invert = false, className, children }: QuietScrollProps) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const host = ref.current;
    if (!host) return undefined;
    let detach: (() => void) | null = null;
    let scroller: Element | null = null;
    const attach = () => {
      const next = host.firstElementChild;
      if (next === scroller) return;
      detach?.();
      detach = null;
      scroller = next;
      if (scroller instanceof HTMLElement) {
        detach = attachQuietScroll(scroller, { axis, tone: invert ? 'invert' : 'auto', host });
      }
    };
    attach();
    // Views keep this wrapper mounted while swapping the scroller inside it (a keyed detail pane,
    // a re-created grid); follow the scroller node so the replacement gets its class and listener.
    const observer = new MutationObserver(attach);
    observer.observe(host, { childList: true });
    return () => {
      observer.disconnect();
      detach?.();
    };
  }, [axis, invert]);
  return (
    <div ref={ref} className={className ? `pp-qs ${className}` : 'pp-qs'}>
      {children}
      <LayerMarkup axis={axis} invert={invert} />
    </div>
  );
}
