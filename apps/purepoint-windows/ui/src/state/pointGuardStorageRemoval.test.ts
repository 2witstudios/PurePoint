import { beforeEach, describe, expect, it } from 'vitest';
import { removePointGuardStorage } from './pointGuardStorageRemoval.ts';

describe('removePointGuardStorage', () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it('deletes what Point Guard and the location filter saved, and nothing else', () => {
    for (const key of [
      'pointguard.clientId',
      'pointguard.drafts',
      'PP_pointGuardPlays',
      'PP_pointGuardShowConversations',
      'PurePointPointGuardFolders',
      'purepoint.sidebarLocationFilter.v1',
      'PP_usePointGuardNames',
      'PurePointOpenProjects',
    ]) {
      localStorage.setItem(key, 'x');
    }

    removePointGuardStorage(localStorage);
    removePointGuardStorage(localStorage);

    expect(Object.keys(localStorage).sort()).toEqual([
      'PP_usePointGuardNames',
      'PurePointOpenProjects',
    ]);
  });

  it('does nothing without storage', () => {
    expect(() => {
      removePointGuardStorage(null);
    }).not.toThrow();
  });
});
