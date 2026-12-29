// Whether Windows opens PurePoint when the person logs in. Windows keeps that, and the person can
// change it in Windows' own settings too, so it is asked each time and kept nowhere else. The Mac's
// counterpart is `Services/LaunchAtLogin.swift`; the backend's is `launch_at_login.rs`.
import { invoke } from '@tauri-apps/api/core';
import { createStore } from 'zustand/vanilla';
import { browserStorage } from '../state/storage.ts';

export interface LaunchAtLogin {
  readonly on: boolean;
  /** The person turned it off in Windows, and only they can turn it on again, there. */
  readonly disabled: boolean;
}

interface LaunchAtLoginStore {
  /** Null until Windows answered. */
  readonly state: LaunchAtLogin | null;
  readonly failure: string | null;
  /** The failure is that Windows couldn't be asked, which the next answer settles. */
  readonly unread: boolean;
}

/** In older versions the switch only wrote this down, and nothing read it. */
const OLD_KEY = 'PP_launchAtLogin';
type OldChoice = Pick<Storage, 'getItem' | 'removeItem'> | null;

export const launchAtLoginStore = createStore<LaunchAtLoginStore>(() => ({
  state: null,
  failure: null,
  unread: false,
}));

function failed(error: unknown, unread = false): void {
  const failure = error instanceof Error ? error.message : String(error);
  launchAtLoginStore.setState({ failure, unread });
}

/** Asks Windows again. */
export async function refreshLaunchAtLogin(): Promise<void> {
  try {
    const state = await invoke<LaunchAtLogin>('launch_at_login');
    // Why a choice was refused stays readable.
    launchAtLoginStore.setState(({ failure, unread }) => ({
      state,
      failure: unread ? null : failure,
      unread: false,
    }));
  } catch (error) {
    // A refused choice says more than that Windows couldn't be asked again.
    const { failure, unread } = launchAtLoginStore.getState();
    if (failure === null || unread) failed(error, true);
  }
}

export async function chooseLaunchAtLogin(
  on: boolean,
  storage: OldChoice = browserStorage(),
): Promise<void> {
  launchAtLoginStore.setState({ failure: null, unread: false });
  try {
    const state = await invoke<LaunchAtLogin>('launch_at_login_set', { on });
    launchAtLoginStore.setState({ state });
  } catch (error) {
    failed(error);
    // One that failed is tried again at the next start.
    if (on) return;
  }
  // What somebody chooses now replaces that.
  storage?.removeItem(OLD_KEY);
}

export function openStartupApps(): void {
  invoke('launch_at_login_open_settings').catch((error: unknown) => {
    failed(error);
  });
}

/** Does once what somebody chose while the switch did nothing. */
export async function takeOverLaunchAtLogin(storage: OldChoice): Promise<void> {
  if (storage?.getItem(OLD_KEY) === 'true') await chooseLaunchAtLogin(true, storage);
  else storage?.removeItem(OLD_KEY);
}
