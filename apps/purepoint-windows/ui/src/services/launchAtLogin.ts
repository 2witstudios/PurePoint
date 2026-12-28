// Whether Windows opens PurePoint when the person logs in. Windows keeps that, and the person can
// change it in Windows' own settings too, so it is asked each time and kept nowhere else. The Mac's
// counterpart is `Services/LaunchAtLogin.swift`; the backend's is `launch_at_login.rs`.
import { invoke } from '@tauri-apps/api/core';
import { createStore } from 'zustand/vanilla';

export interface LaunchAtLogin {
  readonly on: boolean;
  /** The person turned it off in Windows, and only they can turn it on again, there. */
  readonly disabled: boolean;
}

interface LaunchAtLoginStore {
  /** Null until Windows answered. */
  readonly state: LaunchAtLogin | null;
  readonly failure: string | null;
}

/** In older versions the switch only wrote this down, and nothing read it. */
const OLD_KEY = 'PP_launchAtLogin';

export const launchAtLoginStore = createStore<LaunchAtLoginStore>(() => ({
  state: null,
  failure: null,
}));

function failed(error: unknown): void {
  launchAtLoginStore.setState({ failure: error instanceof Error ? error.message : String(error) });
}

/** Asks Windows again. */
export async function refreshLaunchAtLogin(): Promise<void> {
  try {
    launchAtLoginStore.setState({ state: await invoke<LaunchAtLogin>('launch_at_login') });
  } catch (error) {
    failed(error);
  }
}

export async function chooseLaunchAtLogin(on: boolean): Promise<void> {
  launchAtLoginStore.setState({ failure: null });
  try {
    const state = await invoke<LaunchAtLogin>('launch_at_login_set', { on });
    launchAtLoginStore.setState({ state });
  } catch (error) {
    failed(error);
  }
}

export function openStartupApps(): void {
  invoke('launch_at_login_open_settings').catch(failed);
}

/** Does once what somebody chose while the switch did nothing. */
export function takeOverLaunchAtLogin(
  storage: Pick<Storage, 'getItem' | 'removeItem'> | null,
): void {
  const chosen = storage?.getItem(OLD_KEY) ?? null;
  if (chosen === null) return;
  storage?.removeItem(OLD_KEY);
  if (chosen === 'true') void chooseLaunchAtLogin(true);
}
