// A complete `SubscribeMesh` snapshot for tests: the daemon always sends every field (pending
// joins, device sessions, admins, project settings, this machine's own join), so a test names only the
// ones it cares about.

import type { MeshFrame } from '../protocol';

type Snapshot = Extract<MeshFrame, { type: 'snapshot' }>;

export function meshSnapshot(fields: Partial<Omit<Snapshot, 'type'>> = {}): Snapshot {
  return {
    type: 'snapshot',
    members: [],
    pending: [],
    device_sessions: [],
    admins: [],
    founding: false,
    root_key: false,
    added_admins: false,
    project_settings: { version: 0, order: [], projects: {} },
    joining: null,
    ...fields,
  };
}
