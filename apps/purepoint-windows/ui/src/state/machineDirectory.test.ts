// The machine directory (C41): the other machines in the mesh roster.
import { describe, expect, it, vi } from 'vitest';
import type { Machine } from '../model/machine';
import { TauriMachineDirectory } from './machineState';
import { MachineCheckoutSnapshotStore } from './machineCheckoutSnapshotStore';

const MESH: Machine = { id: 'm-studio', name: 'studio' };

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
    ...(snapshots === undefined ? {} : { snapshots }),
  });
  return { subject, mesh, rosterChanged: () => rosterChanged };
}

describe('TauriMachineDirectory', () => {
  it('given a roster, should load its machines', async () => {
    expect(await directory().subject.load()).toEqual([MESH]);
  });

  it('given a roster change, should reload the machines', () => {
    const d = directory();
    const onChange = vi.fn();
    const stop = d.subject.watch(onChange);
    expect(d.mesh.start).toHaveBeenCalled();
    d.rosterChanged()?.();
    expect(onChange).toHaveBeenCalledTimes(1);
    stop();
    expect(d.rosterChanged()).toBeNull();
  });

  it('given no roster read yet, should keep every snapshot, and prune once it is', () => {
    const snapshots = MachineCheckoutSnapshotStore.inMemory();
    for (const id of ['m-studio', 'm-left']) snapshots.save(id, { checkouts: [] });
    // Not read yet: the machines are unknown, not gone.
    directory({ loaded: false, snapshots }).subject.retainSnapshots(new Set());
    expect(snapshots.snapshot('m-studio')).not.toBeNull();
    expect(snapshots.snapshot('m-left')).not.toBeNull();
    directory({ snapshots }).subject.retainSnapshots(new Set(['m-studio']));
    expect(snapshots.snapshot('m-studio')).not.toBeNull();
    expect(snapshots.snapshot('m-left')).toBeNull();
  });
});
