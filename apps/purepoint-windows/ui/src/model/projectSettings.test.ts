// The hub-side project settings (MESH-PROJ.6): the SubscribeMesh snapshot and frame carry the
// whole document, a change goes to the local daemon as `project_settings_update`, and a last
// location is stored so every client of the mesh reads it the same way. The same cases run on
// macOS (`ProjectSettingsTests.swift`).
import { describe, expect, it, vi } from 'vitest';
import { meshSnapshot } from '../test/meshSnapshot.ts';

vi.mock('@tauri-apps/api/core', () => ({ invoke: () => Promise.resolve(true) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: () => Promise.resolve(() => undefined) }));

const {
  EMPTY_PROJECT_SETTINGS,
  applyProjectSettingsChange,
  pickerLocation,
  projectSettingsFromFrame,
  storedLastLocation,
  storedLocation,
} = await import('./projectSettings.ts');
const { MeshFollower } = await import('../services/meshStream.ts');
type Request = import('../protocol').Request;
type Response = import('../protocol').Response;

const DOCUMENT = {
  version: 3,
  source: 'm-hub',
  order: ['p-b', 'p-a'],
  projects: { 'p-a': { last_location: 'm-desk' }, 'p-c': {} },
};

function follower(answer: Response = { type: 'ok' }) {
  const sent: Request[] = [];
  const mesh = new MeshFollower({
    status: () => Promise.resolve({ type: 'error', code: 'NOT_IN_MESH', message: 'x' }),
    request: (request) => {
      sent.push(request);
      return Promise.resolve(answer);
    },
    start: () => Promise.resolve(false),
    stop: () => Promise.resolve(false),
    onMessage: () => () => undefined,
  });
  return { mesh, sent };
}

describe('the hub-side project settings (MESH-PROJ.6)', () => {
  it('should take the whole document from the snapshot and from each frame', () => {
    const settings = projectSettingsFromFrame(
      meshSnapshot({
        members: [],
        project_settings: DOCUMENT,
      }),
    );
    expect(settings).toEqual({
      version: 3,
      order: ['p-b', 'p-a'],
      projects: { 'p-a': { last_location: 'm-desk' }, 'p-c': {} },
    });
    expect(storedLastLocation(settings ?? EMPTY_PROJECT_SETTINGS, 'p-a')).toBe('m-desk');
    expect(storedLastLocation(settings ?? EMPTY_PROJECT_SETTINGS, 'p-c')).toBeNull();
    expect(
      projectSettingsFromFrame({
        type: 'project_settings',
        settings: { version: 4, order: [], projects: {} },
      }),
    ).toEqual({ version: 4, order: [], projects: {} });
    // A snapshot always carries the document; any other frame keeps the one shown.
    expect(projectSettingsFromFrame(meshSnapshot())).toEqual(EMPTY_PROJECT_SETTINGS);
    expect(projectSettingsFromFrame({ type: 'pending', pending: [] })).toBeUndefined();
  });

  it('should store what every client of the mesh reads', () => {
    // In a mesh, this computer is its member ID, and another client reads that as its desk.
    expect(storedLocation('local', 'm-laptop')).toBe('m-laptop');
    expect(pickerLocation('m-laptop', 'm-laptop')).toBe('local');
    expect(pickerLocation('m-desk', 'm-laptop')).toBe('m-desk');
    expect(storedLocation('m-desk', 'm-laptop')).toBe('m-desk');
    // Outside a mesh, `local`; an SSH computer is its machine ID, known only to this client.
    expect(storedLocation('local', null)).toBe('local');
    expect(storedLocation('6f1c0d2e-0000-4000-8000-000000000001', null)).toBe(
      '6f1c0d2e-0000-4000-8000-000000000001',
    );
    expect(pickerLocation(null, null)).toBeNull();
  });

  it('should apply a change as the daemon will', () => {
    const settings = projectSettingsFromFrame({ type: 'project_settings', settings: DOCUMENT });
    if (settings === undefined) throw new Error('no document');
    expect(applyProjectSettingsChange(settings, { kind: 'order', order: ['p-a'] }).order).toEqual([
      'p-a',
    ]);
    const forgot = applyProjectSettingsChange(settings, {
      kind: 'last_location',
      project_id: 'p-a',
    });
    expect(storedLastLocation(forgot, 'p-a')).toBeNull();
  });

  it('should show a change at once and send it to the local daemon', async () => {
    const { mesh, sent } = follower();
    mesh.handle(meshSnapshot({ members: [], project_settings: DOCUMENT }));
    const done = mesh.updateProjectSettings({ kind: 'order', order: ['p-a', 'p-b'] });
    expect(mesh.store.getState().projectSettings.order).toEqual(['p-a', 'p-b']);
    expect(await done).toBeNull();
    expect(sent).toEqual([
      { type: 'project_settings_update', change: { kind: 'order', order: ['p-a', 'p-b'] } },
    ]);
  });

  it("should put back the daemon's document when it refuses a change", async () => {
    const { mesh } = follower({
      type: 'error',
      code: 'INVALID_ARGUMENT',
      message: 'an order lists at most 4096 projects',
    });
    mesh.handle(meshSnapshot({ members: [], project_settings: DOCUMENT }));
    const refusal = await mesh.updateProjectSettings({ kind: 'order', order: ['p-a'] });
    expect(refusal?.code).toBe('INVALID_ARGUMENT');
    expect(mesh.store.getState().projectSettings.order).toEqual(['p-b', 'p-a']);
  });

  it('should keep the document while the stream is down', () => {
    const { mesh } = follower();
    mesh.handle(meshSnapshot({ members: [], project_settings: DOCUMENT }));
    mesh.handleStreamState('daemon_lost');
    expect(mesh.store.getState().projectSettings.version).toBe(3);
  });
});
