import { describe, expect, it, vi } from 'vitest';
import type { Response } from '../protocol';
import type { MeshStreamMessage } from '../model/meshDeviceCatalog';
import { type MeshBackend, MeshFollower } from './meshStream';
import type { SubscriptionStateEvent } from './subscriptions';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

function roster(...computers: string[]): Response {
  return versioned(1, ...computers);
}

function versioned(version: number, ...computers: string[]): Response {
  return {
    type: 'mesh_result',
    mesh: {
      mesh_id: 'x',
      name: 'Home',
      member_id: 'm-this',
      admin: false,
      policy_version: version,
      cert_expires_at: 1,
      root_fingerprint: 'aa',
    },
    policy: {
      mesh_id: 'x',
      name: 'Home',
      version,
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

function follower(replies: (Response | Error)[]) {
  let handler: ((message: MeshStreamMessage) => void) | null = null;
  let stateHandler: ((state: SubscriptionStateEvent['state']) => void) | null = null;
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
    onStreamState: (listener) => {
      stateHandler = listener;
      return () => {
        stateHandler = null;
      };
    },
  };
  const subject = new MeshFollower(backend);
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
    streamState: (state: SubscriptionStateEvent['state']) => {
      stateHandler?.(state);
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
    f.subject.start();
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

  it('given a fresh snapshot after a member left, should drop its entry and its machine', async () => {
    const f = follower([
      roster('m-studio', 'm-gone'),
      roster('m-studio', 'm-gone'),
      roster('m-studio'),
    ]);
    f.subject.start();
    await settle();
    f.send({
      type: 'snapshot',
      members: [
        { member_id: 'm-studio', state: 'ok', since: 1 },
        { member_id: 'm-gone', state: 'ok', since: 1 },
      ],
    });
    await settle();
    // The daemon's fresh snapshot once m-gone left the roster.
    f.send({ type: 'snapshot', members: [{ member_id: 'm-studio', state: 'ok', since: 2 }] });
    await settle();
    expect([...f.subject.store.getState().entries.keys()]).toEqual(['m-studio']);
    expect((await f.subject.machines()).map((machine) => machine.id)).toEqual(['m-studio']);
    expect(f.changes).toHaveBeenCalledTimes(2);
    f.subject.stop();
  });

  for (const state of ['retrying', 'daemon_lost', 'failed'] as const) {
    it(`given the mesh stream ${state}, should clear every entry and stop being live`, async () => {
      const f = follower([roster('m-studio'), roster('m-studio')]);
      f.subject.start();
      await settle();
      f.streamState('subscribed');
      f.send({ type: 'snapshot', members: [{ member_id: 'm-studio', state: 'ok', since: 1 }] });
      await settle();
      expect(f.subject.store.getState().live).toBe(true);
      expect(f.subject.store.getState().entries.size).toBe(1);
      f.streamState(state);
      expect(f.subject.store.getState().live).toBe(false);
      expect(f.subject.store.getState().entries.size).toBe(0);
      // The roster (the machines) stays: only the live states go.
      expect((await f.subject.machines()).map((machine) => machine.id)).toEqual(['m-studio']);
      f.subject.stop();
    });
  }

  it('given a new policy version, should tell the policy listeners, and not for the same one', async () => {
    const f = follower([
      versioned(1, 'm-studio'),
      versioned(1, 'm-studio'),
      versioned(2, 'm-studio'),
    ]);
    const policy = vi.fn();
    f.subject.onPolicyChange(policy);
    f.subject.start();
    await settle();
    expect(policy).not.toHaveBeenCalled();
    f.send({ type: 'snapshot', members: [] });
    await settle();
    expect(policy).not.toHaveBeenCalled();
    f.send({ type: 'snapshot', members: [] });
    await settle();
    expect(policy).toHaveBeenCalledTimes(1);
    f.subject.stop();
  });
});
