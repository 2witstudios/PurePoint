// Test helpers for the shell: an AppState that never reaches the backend.
import type { MeshFollower } from '../../services/meshStream.ts';
import { AppState, type AppStorage } from '../../state/appState.ts';

export function makeTestApp(storage: AppStorage | null = null, mesh?: MeshFollower): AppState {
  return new AppState({
    client: { send: () => Promise.resolve({ type: 'ok' }) },
    followsLocalDaemon: false,
    storage,
    startProject: () => undefined,
    ...(mesh === undefined ? {} : { mesh }),
  });
}

/** A `Storage` kept in memory. */
export function memoryStorage(): Storage {
  const items = new Map<string, string>();
  return {
    get length() {
      return items.size;
    },
    clear: () => {
      items.clear();
    },
    getItem: (key) => items.get(key) ?? null,
    key: (index) => [...items.keys()][index] ?? null,
    removeItem: (key) => {
      items.delete(key);
    },
    setItem: (key, value) => {
      items.set(key, value);
    },
  };
}
