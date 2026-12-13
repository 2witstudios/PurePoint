// Port of apps/purepoint-macos/purepoint-macos/Models/ProjectOrder.swift (WIN-6.5).
//
// The order of the local daemon's registered roots, applied to the project states. The sidebar's
// own project order is by project ID and kept on this client (`ProjectGroup.ts`, D-H18); moving a
// project no longer reorders a daemon's roots.

/** `items` with the one rooted at `root` moved to `index`, or null when nothing moves. */
export function movingProject<T>(
  root: string,
  index: number,
  items: readonly T[],
  rootOf: (item: T) => string,
): T[] | null {
  const from = items.findIndex((item) => rootOf(item) === root);
  if (from === -1) return null;
  const next = [...items];
  const [item] = next.splice(from, 1) as [T];
  const to = Math.min(Math.max(index, 0), next.length);
  if (to === from) return null;
  next.splice(to, 0, item);
  return next;
}

/**
 * `items` sorted into the order of `roots`. Items `roots` doesn't list keep their relative order
 * after the ones it does.
 */
export function sortedByProjectOrder<T>(
  items: readonly T[],
  roots: readonly string[],
  rootOf: (item: T) => string,
): T[] {
  const rank = new Map<string, number>();
  roots.forEach((root, index) => {
    if (!rank.has(root)) rank.set(root, index);
  });
  return items
    .map((element, offset) => ({ element, offset }))
    .sort((left, right) => {
      const l = rank.get(rootOf(left.element)) ?? Number.MAX_SAFE_INTEGER;
      const r = rank.get(rootOf(right.element)) ?? Number.MAX_SAFE_INTEGER;
      return l !== r ? l - r : left.offset - right.offset;
    })
    .map(({ element }) => element);
}
