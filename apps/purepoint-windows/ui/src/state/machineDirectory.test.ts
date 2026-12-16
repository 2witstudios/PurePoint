// The machine directory with mesh computers (C41): machines.json plus the roster's computers, so a
// registry reload never drops a mesh computer, and a mesh computer is never removed from the file.
import { describe, expect, it, vi } from 'vitest';
import type { Machine } from '../model/machine';
import { TauriMachineDirectory } from './machineState';
import { MachineCheckoutSnapshotStore } from './machineCheckoutSnapshotStore';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn(() => Promise.resolve(true)) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const SSH: Machine = { id: '6f1c2b3a-1111-4222-8333-944455556666', name: 'box', sshHost: 'b' };
const MESH: Machine = { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' };

function directory({
  loaded = true,
  snapshots,
}: { loaded?: boolean; snapshots?: MachineCheckoutSnapshotStore } = {}) {
  let rosterChanged: (() => void) | null = null;
  const mesh = {
    loaded,
    machines: vi.fn(() => Promise.resolve(loaded ? [MESH] : [])),
    start: vi.fn(),
    onRosterChange: vi.fn((listener: () => void) => {
      rosterChanged = listener;
      return () => {
        rosterChanged = null;
      };
    }),
  };
  const subject = new TauriMachineDirectory({
    storage: null,
    mesh,
    loadRegistry: () => Promise.resolve([SSH]),
    ...(snapshots === undefined ? {} : { snapshots }),
  });
  return { subject, mesh, rosterChanged: () => rosterChanged };
}

describe('TauriMachineDirectory with a mesh', () => {
  it('given machines.json and a roster, should load both, SSH first', async () => {
    expect(await directory().subject.load()).toEqual([SSH, MESH]);
  });

  it('given a roster change, should reload like a machines.json change', () => {
    const d = directory();
    const onChange = vi.fn();
    const stop = d.subject.watch(onChange);
    expect(d.mesh.start).toHaveBeenCalled();
    d.rosterChanged()?.();
    expect(onChange).toHaveBeenCalledTimes(1);
    stop();
    expect(d.rosterChanged()).toBeNull();
  });

  it('given a mesh computer, should never remove it from machines.json', async () => {
    invoke.mockClear();
    await directory().subject.remove('m-studio');
    expect(invoke).not.toHaveBeenCalledWith('machines_remove', expect.anything());
    await directory().subject.remove(SSH.id);
    expect(invoke).toHaveBeenCalledWith('machines_remove', { id: SSH.id });
  });

  it('given trusted SSH set, should write it to machines.json and keep the member it names (MESH-SSH)', async () => {
    invoke.mockClear();
    invoke.mockImplementationOnce((() =>
      Promise.resolve({
        id: SSH.id,
        name: 'box',
        ssh_host: 'b',
        member_id: 'M-STUDIO',
        trusted: true,
      })) as unknown as () => Promise<boolean>);
    const machine = await directory().subject.setTrusted(SSH.id, true);
    expect(invoke).toHaveBeenCalledWith('machines_set_trusted', { id: SSH.id, trusted: true });
    expect(machine).toMatchObject({ id: SSH.id, memberId: 'm-studio', trusted: true });
  });

  it('given no roster read yet, should keep every mesh computer snapshot, and prune once it is', () => {
    const snapshots = MachineCheckoutSnapshotStore.inMemory();
    const gone = '7f1c2b3a-1111-4222-8333-944455556666';
    for (const id of [SSH.id, gone, 'm-studio', 'm-left']) snapshots.save(id, { checkouts: [] });
    directory({ loaded: false, snapshots }).subject.retainSnapshots(new Set([SSH.id]));
    // The removed SSH machine goes; the mesh computers are unknown, not gone.
    expect(snapshots.snapshot(gone)).toBeNull();
    expect(snapshots.snapshot('m-studio')).not.toBeNull();
    expect(snapshots.snapshot('m-left')).not.toBeNull();
    directory({ snapshots }).subject.retainSnapshots(new Set([SSH.id, 'm-studio']));
    expect(snapshots.snapshot('m-studio')).not.toBeNull();
    expect(snapshots.snapshot('m-left')).toBeNull();
  });
});
