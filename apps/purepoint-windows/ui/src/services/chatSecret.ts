// Front end of Point Guard's local chat credential (WIN-9.7): `src-tauri/src/secrets/chat.rs`,
// the Swift PiPairingSecret. The backend saves the desktop chat secret in Windows Credential
// Manager when it binds the managed connection (`pointguard_chat_connection`) and the chat
// socket reads it there (`pointguard_chat_open`). The page can only ask whether one is saved.
import { invoke } from '@tauri-apps/api/core';

import type { PiSecretStore } from './pointGuardChat';

/** The chat's secret store, backed by Credential Manager. */
export const credentialManagerSecrets: PiSecretStore = {
  has: (endpoint) => invoke<boolean>('pointguard_chat_secret_has', { endpoint }),
};
