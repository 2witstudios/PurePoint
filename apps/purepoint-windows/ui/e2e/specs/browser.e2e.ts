import { createServer } from 'node:http';
import { once } from 'node:events';
import { browser, $, expect } from '@wdio/globals';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { agentRow, agentRowSelector } from '../fixtures/sidebar.ts';

describe('Project Browser on this PC', () => {
  const fixture = DaemonFixture.existing();

  it('renders a local page in the browser pane', async function () {
    // Its own budget: with the 90 s connecting wait, the steps can outlast wdio.conf's 120 s.
    this.timeout(240_000);
    // Use an unusual solid color so the test can distinguish the page's JPEG
    // from a blank frame, a connecting overlay, or an error page.
    const page = createServer((_request, response) => {
      response.setHeader('Content-Type', 'text/html; charset=utf-8');
      response.end(
        '<!doctype html><title>Local browser fixture</title>' +
          '<body style="background:#13ca63"><h1>Local browser fixture</h1></body>',
      );
    });
    const listening = once(page, 'listening');
    page.listen(0, '127.0.0.1');
    await listening;
    try {
      const address = page.address();
      if (address === null || typeof address === 'string')
        throw new Error('HTTP server has no port');
      const url = `http://127.0.0.1:${String(address.port)}/`;

      const agent = await fixture.spawnTerminal();
      await expect(agentRow(agent)).toBeExisting({ wait: 30_000 });
      await browser.execute((selector: string) => {
        document
          .querySelector(selector)
          ?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
      }, agentRowSelector(agent));
      await $('[data-testid="pane-tab-bar"] button[aria-label="New Tab"]').click();
      await expect($('[data-testid="command-palette"]')).toBeDisplayed({ wait: 15_000 });
      await browser.keys('Browser'.split(''));
      const row = $('[data-testid="palette-row"][data-highlighted="true"] .palette-row-name');
      await expect(row).toHaveText('Browser', { wait: 15_000 });
      await browser.keys(['Enter']);
      await expect($('[data-testid="browser-pane"]')).toBeDisplayed({ wait: 15_000 });
      // The pane connects once the project's browser has started. A cold start may take up to
      // the daemon's STARTUP_TIMEOUT (90 s, crates/pu-engine/src/browser/mod.rs): usually ~10 s,
      // but a slow runner went past 30 s (MESH-ISSUE.49, run 49448855825).
      await expect($('[data-testid="browser-connecting"]')).not.toBeExisting({ wait: 90_000 });

      const addressField = $('[data-testid="browser-pane"] input[aria-label="Address"]');
      await addressField.setValue(url);
      await browser.keys(['Enter']);
      await browser.waitUntil(
        () =>
          browser.execute(() => {
            const canvas = document.querySelector<HTMLCanvasElement>(
              '[data-testid="browser-canvas"] canvas',
            );
            if (canvas === null) return false;
            const [red = 0, green = 0, blue = 0, alpha = 0] =
              canvas
                .getContext('2d')
                ?.getImageData(Math.floor(canvas.width / 2), Math.floor(canvas.height / 2), 1, 1)
                .data ?? [];
            return red < 45 && green > 170 && blue > 70 && blue < 130 && alpha === 255;
          }),
        { timeout: 30_000, timeoutMsg: 'the pane never drew the green fixture page' },
      );
      const snapshot = await fixture.pu(['browser', 'snapshot']);
      expect(snapshot.stdout).toContain('Local browser fixture');
    } finally {
      page.closeAllConnections();
      await new Promise<void>((resolve, reject) => {
        page.close((error) => {
          if (error === undefined) resolve();
          else reject(error);
        });
      });
    }
  });
});
