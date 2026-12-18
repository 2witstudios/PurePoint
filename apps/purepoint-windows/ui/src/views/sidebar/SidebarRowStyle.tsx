// Port of SidebarRowStyle.swift and the glyph slot in SidebarOutlineViewController+MacCells.swift.
import { useEffect, useRef, useState } from 'react';
import { type SidebarGlyph } from '../../model/sidebarOutline.ts';
import { Icon } from '../../theme/Icon.tsx';
import type { SfSymbolName } from '../../theme/icons.ts';

const symbols: Record<Exclude<SidebarGlyph, 'working'>, readonly [SfSymbolName, number]> = {
  computer: ['desktopcomputer', 12],
  project: ['folder', 12],
  worktree: ['arrow.triangle.branch', 12],
  attention: ['circle.fill', 9],
  error: ['xmark', 9],
  finished: ['checkmark', 9],
  idle: ['circle', 10],
  suspended: ['pause.fill', 9],
  stopped: ['square', 10],
  running: ['circle.fill', 7],
  unresolved: ['ellipsis', 9],
  document: ['doc', 12],
};

export function useSidebarMotion(): boolean {
  const [enabled, setEnabled] = useState(false);
  useEffect(() => {
    const { matchMedia } = window as { matchMedia?: Window['matchMedia'] };
    const motion = matchMedia?.call(window, '(prefers-reduced-motion: reduce)');
    const update = () => {
      setEnabled(!document.hidden && !motion?.matches);
    };
    update();
    motion?.addEventListener('change', update);
    document.addEventListener('visibilitychange', update);
    return () => {
      motion?.removeEventListener('change', update);
      document.removeEventListener('visibilitychange', update);
    };
  }, []);
  return enabled;
}

function SidebarWorkingArc({ animate }: { animate: boolean }) {
  const arc = useRef<SVGSVGElement>(null);
  useEffect(() => {
    if (!animate) return;
    const element = arc.current as { animate?: SVGSVGElement['animate'] } | null;
    const animation = element?.animate?.(
      [{ transform: 'rotate(0turn)' }, { transform: 'rotate(1turn)' }],
      { duration: 1100, iterations: Infinity },
    );
    if (animation === undefined) return;
    // All visible arcs use the document timeline's origin, including rows brought into view later.
    animation.startTime = 0;
    return () => {
      animation.cancel();
    };
  }, [animate]);
  return (
    <svg ref={arc} aria-hidden="true" width="12" height="12" viewBox="0 0 12 12">
      <circle
        cx="6"
        cy="6"
        r="4.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        pathLength="100"
        strokeDasharray="75 25"
      />
    </svg>
  );
}

export function SidebarGlyphView({
  glyph,
  animate,
  hue,
}: {
  glyph: SidebarGlyph;
  animate: boolean;
  /** A computer row's color (`CheckoutLocation.hue`). */
  hue?: number | undefined;
}) {
  return (
    <span className="sidebar-row-glyph" data-glyph={glyph} data-hue={hue} aria-hidden="true">
      {glyph === 'working' ? (
        <SidebarWorkingArc animate={animate} />
      ) : (
        <Icon name={symbols[glyph][0]} size={symbols[glyph][1]} />
      )}
    </span>
  );
}
