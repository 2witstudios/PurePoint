import { browser } from '@wdio/globals';

/**
 * Waits for the app's own page. A session can start while WebView2 still shows its first
 * document; the app's page then replaces it, dropping anything a hook set or selected there
 * (MESH-ISSUE.39, MESH-ISSUE.42). The shell renders `main.detail-column` on its first render.
 */
export async function waitForAppPage(): Promise<void> {
  await browser.waitUntil(
    () =>
      browser.execute(
        () =>
          document.readyState === 'complete' &&
          document.querySelector('main.detail-column') !== null,
      ),
    { timeout: 30_000, timeoutMsg: "the app's page never loaded" },
  );
}
