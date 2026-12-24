// Point Guard, its navigation row and the sidebar's location filter were removed. The app deletes
// what they saved in Web Storage at start, with the "Name agents automatically" setting
// (`PP_usePointGuardNames`): agents name themselves now. The folder and credential are the
// backend's (`point_guard_cleanup.rs`), and saved layouts drop their Point Guard tabs as they load
// (`withoutPointGuard`).
import type { KeyedStorage } from './channelStorageRemoval.ts';

const PREFIX = 'pointguard.';
const KEYS: ReadonlySet<string> = new Set([
  'PP_pointGuardPlays',
  'PP_pointGuardShowConversations',
  'PP_usePointGuardNames',
  'PurePointPointGuardFolders',
  'purepoint.sidebarLocationFilter.v1',
]);

export function removePointGuardStorage(storage: KeyedStorage | null): void {
  if (storage === null) return;
  const keys = Array.from({ length: storage.length }, (_, index) => storage.key(index));
  for (const key of keys) {
    if (key !== null && (key.startsWith(PREFIX) || KEYS.has(key))) storage.removeItem(key);
  }
}
