import { act } from '@testing-library/react';
import { vi } from 'vitest';

/**
 * Stands in for what a browser says is in view (jsdom lays nothing out), and for the window in
 * front. Undone by `vi.unstubAllGlobals` and `vi.restoreAllMocks`.
 */
export function stubSight() {
  const watchers = new Set<{ targets: Element[]; tell: IntersectionObserverCallback }>();
  vi.stubGlobal(
    'IntersectionObserver',
    class {
      private readonly watcher;
      constructor(tell: IntersectionObserverCallback) {
        this.watcher = { targets: [] as Element[], tell };
        watchers.add(this.watcher);
      }
      observe(target: Element) {
        this.watcher.targets.push(target);
      }
      disconnect() {
        watchers.delete(this.watcher);
      }
    },
  );
  const front = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  const watching = (selector: string) =>
    [...watchers].flatMap(({ targets, tell }) =>
      targets.filter((target) => target.matches(selector)).map((target) => ({ target, tell })),
    );
  return {
    has: (selector: string) => watching(selector).length > 0,
    /** `share`: how much of it. */
    shows(selector: string, isIntersecting: boolean, share = isIntersecting ? 1 : 0) {
      act(() => {
        for (const { target, tell } of watching(selector)) {
          const entry = { target, isIntersecting, intersectionRatio: share };
          tell([entry as IntersectionObserverEntry], undefined as never);
        }
      });
    },
    inFront(is: boolean) {
      front.mockReturnValue(is);
      act(() => {
        window.dispatchEvent(new Event(is ? 'focus' : 'blur'));
      });
    },
  };
}
