// Settings (WIN-8.11) against the fixture daemon: appearance and the terminal font size apply
// live, a recorded hotkey works once Settings closes, and an All Projects launch arg typed in
// Settings › Agents reaches the daemon's ~/.pu/agent-settings.yaml in the temp HOME. Nothing here
// launches a real AI tool or opens a URL.

import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, $, expect } from '@wdio/globals';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { closeLibrary, libraryPage } from '../fixtures/library.ts';
import { workspace } from '../fixtures/paths.ts';

interface HookWindow {
  __puTerminals: { list(): { agentId: string; fontSize: number | null }[] };
  __PU_OPENER_SPY__?: string[];
}

const fixture = DaemonFixture.existing();
const settings = () => $('[data-testid="settings-view"]');

async function openSettings(): Promise<void> {
  if (await settings().isExisting()) return;
  await browser.keys(['Control', ',']);
  await expect(settings()).toBeDisplayed();
}

async function closeSettings(): Promise<void> {
  await browser.keys('Escape');
  await settings().waitForExist({ reverse: true });
}

async function section(name: string): Promise<void> {
  await $(`[data-testid="settings-section-${name}"]`).click();
}

async function fontSizes(): Promise<(number | null)[]> {
  const rows = await browser.execute(() => (window as unknown as HookWindow).__puTerminals.list());
  return rows.map((row) => row.fontSize);
}

const RUN_KEY = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run';

/** What Windows runs for PurePoint when the person logs in, by its own `reg.exe`. */
function runsAtLogin(): string | null {
  const { status, stdout } = spawnSync('reg', ['query', RUN_KEY, '/v', 'PurePoint'], {
    encoding: 'utf8',
    windowsHide: true,
  });
  return status === 0 ? (/REG_SZ\s+(.+)/.exec(stdout)?.[1]?.trim() ?? null) : null;
}

function setRunsAtLogin(command: string | null): void {
  const args =
    command === null
      ? ['delete', RUN_KEY, '/v', 'PurePoint', '/f']
      : ['add', RUN_KEY, '/v', 'PurePoint', '/d', command.replaceAll('"', '\\"'), '/f'];
  spawnSync('reg', args, { windowsHide: true });
}

describe('Settings', () => {
  before(async () => {
    // Show the fixture's terminal agent, so the font size has a terminal to apply to.
    const row = $('[data-testid^="sidebar-row-agent-"]');
    await row.waitForExist({ timeout: 30_000 });
    await browser.execute(() => {
      document
        .querySelector('[data-testid^="sidebar-row-agent-"]')
        ?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
    });
    await expect($('[data-testid="terminal-pane"] .xterm')).toBeDisplayed({ wait: 30_000 });
    // WebDriver can start before the app replaces the initial WebView document.
    await browser.execute(() => {
      (window as unknown as HookWindow).__PU_OPENER_SPY__ = [];
    });
  });

  it('leaves the caption buttons on top, clear of the dialog', async () => {
    await openSettings();
    const covered = await browser.execute(() => {
      const dialog = document.querySelector('[data-testid="settings-view"]');
      const top = dialog?.getBoundingClientRect().top ?? 0;
      return [...document.querySelectorAll('.caption-button')].filter((button) => {
        const { left, right, y, bottom, height } = button.getBoundingClientRect();
        const hit = document.elementFromPoint((left + right) / 2, y + height / 2);
        return hit !== button || bottom > top;
      }).length;
    });
    expect(covered).toBe(0);
    await closeSettings();
  });

  it('has Windows open the app at login, and shows what Windows has', async () => {
    const before = runsAtLogin();
    setRunsAtLogin(null);
    const toggle = () =>
      $('[data-testid="settings-general"]').$('label*=Launch at login').$('input');
    try {
      await openSettings();
      await section('general');
      await expect(toggle()).toBeEnabled();
      await expect(toggle()).not.toBeSelected();
      await toggle().click();
      await expect(toggle()).toBeSelected();
      expect(runsAtLogin()).toMatch(/^".+\\purepoint-windows\.exe"$/i);
      await closeSettings();

      setRunsAtLogin(null);
      await openSettings();
      await section('general');
      await expect(toggle()).toBeEnabled();
      await expect(toggle()).not.toBeSelected();
      await closeSettings();
    } finally {
      setRunsAtLogin(before);
    }
  });

  it('changes the appearance and the terminal font size live', async () => {
    await openSettings();
    await section('display');
    await $('[role="radio"][data-value="dark"]').click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.documentElement.dataset.theme)) === 'dark',
      { timeoutMsg: 'the app never switched to dark' },
    );
    await $('[role="radio"][data-value="light"]').click();
    await browser.waitUntil(
      async () => (await browser.execute(() => document.documentElement.dataset.theme)) === 'light',
      { timeoutMsg: 'the app never switched to light' },
    );

    const before = await fontSizes();
    expect(before.length).toBeGreaterThan(0);
    expect(before.every((size) => size === 13)).toBe(true);
    await browser.execute(() => {
      document.querySelector<HTMLInputElement>('#settings-terminal-font-size')?.focus();
    });
    await browser.keys(['ArrowRight', 'ArrowRight', 'ArrowRight']);
    await expect($('[data-testid="terminal-font-size-value"]')).toHaveText('16pt');
    await browser.waitUntil(async () => (await fontSizes()).every((size) => size === 16), {
      timeoutMsg: 'the open terminal never took the new font size',
    });
  });

  it('records a new hotkey and runs it', async () => {
    await openSettings();
    await section('hotkeys');
    await $('[data-testid="hotkey-row-navAgents"]').click();
    await expect($('[data-testid="hotkey-row-navAgents"]')).toHaveAttribute(
      'data-recording',
      'true',
    );
    // A chord the terminal keeps is refused.
    await browser.keys(['Control', 'c']);
    await expect($('[data-testid="hotkey-row-navAgents"] [role="status"]')).toHaveText(
      'Ctrl+C is kept for the terminal',
    );
    await browser.keys(['Control', 'Shift', 'y']);
    await expect($('[data-testid="hotkey-keys-navAgents"]')).toHaveText(
      expect.stringMatching(/Ctrl\s*Shift\s*Y/),
    );
    await closeSettings();

    await expect(libraryPage()).not.toBeExisting();
    await browser.keys(['Control', 'Shift', 'y']);
    await expect(libraryPage()).toBeDisplayed();
    await closeLibrary();
  });

  it('gives a section that fits nothing to scroll', async () => {
    await openSettings();
    // Agents has to scroll in this window; About, shown after it, does not.
    await section('agents');
    await section('about');
    const spare = await browser.execute(() => {
      const content = document.querySelector('.settings-content');
      return content === null ? -1 : content.scrollHeight - content.clientHeight;
    });
    expect(spare).toBe(0);
    await closeSettings();
  });

  it('saves an All Projects launch arg through the daemon', async () => {
    await openSettings();
    await section('agents');
    const table = $('[data-testid="agents-machine"]');
    await browser.waitUntil(async () => (await table.getAttribute('disabled')) === null, {
      timeoutMsg: 'the machine settings never loaded',
    });
    const field = table.$('input[aria-label="Arguments claude"]');
    await field.click();
    await field.setValue('--e2e-flag');
    await browser.keys('Enter');

    const file = join(fixture.home, '.pu', 'agent-settings.yaml');
    await browser.waitUntil(
      () => existsSync(file) && readFileSync(file, 'utf8').includes('--e2e-flag'),
      { timeout: 30_000, timeoutMsg: `${file} never got the launch arg` },
    );
    expect(readFileSync(file, 'utf8')).toMatch(/claude:\s*['"]?--e2e-flag/);
    await closeSettings();

    const opened = await browser.execute(() => (window as unknown as HookWindow).__PU_OPENER_SPY__);
    expect(opened).toEqual([]);
  });

  it('says on Computer use what counts for thirdhand here, and how to open its settings', async () => {
    const fakeTool = join(workspace.repoRoot, 'crates/pu-engine/tests/fixtures/fake_mcp.py');
    const add = ['tool', 'add', 'desk', '--', 'python', '-u', fakeTool];
    await fixture.pu([...add, '--speaks', 'new', '--computer']);
    await fixture.pu(['computer', 'ask']);
    await openSettings();
    await section('computerUse');
    const page = $('[data-testid="settings-computer-use"]');
    await expect(page).toHaveText(expect.stringContaining('On this PC itself'));
    await expect(page).toHaveText(expect.stringContaining('only limits count'));
    const command = page.$('.machines-text code');
    await expect(command).toHaveText(expect.stringContaining('thirdhand.exe" settings'));
    await command.scrollIntoView({ block: 'center' });
    await expect(command).toBeDisplayed();
    const pictures = join(workspace.artifactsDir, 'settings');
    await mkdir(pictures, { recursive: true });
    await browser.saveScreenshot(join(pictures, 'computer-use.png'));
    await closeSettings();
    await fixture.pu(['tool', 'remove', 'desk']);
  });
});
