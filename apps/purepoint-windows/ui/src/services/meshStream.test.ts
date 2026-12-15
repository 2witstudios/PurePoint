import { describe, expect, it, vi } from 'vitest';
import type { Response } from '../protocol';
import type { MeshStreamMessage } from '../model/meshDeviceCatalog';
import { type MeshBackend, MeshFollower } from './meshStream';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

function roster(...computers: string[]): Response {
  return {
    type: 'mesh_result',
    mesh: {
      mesh_id: 'x',
      name: 'Home',
      member_id: 'm-this',
      admin: false,
      policy_version: 1,
      cert_expires_at: 1,
      root_fingerprint: 'aa',
    },
    policy: {
      mesh_id: 'x',
      name: 'Home',
      version: 1,
      issued_at: 1,
      hub: null,
      members: ['m-this', ...computers].map((id) => ({
        id,
        kind: 'computer' as const,
        name: id.slice(2),
        cert_serial: id,
        admin: false,
      })),
      revoked: [],
      grants: [],
    },
  };
}

async function settle() {
  for (let i = 0; i < 5; i++) await Promise.resolve();
}

function follower(replies: (Response | Error)[], rosterInterval?: number) {
  let handler: ((message: MeshStreamMessage) => void) | null = null;
  const status = vi.fn(() => {
    const next = replies.shift() ?? roster();
    return next instanceof Error ? Promise.reject(next) : Promise.resolve(next);
  });
  const start = vi.fn(() => Promise.resolve(true));
  const stop = vi.fn(() => Promise.resolve(true));
  const backend: MeshBackend = {
    status,
    start,
    stop,
    onMessage: (listener) => {
      handler = listener;
      return () => {
        handler = null;
      };
    },
  };
  const subject = new MeshFollower(backend, rosterInterval);
  const changes = vi.fn();
  subject.onRosterChange(changes);
  return {
    subject,
    status,
    start,
    stop,
    changes,
    send: (message: MeshStreamMessage) => {
      handler?.(message);
    },
  };
}

describe('MeshFollower (C41, C44)', () => {
  it('given a roster, should list its other computers as machines', async () => {
    const f = follower([roster('m-studio')]);
    expect(await f.subject.machines()).toEqual([
      { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' },
    ]);
    expect(f.changes).toHaveBeenCalledTimes(1);
  });

  it('given a failed read, should keep the last roster', async () => {
    const f = follower([
      roster('m-studio'),
      new Error('busy'),
      { type: 'error', code: 'BUSY', message: 'x' },
    ]);
    await f.subject.refreshRoster();
    await f.subject.refreshRoster();
    await f.subject.refreshRoster();
    expect((await f.subject.machines()).map((machine) => machine.id)).toEqual(['m-studio']);
    expect(f.changes).toHaveBeenCalledTimes(1);
  });

  it('given NOT_IN_MESH, should drop every mesh computer (C43)', async () => {
    const f = follower([
      roster('m-studio'),
      { type: 'error', code: 'NOT_IN_MESH', message: 'left' },
    ]);
    await f.subject.refreshRoster();
    await f.subject.refreshRoster();
    expect(await f.subject.machines()).toEqual([]);
    expect(f.changes).toHaveBeenCalledTimes(2);
  });

  it('given stream frames, should keep each member entry and reread the roster when it may change', async () => {
    const f = follower([roster('m-studio'), roster('m-studio'), roster('m-studio', 'm-new')]);
    f.subject.startStream();
    await settle();
    expect(f.start).toHaveBeenCalled();
    f.send({ type: 'snapshot', members: [{ member_id: 'm-studio', state: 'ok', since: 1 }] });
    await settle();
    // Same computers: nobody is told.
    expect(f.changes).toHaveBeenCalledTimes(1);
    f.send({ type: 'event', member_id: 'm-studio', state: 'unreachable', since: 2 });
    await settle();
    expect(f.status).toHaveBeenCalledTimes(2);
    expect(f.subject.store.getState().entries.get('m-studio')?.state).toBe('unreachable');
    f.send({ type: 'event', member_id: 'm-new', state: 'ok', since: 3 });
    await settle();
    expect(f.changes).toHaveBeenCalledTimes(2);
    expect((await f.subject.machines()).map((machine) => machine.id)).toEqual([
      'm-studio',
      'm-new',
    ]);
    f.subject.stop();
    expect(f.subject.store.getState().entries.size).toBe(0);
  });

  it('given only the roster followed, should not open the stream and should reread the roster on its interval', async () => {
    vi.useFakeTimers();
    try {
      const f = follower([roster('m-studio'), roster('m-studio'), roster('m-studio')], 1000);
      f.subject.start();
      await vi.advanceTimersByTimeAsync(0);
      expect(f.start).not.toHaveBeenCalled();
      expect(f.status).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(1000);
      expect(f.status).toHaveBeenCalledTimes(2);
      f.subject.stop();
      await vi.advanceTimersByTimeAsync(5000);
      expect(f.status).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it('given two viewers, should keep the stream until the last one leaves', () => {
    const f = follower([roster('m-studio')]);
    f.subject.startStream();
    f.subject.startStream();
    f.subject.stopStream();
    expect(f.stop).not.toHaveBeenCalled();
    f.subject.stopStream();
    expect(f.stop).toHaveBeenCalledTimes(1);
    f.subject.stop();
  });
});
