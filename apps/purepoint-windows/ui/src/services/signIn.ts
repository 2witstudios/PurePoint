// Where the person's browser comes back to when they sign in to a tool of their own: an address on
// this PC that the backend listens on (`src-tauri/src/sign_in.rs`).
import { invoke } from '@tauri-apps/api/core';

export interface SignInReturn {
  /** Where the sign-in shall send the browser. */
  open(): Promise<string>;
  /** Where the browser went, a secret; null once the person gave up. */
  wait(address: string): Promise<string | null>;
  cancel(address: string): Promise<void>;
}

export const tauriSignInReturn: SignInReturn = {
  open: () => invoke<string>('sign_in_open'),
  wait: (address) => invoke<string | null>('sign_in_wait', { address }),
  cancel: (address) => invoke<null>('sign_in_cancel', { address }).then(() => undefined),
};
