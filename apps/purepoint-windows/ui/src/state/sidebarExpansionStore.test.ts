import { describe, expect, it } from 'vitest';
import { MemoryStorage } from '../model/sidebarFixtures.ts';
import {
  SIDEBAR_EXPANSION_STORAGE_KEY,
  createSidebarExpansionStore,
} from './sidebarExpansionStore.ts';

/**
 * Sidebar expansion has to outlive the rows it describes: the tree is rebuilt on every data
 * refresh, so what is closed is recorded outside it. Each test uses its own storage, as the Swift
 * suite uses a private `UserDefaults` suite. (Port of SidebarExpansionStoreTests.swift.)
 */
describe('SidebarExpansionStoreTests', () => {
  it('givenNothingRecordedShouldClaimNoRowsAreClosed', () => {
    const store = createSidebarExpansionStore(new MemoryStorage()).getState();

    expect(store.closedRowKeys.size).toBe(0);
  });

  it('givenARowTheUserClosedShouldStayClosedAcrossALaunch', () => {
    const storage = new MemoryStorage();
    const store = createSidebarExpansionStore(storage).getState();
    store.setExpanded('project:%2Fa', true);
    store.setExpanded('project:%2Fa', false);
    store.setExpanded('project:%2Fb', false);

    const relaunched = createSidebarExpansionStore(storage).getState();
    expect(relaunched.closedRowKeys).toEqual(new Set(['project:%2Fa', 'project:%2Fb']));
  });

  it('givenARowTheUserReopenedShouldNotStayClosed', () => {
    const storage = new MemoryStorage();
    const store = createSidebarExpansionStore(storage);
    store.getState().setExpanded('project:%2Fa', false);
    store.getState().setExpanded('project:%2Fa', true);

    expect(store.getState().closedRowKeys.size).toBe(0);
    const relaunched = createSidebarExpansionStore(storage).getState();
    expect(relaunched.closedRowKeys.size).toBe(0);
  });

  it('givenARowThatNoLongerExistsShouldDropItWhenTheTreeIsRecorded', () => {
    const storage = new MemoryStorage();
    const store = createSidebarExpansionStore(storage);
    store.getState().record(new Set(['project:%2Fgone', 'project:%2Fkept']));

    // The tree as it stands now: only the kept row still exists.
    store.getState().record(new Set(['project:%2Fkept']));

    expect(store.getState().closedRowKeys).toEqual(new Set(['project:%2Fkept']));
    const relaunched = createSidebarExpansionStore(storage).getState();
    expect(relaunched.closedRowKeys).toEqual(new Set(['project:%2Fkept']));
  });

  it('givenTheSameRowsRecordedAgainShouldNotRewriteThem', () => {
    const storage = new MemoryStorage();
    const store = createSidebarExpansionStore(storage);
    store.getState().record(new Set(['project:%2Fa']));
    const writes = storage.writes;

    store.getState().record(new Set(['project:%2Fa']));

    expect(storage.writes).toBe(writes);
    expect(JSON.parse(storage.getItem(SIDEBAR_EXPANSION_STORAGE_KEY) ?? '')).toEqual([
      'project:%2Fa',
    ]);
  });
});

describe('SidebarExpansionStore migration to the project-first tree (MESH-TREE.1)', () => {
  const legacyProject = 'machine:local/project:%2Fa';
  const legacyWorktree = legacyProject + '/worktree:wt-0';
  const rows = [
    { rowKey: 'project:p-a', legacyRowKeys: [legacyProject] },
    { rowKey: 'checkout:%2Fa/worktree:wt-0', legacyRowKeys: [legacyWorktree] },
    { rowKey: 'project:p-b', legacyRowKeys: ['machine:local/project:%2Fb'] },
  ];

  it('given rows closed in the machine-first tree, should close them under their new keys once', () => {
    const storage = new MemoryStorage();
    storage.setItem(SIDEBAR_EXPANSION_STORAGE_KEY, JSON.stringify([legacyProject, legacyWorktree]));
    const store = createSidebarExpansionStore(storage);

    store.getState().migrate(rows);
    expect(store.getState().closedRowKeys).toEqual(
      new Set([legacyProject, legacyWorktree, 'project:p-a', 'checkout:%2Fa/worktree:wt-0']),
    );

    // The user reopens a migrated row; neither a second pass nor a relaunch closes it again.
    store.getState().setExpanded('project:p-a', true);
    store.getState().migrate(rows);
    expect(store.getState().closedRowKeys.has('project:p-a')).toBe(false);
    const relaunched = createSidebarExpansionStore(storage);
    relaunched.getState().migrate(rows);
    expect(relaunched.getState().closedRowKeys.has('project:p-a')).toBe(false);
    expect(relaunched.getState().closedRowKeys.has('checkout:%2Fa/worktree:wt-0')).toBe(true);
  });

  it('given nothing saved before, should migrate nothing', () => {
    const store = createSidebarExpansionStore(new MemoryStorage());
    store.getState().migrate(rows);
    expect(store.getState().closedRowKeys.size).toBe(0);
  });
});
