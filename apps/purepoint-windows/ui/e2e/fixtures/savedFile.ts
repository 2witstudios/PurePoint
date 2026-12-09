// Waits for a file the app saves to reach disk. The app saves through ReplaceFileW, and Windows
// refuses opens (EBUSY) for the instant the saved file is swapped in. That is the save in flight,
// not a lock the app keeps (the next spec step writes the same file freely), so a busy read
// counts as "not there yet". The timeout message is built after the wait: an eager read in it
// raced the very save being waited for.

import { readFileSync } from 'node:fs';
import { browser } from '@wdio/globals';

function readWhileSaving(path: string): string | undefined {
  try {
    return readFileSync(path, 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'EBUSY') return undefined;
    throw error;
  }
}

export async function waitForSavedFile(path: string, needle: string, name: string): Promise<void> {
  let onDisk: string | undefined;
  await browser
    .waitUntil(() => (onDisk = readWhileSaving(path))?.includes(needle) ?? false, {
      timeout: 15_000,
    })
    .catch(() => {
      throw new Error(`${name} on disk is ${JSON.stringify(onDisk ?? '(busy at every read)')}`);
    });
}
