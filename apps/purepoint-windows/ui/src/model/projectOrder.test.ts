import { describe, expect, it } from 'vitest';
import { movingProject, sortedByProjectOrder } from './projectOrder.ts';

// The local projects follow the order the daemon reports its roots in.
// (Port of ProjectOrderTests.swift.)
describe('ProjectOrderTests', () => {
  const moved = (root: string, index: number, roots: readonly string[]) =>
    movingProject(root, index, roots, (r) => r);

  it('givenAMoveShouldPlaceTheProjectAtTheIndex', () => {
    expect(moved('/c', 0, ['/a', '/b', '/c'])).toEqual(['/c', '/a', '/b']);
    expect(moved('/a', 1, ['/a', '/b', '/c'])).toEqual(['/b', '/a', '/c']);
    expect(moved('/a', 99, ['/a', '/b', '/c'])).toEqual(['/b', '/c', '/a']);
  });

  it('givenAMoveThatChangesNothingShouldReturnNil', () => {
    expect(moved('/a', 0, ['/a', '/b'])).toBeNull();
    expect(moved('/a', -1, ['/a', '/b'])).toBeNull();
    expect(moved('/missing', 0, ['/a', '/b'])).toBeNull();
  });

  it('givenTheDaemonOrderShouldSortListedProjectsFirstAndKeepTheRest', () => {
    const sorted = sortedByProjectOrder(['/a', '/x', '/b', '/y'], ['/b', '/gone', '/a'], (r) => r);
    expect(sorted).toEqual(['/b', '/a', '/x', '/y']);
  });
});
