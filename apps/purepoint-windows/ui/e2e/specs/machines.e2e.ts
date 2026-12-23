// Another machine over the mesh (MESH-ONE): open a project on it through its Home launcher's folder
// picker, then type into a terminal running there. The machine is a second daemon in its own temp
// HOME; the app's daemon joined its mesh before the app started (wdio.conf.ts).

import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { browser, $, expect } from '@wdio/globals';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { workspace } from '../fixtures/paths.ts';
import { agentRow, agentRowSelector, projectRow } from '../fixtures/sidebar.ts';

const echoScript = join(workspace.appDir, 'ui', 'e2e', 'fixtures', 'echo-bytes.mjs');

interface HookWindow {
  __PU_TERMINAL_STATS__?: boolean;
  __puTerminals: { text(agentId: string): string | null };
}

function env(name: string): string {
  const value = process.env[name];
  if (value === undefined) throw new Error(`${name} is not set`);
  return value;
}

async function screenText(agentId: string): Promise<string> {
  return (
    (await browser.execute(
      (id) => (window as unknown as HookWindow).__puTerminals.text(id),
      agentId,
    )) ?? ''
  );
}

describe('Another machine in the mesh', () => {
  const remote = DaemonFixture.existing(env('PU_E2E_REMOTE_ROOT'), 'remote-project');
  const member = env('PU_E2E_REMOTE_MEMBER').toLowerCase();

  before(async () => {
    await expect(projectRow('e2e-project')).toBeDisplayed({ wait: 30_000 });
    await browser.execute(() => {
      (window as unknown as HookWindow).__PU_TERMINAL_STATS__ = true;
    });
  });

  it('given its folder picker, should open a project there', async () => {
    // The machine's + in the sidebar opens its Home launcher, once it is connected.
    const machine = $(`[id="sidebar-row-computer_${member}"]`);
    const add = machine.$('button[aria-label^="New Session on"]');
    await expect(add).toBeExisting({ wait: 60_000 });
    await machine.moveTo();
    await add.click();

    const palette = $('[data-testid="command-palette"]');
    await expect(palette).toBeDisplayed({ wait: 30_000 });
    await palette.$('span=Add Project…').doubleClick();
    const picker = $('[data-testid="remote-folder-picker"]');
    await expect(picker).toBeDisplayed();
    // It starts at that machine's home, listed by its own daemon.
    await expect($('[data-testid="remote-folder-path"]')).toHaveText(remote.home, { wait: 30_000 });
    await $('[data-testid="remote-folder-remote-project"]').click();
    await picker.$('button=Open').click();
    await expect(picker).not.toBeExisting({ wait: 30_000 });

    expect(existsSync(join(remote.projectRoot, '.pu', 'manifest-v2.json'))).toBe(true);
    await expect(projectRow('remote-project')).toBeDisplayed({ wait: 30_000 });
  });

  it('given Settings › Machines & devices, should show it connected', async () => {
    await browser.keys(['Control', ',']);
    const settings = $('[data-testid="settings-view"]');
    await expect(settings).toBeDisplayed();
    await $('[data-testid="settings-section-machines"]').click();
    const row = $(`[data-testid="machines-row-${member}"]`);
    await expect(row).toHaveText(/Connected/, { wait: 60_000 });
    await row.click();
    await expect($(`[data-testid="machines-detail-${member}"]`)).toBeDisplayed();
    await $('[data-testid="settings-close"]').click();
    await settings.waitForExist({ reverse: true });
  });

  it('given a terminal there, should show its output and send it what is typed', async () => {
    const log = join(remote.root, 'echo.log');
    const agentId = await remote.spawnTerminal(`node ${echoScript} echo ${log}`);

    await expect(agentRow(agentId)).toBeExisting({ wait: 60_000 });
    await browser.execute((selector) => {
      document
        .querySelector(selector)
        ?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
    }, agentRowSelector(agentId));
    const pane = $(`[data-testid="terminal-pane"][data-agent-id="${agentId}"] .xterm`);
    await expect(pane).toBeDisplayed({ wait: 30_000 });
    await browser.waitUntil(async () => (await screenText(agentId)).includes('ECHO READY'), {
      timeout: 60_000,
      timeoutMsg: "the other machine's terminal never showed ECHO READY",
    });

    await pane.click();
    await browser.keys(['z']);
    await browser.waitUntil(() => existsSync(log) && readFileSync(log, 'utf8').includes('7a'), {
      timeout: 30_000,
      timeoutMsg: 'the other machine never read the typed key',
    });
    await browser.waitUntil(async () => (await screenText(agentId)).includes('RX 7a'), {
      timeout: 30_000,
      timeoutMsg: 'the echo never came back',
    });
  });
});
