// The user's home folder, as the daemon reads it.
import { invoke } from '@tauri-apps/api/core';
import { homeDir } from '@tauri-apps/api/path';

/** The backend's `home_folder` (`%USERPROFILE%`), else Tauri's home folder; null when unknown. */
export async function homeFolder(): Promise<string | null> {
  return (await invoke<string | null>('home_folder')) ?? (await homeDir());
}
