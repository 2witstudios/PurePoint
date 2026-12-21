import { describe, expect, it } from 'vitest';
import { removeChannelStorage } from './channelStorageRemoval.ts';

function storage(entries: Record<string, string>) {
  const values = new Map(Object.entries(entries));
  return {
    values,
    get length() {
      return values.size;
    },
    key: (index: number) => [...values.keys()][index] ?? null,
    removeItem: (key: string) => {
      values.delete(key);
    },
  };
}

describe('removeChannelStorage', () => {
  it('deletes only the removed channel keys', () => {
    const store = storage({
      'channel./repo.draft': 'hi',
      'channel./repo.read': '4',
      'channel.p-abc.reply.m1': 'yes',
      PurePointOpenProjects: '["/repo"]',
      channels: 'kept',
    });
    removeChannelStorage(store);
    removeChannelStorage(store);
    expect([...store.values.keys()]).toEqual(['PurePointOpenProjects', 'channels']);
  });

  it('does nothing without storage', () => {
    expect(() => {
      removeChannelStorage(null);
    }).not.toThrow();
  });
});
