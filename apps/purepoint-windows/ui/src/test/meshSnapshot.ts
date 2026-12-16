// A complete `SubscribeMesh` snapshot for tests: the daemon always sends every field (pending
// joins, device sessions, project settings), so a test names only the ones it cares about.

import type { MeshFrame } from '../protocol';

type Snapshot = Extract<MeshFrame, { type: 'snapshot' }>;

export function meshSnapshot(fields: Partial<Omit<Snapshot, 'type'>> = {}): Snapshot {
  return {
    type: 'snapshot',
    members: [],
    pending: [],
    device_sessions: [],
    project_settings: { version: 0, order: [], projects: {} },
    ...fields,
  };
}
