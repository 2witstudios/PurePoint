// Command and event wiring of the watcher wrappers; the watching itself is tested in Rust.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Response } from '../protocol';

const invoke = vi.fn<(command: string, args?: unknown) => Promise<unknown>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: unknown) => invoke(command, args),
}));

type Listener = (event: { payload: unknown }) => void;
const listeners = new Map<string, Listener>();
vi.mock('@tauri-apps/api/event', () => ({
  listen: (name: string, handler: Listener) => {
    listeners.set(name, handler);
    return Promise.resolve(() => listeners.delete(name));
  },
}));

const watchers = await import('./watchers');

/** Where the daemon reported worktree `wt-1`: its worktree home, outside the project. */
const WT1 = 'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-1';
const KNOWN = new Map([['wt-1', WT1]]);

describe('watcher service', () => {
  beforeEach(() => {
    invoke.mockReset();
    listeners.clear();
  });

  it('starts and stops watchers with camelCase arguments', async () => {
    invoke.mockResolvedValue(1);
    await watchers.watchManifest('C:\\p');
    expect(invoke).toHaveBeenLastCalledWith('watch_manifest', { projectRoot: 'C:\\p' });
    await watchers.watchWorktree('C:\\p\\wt');
    expect(invoke).toHaveBeenLastCalledWith('watch_worktree', { worktreePath: 'C:\\p\\wt' });
    await watchers.watchFileTree('C:\\p');
    expect(invoke).toHaveBeenLastCalledWith('watch_file_tree', { root: 'C:\\p' });
    await watchers.watchMachines();
    expect(invoke).toHaveBeenLastCalledWith('watch_machines', undefined);
    await watchers.unwatch(3);
    expect(invoke).toHaveBeenLastCalledWith('unwatch', { id: 3 });
  });

  it('delivers event payloads to listeners', async () => {
    const manifest = vi.fn();
    const tree = vi.fn();
    const machines = vi.fn();
    const worktrees = vi.fn();
    const unlisten = await watchers.onManifestChanged(manifest);
    await watchers.onFileTreeChanged(tree);
    await watchers.onMachinesChanged(machines);
    await watchers.onWorktreesChanged(worktrees);
    listeners.get('manifest-changed')?.({ payload: { projectRoot: 'C:\\p' } });
    listeners.get('file-tree-changed')?.({ payload: { root: 'C:\\p', paths: ['C:\\p\\a'] } });
    listeners.get('machines-changed')?.({ payload: {} });
    listeners.get('worktrees-changed')?.({ payload: { worktreePath: 'C:\\p\\wt' } });
    expect(manifest).toHaveBeenCalledWith({ projectRoot: 'C:\\p' });
    expect(tree).toHaveBeenCalledWith({ root: 'C:\\p', paths: ['C:\\p\\a'] });
    expect(machines).toHaveBeenCalledOnce();
    expect(worktrees).toHaveBeenCalledWith({ worktreePath: 'C:\\p\\wt' });
    unlisten();
    expect(listeners.has('manifest-changed')).toBe(false);
  });

  it.each(['delete_worktree', 'delete_worktree_local'] as const)(
    'releases before %s and discards the release on success',
    async (type) => {
      invoke.mockImplementation((command) =>
        Promise.resolve(command === 'watchers_release' ? { token: 7, released: 2 } : true),
      );
      const send = vi.fn(() => {
        expect(invoke).toHaveBeenLastCalledWith('watchers_release', {
          path: WT1,
        });
        return Promise.resolve({
          type: 'delete_worktree_result',
          worktree_id: 'wt-1',
          killed_agents: [],
          directory_removed: true,
          branch_deleted: true,
          remote_deleted: type === 'delete_worktree',
        } satisfies Response);
      });
      const request = {
        type,
        project_root: 'C:\\p',
        worktree_id: 'wt-1',
      } as const;
      await expect(watchers.sendReleasingWatchers(request, send, KNOWN)).resolves.toMatchObject({
        directory_removed: true,
      });
      expect(send).toHaveBeenCalledWith(request);
      expect(invoke).toHaveBeenLastCalledWith('watchers_discard', { token: 7 });
    },
  );

  it.each([
    { type: 'error', code: 'PARSE_ERROR', message: 'unknown variant delete_worktree_local' },
    {
      type: 'delete_worktree_result',
      worktree_id: 'wt-1',
      killed_agents: [],
      directory_removed: false,
      branch_deleted: false,
      remote_deleted: false,
      error: 'locked',
    },
  ] satisfies Response[])(
    'restores watchers when local removal replies with $type failure',
    async (reply) => {
      invoke.mockImplementation((command) =>
        Promise.resolve(command === 'watchers_release' ? { token: 9, released: 1 } : 1),
      );
      const send = vi.fn(() => Promise.resolve(reply));
      const request = {
        type: 'delete_worktree_local',
        project_root: 'C:\\p',
        worktree_id: 'wt-1',
      } as const;
      await expect(watchers.sendReleasingWatchers(request, send, KNOWN)).resolves.toBe(reply);
      expect(send).toHaveBeenCalledExactlyOnceWith(request);
      expect(invoke).toHaveBeenLastCalledWith('watchers_restore', { token: 9 });
    },
  );

  it('restores the watchers when the request fails', async () => {
    invoke.mockImplementation((command) =>
      Promise.resolve(command === 'watchers_release' ? { token: 9, released: 1 } : 1),
    );
    const failure = new Error('locked');
    await expect(
      watchers.sendReleasingWatchers(
        { type: 'delete_worktree_local', project_root: 'C:\\p', worktree_id: 'wt-1' },
        () => Promise.reject(failure),
        KNOWN,
      ),
    ).rejects.toBe(failure);
    expect(invoke).toHaveBeenLastCalledWith('watchers_restore', { token: 9 });
  });

  it('releases only for requests that remove a worktree', () => {
    const known = new Map([['wt-2', 'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-2']]);
    expect(
      watchers.releasePathsFor(
        { type: 'kill', project_root: 'C:\\p', target: { agent: 'ag-1' } },
        known,
      ),
    ).toEqual([]);
    expect(
      watchers.releasePathsFor(
        { type: 'delete_worktree', project_root: 'C:\\p', worktree_id: 'wt-unknown' },
        known,
      ),
    ).toEqual([]);
    expect(watchers.releasePathsFor({ type: 'status', project_root: 'C:\\p' })).toEqual([]);
  });

  it('releases the path the daemon reported for a worktree', () => {
    const known = new Map([
      ['wt-1', 'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-1'],
      ['wt-2', 'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-2'],
    ]);
    expect(
      watchers.releasePathsFor(
        { type: 'delete_worktree', project_root: 'C:\\p', worktree_id: 'wt-2' },
        known,
      ),
    ).toEqual(['C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-2']);
    expect(
      watchers.releasePathsFor(
        { type: 'kill', project_root: 'C:\\p', target: { worktree: 'wt-2' } },
        known,
      ),
    ).toEqual(['C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-2']);
    expect(
      watchers.releasePathsFor(
        { type: 'kill', project_root: 'C:\\p', target: 'all_worktrees' },
        known,
      ),
    ).toEqual([
      'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-1',
      'C:\\Users\\u\\.pu\\worktrees\\p-1a2b3c4d\\wt-2',
    ]);
  });

  it('releases and restores every directory of a multi-path release', async () => {
    let token = 0;
    invoke.mockImplementation((command) =>
      Promise.resolve(command === 'watchers_release' ? { token: ++token, released: 1 } : 1),
    );
    const failure = new Error('locked');
    const known = new Map([
      ['wt-1', '/home/u/.pu/worktrees/p-1/wt-1'],
      ['wt-2', '/home/u/.pu/worktrees/p-1/wt-2'],
    ]);
    await expect(
      watchers.sendReleasingWatchers(
        { type: 'kill', project_root: '/home/u/p', target: 'all_worktrees' },
        () => Promise.reject(failure),
        known,
      ),
    ).rejects.toBe(failure);
    expect(invoke).toHaveBeenCalledWith('watchers_release', {
      path: '/home/u/.pu/worktrees/p-1/wt-1',
    });
    expect(invoke).toHaveBeenCalledWith('watchers_release', {
      path: '/home/u/.pu/worktrees/p-1/wt-2',
    });
    expect(invoke).toHaveBeenCalledWith('watchers_restore', { token: 1 });
    expect(invoke).toHaveBeenCalledWith('watchers_restore', { token: 2 });
  });

  it('sends other requests without releasing', async () => {
    const send = vi.fn(() => Promise.resolve({ type: 'ok' } satisfies Response));
    await watchers.sendReleasingWatchers({ type: 'status', project_root: 'C:\\p' }, send);
    expect(invoke).not.toHaveBeenCalled();
  });
});
