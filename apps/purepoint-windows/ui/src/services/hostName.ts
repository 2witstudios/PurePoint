// This PC's host name (MESH-NAME), from the backend's `host_name`: the name the app shows for it
// outside a mesh. Asked once; null until answered, or when the system names none.
import { invoke } from '@tauri-apps/api/core';
import { createStore } from 'zustand/vanilla';

export const hostNameStore = createStore<{ readonly hostName: string | null }>(() => ({
  hostName: null,
}));

let asked = false;

/** Ask the backend once for the host name. */
export function loadHostName(): void {
  if (asked) return;
  asked = true;
  invoke<string | null>('host_name').then(
    (hostName) => {
      hostNameStore.setState({ hostName: hostName ?? null });
    },
    () => undefined,
  );
}
