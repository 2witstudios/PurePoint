import { describe, expect, it, vi } from 'vitest';
import type { Response } from '../protocol';
import type { MeshStreamMessage } from '../model/meshDeviceCatalog';
import { PAGE_WORDS } from '../model/machinesPage.ts';
import { type MeshAdminRequest, type MeshBackend, MeshFollower } from './meshStream';
import type { SubscriptionStateEvent } from './subscriptions';
import { meshSnapshot } from '../test/meshSnapshot.ts';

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
      founding: true,
      root_key: true,
      added_admins: false,
    },
    policy: {
      mesh_id: 'x',
      name: 'Home',
      version,
      issued_at: 1,
      admin_epoch: 1,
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
    expect(await f.subject.machines()).toEqual([{ id: 'm-studio', name: 'studio' }]);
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
    f.send(meshSnapshot({ members: [{ member_id: 'm-studio', state: 'ok', since: 1 }] }));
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
    f.send(
      meshSnapshot({
        members: [
          { member_id: 'm-studio', state: 'ok', since: 1 },
          { member_id: 'm-gone', state: 'ok', since: 1 },
        ],
      }),
    );
    await settle();
    // The daemon's fresh snapshot once m-gone left the roster.
    f.send(meshSnapshot({ members: [{ member_id: 'm-studio', state: 'ok', since: 2 }] }));
    await settle();
    expect([...f.subject.store.getState().entries.keys()]).toEqual(['m-studio']);
    expect((await f.subject.machines()).map((machine) => machine.id)).toEqual(['m-studio']);
    expect(f.changes).toHaveBeenCalledTimes(2);
    f.subject.stop();
  });

  for (const state of ['retrying', 'daemon_lost', 'failed'] as const) {
    it(`given the mesh stream ${state}, should clear every entry and waiting join and stop being live`, async () => {
      const f = follower([roster('m-studio'), roster('m-studio')]);
      f.subject.start();
      await settle();
      f.streamState('subscribed');
      f.send(meshSnapshot({ members: [{ member_id: 'm-studio', state: 'ok', since: 1 }] }));
      f.send({
        type: 'pending',
        pending: [{ member_id: 'd-abcdefgh', name: 'iPad', at: 1, expires_at: 2, via: 'm-studio' }],
      } as unknown as MeshStreamMessage);
      await settle();
      expect(f.subject.store.getState().live).toBe(true);
      expect(f.subject.store.getState().entries.size).toBe(1);
      expect(f.subject.store.getState().pending?.length).toBe(1);
      f.streamState(state);
      expect(f.subject.store.getState().live).toBe(false);
      expect(f.subject.store.getState().entries.size).toBe(0);
      expect(f.subject.store.getState().pending).toBeNull();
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
    f.send(meshSnapshot({ members: [] }));
    await settle();
    expect(policy).not.toHaveBeenCalled();
    f.send(meshSnapshot({ members: [] }));
    await settle();
    expect(policy).toHaveBeenCalledTimes(1);
    f.subject.stop();
  });
});

describe('MeshFollower effective grants (C43 greying)', () => {
  function withGrants(statusReplies: Response[], grants: (member: string) => Promise<Response>) {
    const effectiveGrants = vi.fn(grants);
    const status = vi.fn(() => Promise.resolve(statusReplies.shift() ?? roster('m-studio')));
    const backend: MeshBackend = {
      status,
      effectiveGrants,
      start: () => Promise.resolve(true),
      stop: () => Promise.resolve(true),
      onMessage: () => () => {},
    };
    return { subject: new MeshFollower(backend), effectiveGrants, status };
  }

  const control: Response = {
    type: 'mesh_effective_grants_result',
    member_id: 'm-studio',
    ops: [{ op: 'spawn' }],
  };

  it('given the first roster read, should ask what this computer may do on each computer', async () => {
    const { subject, effectiveGrants } = withGrants([roster('m-studio', 'm-attic')], (member) =>
      Promise.resolve({ ...control, member_id: member }),
    );
    await subject.refreshRoster();
    await settle();
    expect(effectiveGrants.mock.calls.map(([member]) => member).sort()).toEqual([
      'm-attic',
      'm-studio',
    ]);
    expect(subject.grantsFor('m-studio')).toEqual({ all: false, ops: [{ op: 'spawn' }] });
  });

  it('given a policy apply, should read the grants again; an unchanged roster does not', async () => {
    const { subject, effectiveGrants } = withGrants(
      [versioned(1, 'm-studio'), versioned(1, 'm-studio'), versioned(2, 'm-studio')],
      () => Promise.resolve(control),
    );
    await subject.refreshRoster();
    await settle();
    expect(effectiveGrants).toHaveBeenCalledTimes(1);
    await subject.refreshRoster();
    await settle();
    expect(effectiveGrants).toHaveBeenCalledTimes(1);
    await subject.refreshRoster();
    await settle();
    expect(effectiveGrants).toHaveBeenCalledTimes(2);
  });

  it('given an older daemon (PARSE_ERROR) or a failed read, should leave the grants unknown', async () => {
    const { subject } = withGrants([roster('m-studio', 'm-attic')], (member) =>
      member === 'm-studio'
        ? Promise.resolve({ type: 'error', code: 'PARSE_ERROR', message: 'unknown variant' })
        : Promise.reject(new Error('daemon gone')),
    );
    await subject.refreshRoster();
    await settle();
    expect(subject.grantsFor('m-studio')).toBeNull();
    expect(subject.grantsFor('m-attic')).toBeNull();
  });

  it('given an older read answering after a newer one, should keep the newer grants', async () => {
    // Read A starts (the computer came up), then read B (a policy apply); B answers first.
    const replies: Array<(reply: Response) => void> = [];
    const { subject } = withGrants(
      [roster('m-studio')],
      () =>
        new Promise<Response>((resolve) => {
          replies.push(resolve);
        }),
    );
    const readA = subject.refreshGrants(['m-studio']);
    const readB = subject.refreshGrants(['m-studio']);
    replies[1]?.({ ...control, ops: [{ op: 'spawn' }, { op: 'kill' }] });
    await readB;
    replies[0]?.(control);
    await readA;
    expect(subject.grantsFor('m-studio')).toEqual({
      all: false,
      ops: [{ op: 'spawn' }, { op: 'kill' }],
    });
  });

  it('given a computer leaving the roster, should drop what was known about it', async () => {
    const { subject } = withGrants([roster('m-studio'), versioned(2)], () =>
      Promise.resolve(control),
    );
    await subject.refreshRoster();
    await settle();
    expect(subject.grantsFor('m-studio')).not.toBeNull();
    await subject.refreshRoster();
    await settle();
    expect(subject.store.getState().grants.has('m-studio')).toBe(false);
  });
});

describe('MeshFollower admin requests (Devices, rulings 16–17)', () => {
  function withRequests(reply: (request: MeshAdminRequest) => Promise<Response>) {
    const request = vi.fn(reply);
    const status = vi.fn(() => Promise.resolve(roster('m-studio')));
    const backend: MeshBackend = {
      status,
      request,
      start: () => Promise.resolve(true),
      stop: () => Promise.resolve(true),
      onMessage: () => () => {},
    };
    return { subject: new MeshFollower(backend), request, status };
  }
  const grant = (to: string): MeshAdminRequest => ({
    type: 'mesh_grant',
    grant: { from: 'm-laptop', to, ops: ['spawn'], projects: null, expires_at: null },
  });

  it('given requests the daemon accepts, should send each in order and read the roster again', async () => {
    const { subject, request, status } = withRequests(() =>
      Promise.resolve({ type: 'ok' } as Response),
    );
    expect(await subject.adminRequests([grant('m-studio'), grant('m-attic')])).toBeNull();
    expect(request.mock.calls.map(([sent]) => sent)).toEqual([grant('m-studio'), grant('m-attic')]);
    expect(status).toHaveBeenCalledTimes(1);
  });

  it('given a refusal, should stop there, return it and still read the roster again', async () => {
    const { subject, request, status } = withRequests(() =>
      Promise.resolve({ type: 'error', code: 'NOT_ADMIN', message: 'not an admin' } as Response),
    );
    expect(await subject.adminRequests([grant('m-studio'), grant('m-attic')])).toEqual({
      code: 'NOT_ADMIN',
      message: 'not an admin',
    });
    expect(request).toHaveBeenCalledTimes(1);
    expect(status).toHaveBeenCalledTimes(1);
  });

  it('given a failed send, should report it as a refusal with no code', async () => {
    const { subject } = withRequests(() => Promise.reject(new Error('daemon gone')));
    expect(await subject.adminRequests([grant('m-studio')])).toEqual({
      code: '',
      message: 'daemon gone',
    });
  });

  it.each([
    ['timeout', 'Timed out waiting for the daemon', PAGE_WORDS.daemonSilent],
    ['eof', 'Connection to daemon closed', PAGE_WORDS.daemonSilent],
    ['malformed', 'Unreadable reply from the daemon: x', PAGE_WORDS.answerUnread],
    ['not_running', 'Daemon is not running', null],
  ])(
    'given %s, should say what became of a change, and that one sent may have gone through',
    async (kind, message, said) => {
      const { subject } = withRequests(() =>
        Promise.reject(Object.assign(new Error(message), { kind })),
      );
      const line =
        said !== null
          ? `${said} It may have gone through all the same. Check before you try again.`
          : message;
      expect(await subject.adminRequests([grant('m-studio')])).toEqual({ code: '', message: line });
      expect((await subject.approve('m-den', 'manage', '*computers')).refusal?.message).toBe(line);
      // An invite changes nothing in the mesh.
      expect(await subject.invite('device')).toMatchObject({ message });
    },
  );
});

describe('MeshFollower device joins (C46, ruling 31)', () => {
  const held = (member: string) => ({
    member_id: member,
    name: 'iPhone',
    at: 1900000000,
    expires_at: 1900086400,
    via: 'm-studio',
    kind: 'device' as const,
    fingerprint: member.slice(0, 8),
  });
  // A snapshot's `pending`, and a `pending` frame.
  const snapshotWith = (...members: string[]) => meshSnapshot({ pending: members.map(held) });
  const pendingFrame = (...members: string[]): MeshStreamMessage => ({
    type: 'pending',
    pending: members.map(held),
  });

  function withJoins(
    request: (sent: MeshAdminRequest) => Promise<Response> = () =>
      Promise.resolve({ type: 'ok' } as Response),
  ) {
    let handler: ((message: MeshStreamMessage) => void) | null = null;
    const requestFn = vi.fn(request);
    const status = vi.fn(() => Promise.resolve(roster('m-studio')));
    const backend: MeshBackend = {
      status,
      request: requestFn,
      start: () => Promise.resolve(true),
      stop: () => Promise.resolve(true),
      onMessage: (listener) => {
        handler = listener;
        return () => {
          handler = null;
        };
      },
    };
    return {
      subject: new MeshFollower(backend),
      request: requestFn,
      status,
      send: (message: MeshStreamMessage) => {
        handler?.(message);
      },
    };
  }

  const ids = (subject: MeshFollower) =>
    subject.store.getState().pending?.map((device) => device.member_id);

  it('given a snapshot with pending, should list its joins; a pending frame replaces them', async () => {
    const { subject, send, request } = withJoins();
    subject.start();
    await settle();
    expect(subject.store.getState().pending).toBeNull();
    send(snapshotWith('d-aaaaaaaa', 'd-bbbbbbbb'));
    expect(ids(subject)).toEqual(['d-aaaaaaaa', 'd-bbbbbbbb']);
    send(pendingFrame('d-bbbbbbbb'));
    expect(ids(subject)).toEqual(['d-bbbbbbbb']);
    send(pendingFrame());
    expect(subject.store.getState().pending).toEqual([]);
    // Nothing reads them by request.
    expect(request).not.toHaveBeenCalled();
    subject.stop();
  });

  it('given an event, should keep the list, and a snapshot should replace it', async () => {
    const { subject, send } = withJoins();
    subject.start();
    send(snapshotWith('d-aaaaaaaa'));
    send({ type: 'event', member_id: 'm-studio', state: 'ok', since: 2 });
    await settle();
    expect(ids(subject)).toEqual(['d-aaaaaaaa']);
    // A snapshot always carries the joins: an empty list is none.
    send(meshSnapshot());
    expect(ids(subject)).toEqual([]);
    subject.stop();
  });

  it('given a pending frame, should not touch the entries or read the roster again', async () => {
    const { subject, send, status } = withJoins();
    subject.start();
    await settle();
    send(
      meshSnapshot({
        members: [{ member_id: 'm-studio', state: 'ok', since: 1 }],
      }),
    );
    await settle();
    const reads = status.mock.calls.length;
    send(pendingFrame('d-aaaaaaaa'));
    await settle();
    expect(status).toHaveBeenCalledTimes(reads);
    expect([...subject.store.getState().entries.keys()]).toEqual(['m-studio']);
    expect(subject.store.getState().live).toBe(true);
    subject.stop();
  });

  it("given device session frames, should list this computer's sessions and drop them when the stream ends (C45, ruling 33)", async () => {
    const { subject, send, status, request } = withJoins();
    subject.start();
    await settle();
    const open = (session: string) => ({
      session,
      member_id: 'd-aaaaaaaa',
      since: 5,
      address: '10.0.0.2:1',
      via_hub: false,
    });
    const sessions = () => subject.store.getState().sessions?.map((one) => one.session);
    expect(subject.store.getState().sessions).toBeNull();
    send(
      meshSnapshot({
        members: [{ member_id: 'm-studio', state: 'ok', since: 1 }],
        device_sessions: [open('s-1')],
      }),
    );
    expect(sessions()).toEqual(['s-1']);
    await settle();
    const reads = status.mock.calls.length;
    send({ type: 'device_sessions', sessions: [open('s-1'), open('s-2')] });
    expect(sessions()).toEqual(['s-1', 's-2']);
    // A revoke's close arrives as the next full list.
    send({ type: 'device_sessions', sessions: [] });
    expect(sessions()).toEqual([]);
    send({ type: 'device_sessions', sessions: [open('s-3')] });
    // An event or a pending frame keeps them; a snapshot, which always carries them, replaces them.
    send({ type: 'event', member_id: 'm-studio', state: 'ok', since: 3 });
    send(pendingFrame());
    expect(sessions()).toEqual(['s-3']);
    send(
      meshSnapshot({
        members: [{ member_id: 'm-studio', state: 'ok', since: 2 }],
        device_sessions: [open('s-4')],
      }),
    );
    expect(sessions()).toEqual(['s-4']);
    await settle();
    // A device-sessions frame leaves the entries and the roster alone.
    expect([...subject.store.getState().entries.keys()]).toEqual(['m-studio']);
    expect(request).not.toHaveBeenCalled();
    subject.handleStreamState('daemon_lost');
    expect(subject.store.getState().sessions).toBeNull();
    expect(status.mock.calls.length).toBeGreaterThanOrEqual(reads);
    subject.stop();
  });

  it('given a frame type it does not know, should change no entry and read no roster', async () => {
    const { subject, send, status } = withJoins();
    subject.start();
    await settle();
    send(meshSnapshot({ members: [{ member_id: 'm-studio', state: 'ok', since: 1 }] }));
    await settle();
    const reads = status.mock.calls.length;
    const before = subject.store.getState().entries;
    send({
      type: 'a_future_frame',
      member_id: 'm-new',
      state: 'ok',
    } as unknown as MeshStreamMessage);
    send({
      type: 'project_settings',
      settings: { version: 1, order: [], projects: {} },
    } as unknown as MeshStreamMessage);
    await settle();
    expect(subject.store.getState().entries).toBe(before);
    expect([...subject.store.getState().entries.keys()]).toEqual(['m-studio']);
    expect(status.mock.calls.length).toBe(reads);
    expect(subject.store.getState().live).toBe(true);
    subject.stop();
  });

  it('given an invite, should return its payload and expiry, or the refusal', async () => {
    const { subject, request } = withJoins(() =>
      Promise.resolve({
        type: 'mesh_invite_result',
        payload: '{"type":"pu-mesh-invite"}',
        expires_at: 1900000300,
      } as Response),
    );
    expect(await subject.invite('device')).toEqual({
      payload: '{"type":"pu-mesh-invite"}',
      expiresAt: 1900000300,
    });
    expect(request).toHaveBeenCalledWith({ type: 'mesh_invite', for: 'device' });
    const refused = withJoins(() =>
      Promise.resolve({ type: 'error', code: 'NOT_IN_MESH', message: 'no mesh' } as Response),
    );
    expect(await refused.subject.invite('device')).toEqual({
      code: 'NOT_IN_MESH',
      message: 'no mesh',
    });
  });

  it('given Approve, should send the preset on its target and read the roster again', async () => {
    const { subject, request, status } = withJoins();
    expect(await subject.approve('d-aaaaaaaa', 'control', 'm-studio')).toEqual({
      refusal: null,
      adminRefusal: null,
    });
    expect(request.mock.calls.map(([sent]) => sent)).toEqual([
      { type: 'mesh_approve', member: 'd-aaaaaaaa', preset: 'control', to: 'm-studio' },
    ]);
    expect(status).toHaveBeenCalledTimes(1);
  });

  it('given Refuse, should send the member and leave the list to the stream; refused, say why', async () => {
    const { subject, request, send } = withJoins(() =>
      Promise.resolve({ type: 'mesh_pending_result', pending: [] } as Response),
    );
    subject.start();
    send(snapshotWith('d-aaaaaaaa'));
    expect(await subject.refuse('d-aaaaaaaa')).toBeNull();
    expect(request.mock.calls.map(([sent]) => sent)).toEqual([
      { type: 'mesh_refuse', member: 'd-aaaaaaaa' },
    ]);
    expect(ids(subject)).toEqual(['d-aaaaaaaa']);
    send(pendingFrame());
    expect(subject.store.getState().pending).toEqual([]);
    subject.stop();

    const refused = withJoins(() =>
      Promise.resolve({ type: 'error', code: 'NOT_ADMIN', message: 'not an admin' } as Response),
    );
    expect(await refused.subject.refuse('d-aaaaaaaa')).toEqual({
      code: 'NOT_ADMIN',
      message: 'not an admin',
    });
  });

  it('given a mesh made here, should keep its recovery key until it is saved', async () => {
    const { subject, request, status } = withJoins(() =>
      Promise.resolve({ type: 'mesh_result', mesh: null, recovery_key: 'paper' } as Response),
    );
    expect(await subject.create()).toBeNull();
    subject.stop();
    subject.handleStreamState('retrying');
    expect(subject.store.getState().recoveryKey).toBe('paper');
    subject.recoveryKeySaved();
    expect(subject.store.getState().recoveryKey).toBeNull();
    expect(request).toHaveBeenCalledWith({ type: 'mesh_create' });
    expect(status).toHaveBeenCalledTimes(1);
  });

  it('given a code, should hold the join until it ends, then read the roster', async () => {
    const joining = {
      member_id: 'm-new',
      fingerprint: 'm-abcdef',
      via: 'm-studio',
      state: 'waiting' as const,
      expires_at: 1900000300,
    };
    const { subject, request, status, send } = withJoins(() =>
      Promise.resolve({ type: 'mesh_join_result', joining } as Response),
    );
    subject.start();
    expect(await subject.join('CODE')).toBeNull();
    expect(request).toHaveBeenCalledWith({ type: 'mesh_join', code: 'CODE' });
    expect(subject.store.getState().joining).toEqual(joining);
    // It is still waiting while the daemon restarts.
    subject.handleStreamState('retrying');
    expect(subject.store.getState().joining).toEqual(joining);
    const reads = status.mock.calls.length;
    send({ type: 'joining', joining: null });
    expect(subject.store.getState().joining).toBeNull();
    await vi.waitFor(() => {
      expect(status.mock.calls.length).toBeGreaterThan(reads);
    });
    subject.stop();

    const refused = withJoins(() =>
      Promise.resolve({ type: 'error', code: 'JOIN_EXPIRED', message: 'expired' } as Response),
    );
    expect(await refused.subject.join('CODE')).toEqual({
      code: 'JOIN_EXPIRED',
      message: 'expired',
    });
  });
});
