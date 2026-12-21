// The project channel was removed. It kept drafts, read marks and seen message IDs under
// `channel.<project>.<suffix>`; the app deletes them once at start.

/** The slice of Web Storage this needs (`localStorage` in the app). */
export interface KeyedStorage {
  readonly length: number;
  key(index: number): string | null;
  removeItem(key: string): void;
}

export function removeChannelStorage(storage: KeyedStorage | null): void {
  if (storage === null) return;
  const keys: string[] = [];
  for (let index = 0; index < storage.length; index += 1) {
    const key = storage.key(index);
    if (key?.startsWith('channel.') === true) keys.push(key);
  }
  for (const key of keys) storage.removeItem(key);
}
