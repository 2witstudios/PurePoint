// Port of apps/purepoint-macos/purepoint-macos/Models/Machine.swift (WIN-8.14), with the machine's
// status text from State/MachineState.swift.
//
// A machine is another computer in the mesh (C41), which runs its own PurePoint daemon
// (machines.md). The roster lists them (`model/meshMachines.ts`).

import type { MachineConnectionState } from './sidebarItem.ts';
import type { MeshProbeOutcome } from './meshProbe.ts';

/** Another machine in the mesh, from the roster (`model/meshMachines.ts`). */
export interface Machine {
  /** Its member ID (`m-…`), lowercase. */
  readonly id: string;
  readonly name: string;
}

/** One `health` probe (the backend's `machine_probe`, Swift `HealthProbe`). */
export type HealthProbe =
  | { readonly kind: 'running' }
  | { readonly kind: 'incompatible'; readonly version: number }
  /**
   * No answer from the machine (C41): what the probe got instead, for the verdict from the shared
   * table (`meshProbeVerdict`).
   */
  | { readonly kind: 'mesh'; readonly outcome: MeshProbeOutcome };

// MARK: - Status text (Swift `MachineState.statusText`)

export function machineStatusText(state: MachineConnectionState, projectCount: number): string {
  switch (state.kind) {
    case 'disconnected':
      return 'Disconnected';
    case 'connecting':
      return 'Connecting…';
    case 'offline':
      if (state.waitingForNetwork === true) return 'Waiting for network';
      // A mesh refusal's title from the shared table (C43).
      return state.label ?? 'Offline';
    case 'connected':
      switch (state.daemon.kind) {
        case 'running':
          return projectCount === 0
            ? 'Connected'
            : `${String(projectCount)} project${projectCount === 1 ? '' : 's'}`;
        case 'incompatible':
          return `Incompatible (protocol ${String(state.daemon.version)})`;
      }
  }
}

export function connectionStatesEqual(
  a: MachineConnectionState,
  b: MachineConnectionState,
): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'offline' && b.kind === 'offline') {
    return (
      a.reason === b.reason &&
      a.summary === b.summary &&
      a.meshCode === b.meshCode &&
      a.label === b.label &&
      (a.waitingForNetwork ?? false) === (b.waitingForNetwork ?? false)
    );
  }
  if (a.kind === 'connected' && b.kind === 'connected') {
    const [x, y] = [a.daemon, b.daemon];
    if (x.kind === 'incompatible' || y.kind === 'incompatible') {
      return x.kind === 'incompatible' && y.kind === 'incompatible' && x.version === y.version;
    }
    return true;
  }
  return true;
}
