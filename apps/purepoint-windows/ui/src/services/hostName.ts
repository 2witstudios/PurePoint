// This PC's host name (MESH-NAME), from the backend's `host_name`: the name the app shows for it
// outside a mesh. Asked once; null until answered, or when the system names none.
import { invoke } from '@tauri-apps/api/core';
import { createStore } from 'zustand/vanilla';

export const hostNameStore = createStore<{ readonly hostName: string | null }>(() => ({
  hostName: null,
}));

let asked = false;

/** Forget the answer, so the next `loadHostName` asks again (tests). */
export function resetHostName(): void {
  asked = false;
  hostNameStore.setState({ hostName: null });
}

/** Ask the backend once for the host name. */
export function loadHostName(): void {
  if (asked) return;
  asked = true;
  invoke<unknown>('host_name').then(
    (hostName) => {
      // Only a name is a name: anything else the backend answers leaves it unknown.
      hostNameStore.setState({ hostName: typeof hostName === 'string' ? hostName : null });
    },
    () => undefined,
  );
}
