import { copyFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { $, $$, browser, expect } from '@wdio/globals';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { agentRow } from '../fixtures/sidebar.ts';
import { workspace } from '../fixtures/paths.ts';

const originalPane = '[data-testid="pane-tab-bar"][data-leaf-id="0"]';
const action = (label: string) => $(`${originalPane} button[aria-label="${label}"]`);
const chat = () => $('[data-testid="agent-chat"]');
const panes = () => $$('[data-testid="pane-cell"]');
const palette = () => $('[data-testid="command-palette"]');

async function expectPaneAction(label: string): Promise<void> {
  const button = action(label);
  await expect(button).toBeDisplayed();
  await expect(button).toBeClickable();
  expect(
    await browser.execute((name) => {
      const element = document.querySelector<HTMLElement>(
        `[data-testid="pane-tab-bar"][data-leaf-id="0"] button[aria-label="${name}"]`,
      );
      if (!element) return false;
      const rect = element.getBoundingClientRect();
      const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
      return element.contains(hit) && element.querySelector('svg') !== null;
    }, label),
  ).toBe(true);
}

async function clickPaneAction(label: string): Promise<void> {
  await expectPaneAction(label);
  await action(label).click();
  await expect(palette()).toBeDisplayed();
  await browser.keys('Escape');
  await expect(palette()).not.toBeDisplayed();
}

async function drag(handle: WebdriverIO.Element, dx: number, dy: number): Promise<void> {
  const { x, y } = await handle.getLocation();
  const { width, height } = await handle.getSize();
  const centerX = Math.round(x + width / 2);
  const centerY = Math.round(y + height / 2);
  await browser.performActions([
    {
      type: 'pointer',
      id: 'mouse',
      parameters: { pointerType: 'mouse' },
      actions: [
        { type: 'pointerMove', origin: 'viewport', duration: 0, x: centerX, y: centerY },
        { type: 'pointerDown', button: 0 },
        {
          type: 'pointerMove',
          origin: 'viewport',
          duration: 200,
          x: centerX + dx,
          y: centerY + dy,
        },
        { type: 'pointerUp', button: 0 },
      ],
    },
  ]);
  await browser.releaseActions();
}

async function checkSidebarWidths(state: 'fresh' | 'active' | 'reopened'): Promise<void> {
  const showSidebar = $('button[aria-label="Show Workspace Sidebar"]');
  if (await showSidebar.isExisting()) await showSidebar.click();
  const resizer = $('[aria-label="Resize workspace sidebar"]');
  // TEMPORARY diagnostics for the drag landing point (quiet-scrollbars PR).
  const probe = await browser.execute(() => {
    const resizer = document.querySelector('[aria-label="Resize workspace sidebar"]');
    if (!resizer) return 'no resizer';
    const rect = resizer.getBoundingClientRect();
    const center = {
      x: Math.round(rect.x + rect.width / 2),
      y: Math.round(rect.y + rect.height / 2),
    };
    const hit = document.elementFromPoint(center.x, center.y);
    return JSON.stringify({
      rect: { x: rect.x, w: rect.width },
      center,
      hit:
        hit === null
          ? null
          : `${hit.tagName}.${[...hit.classList].join('.')}[aria-label=${hit.getAttribute('aria-label') ?? ''}]`,
      hitIsResizer: hit === resizer || (hit !== null && resizer.contains(hit)),
    });
  });
  console.log(`QS-PROBE ${state}: ${probe}`);
  await drag(await resizer, 240, 0);
  const strip = $(originalPane);
  const originalWidth = (await strip.getSize()).width;
  const probe2 = await browser.execute(() => {
    const resizer = document.querySelector('[aria-label="Resize workspace sidebar"]');
    if (!resizer) return 'no resizer';
    const rect = resizer.getBoundingClientRect();
    return JSON.stringify({ rect: { x: rect.x, w: rect.width } });
  });
  console.log(`QS-PROBE ${state} after first drag: ${probe2}`);
  await drag(await resizer, -240, 0);
  expect((await strip.getSize()).width).toBeLessThan(originalWidth);
  await expectPaneAction('Split Below');
  await expectPaneAction('New Tab');
  const artifactDir = join(workspace.artifactsDir, 'chatPane');
  await mkdir(artifactDir, { recursive: true });
  await browser.saveScreenshot(join(artifactDir, `${state}-codex-narrow.png`));
  await $('button[aria-label="Hide Workspace Sidebar"]').click();
  await expect(showSidebar).toBeDisplayed();
  await expectPaneAction('Split Below');
  await expectPaneAction('New Tab');
}

describe('pane controls above a Codex chat', () => {
  const fixture = () => DaemonFixture.current();
  let agentId: string;
  let separateId: string;
  let worktreeId: string;

  before(async () => {
    const script = fileURLToPath(new URL('../fixtures/codex-chat.mjs', import.meta.url));
    separateId = await fixture().spawnWorktreeTerminal('chat-pane-fixture');
    const peer = await fixture().pu(['status', '--agent', separateId, '--json']);
    const worktree = /"worktree_id"\s*:\s*"([^"]+)"/.exec(peer.stdout)?.[1];
    if (!worktree) throw new Error('Expected the worktree of the separate fixture agent');
    worktreeId = worktree;
    const fixtureDirectory = join(fixture().projectRoot, '.pu', 'worktrees', worktreeId, '.pu');
    await mkdir(fixtureDirectory, { recursive: true });
    await copyFile(script, join(fixtureDirectory, 'codex-chat.mjs'));
    // The command parser accepts a quoted Windows executable and whitespace-delimited arguments.
    const command = `"${process.execPath.replaceAll('\\', '/')}" .pu/codex-chat.mjs`;
    await writeFile(
      join(fixture().projectRoot, '.pu', 'config.yaml'),
      [
        'agents:',
        '  fixture-codex:',
        '    name: Fixture Codex',
        `    command: ${JSON.stringify(command)}`,
        '    driver: codex',
        '    mode: chat',
      ].join('\n'),
    );
    const { stdout } = await fixture().pu([
      'spawn',
      '--worktree',
      worktreeId,
      '--agent',
      'fixture-codex',
      '--chat',
      '--json',
    ]);
    const match = /"(?:agent_id|id)"\s*:\s*"([^"]+)"/.exec(stdout);
    if (!match?.[1]) throw new Error(`Expected a fixture agent ID: ${stdout}`);
    agentId = match[1];
    await agentRow(agentId).waitForExist();
    await agentRow(agentId).click();
  });

  it('shows New Tab and Split when a fresh chat is narrowed or the sidebar is hidden', async () => {
    await expect(chat()).toHaveText(expect.stringContaining('What are we working on?'));
    await expect(action('Split Right')).toBeDisplayed();
    await checkSidebarWidths('fresh');
    const priorTabs = await $$('[data-testid="pane-tab"]').length;
    await clickPaneAction('New Tab');
    expect(await $$('[data-testid="pane-tab"]').length).toBe(priorTabs + 1);
    await $('[data-testid="pane-tab"][data-surface-id="0"]').click();
    await expect(chat()).toBeDisplayed();
  });

  it('restores an existing chat with its separate pane, tab order and selection', async () => {
    await fixture().pu(['send', agentId, 'Check workspace controls']);
    await expect(chat()).toHaveText(expect.stringContaining('Saved chat fixture reply'));
    await checkSidebarWidths('active');
    // A focused run starts from the welcome fixture without the preceding test's tab.
    if ((await $$('[data-testid="pane-tab"]').length) === 1) {
      await clickPaneAction('New Tab');
      await $('[data-testid="pane-tab"][data-surface-id="0"]').click();
    }
    await expect(action('New Tab')).toBeDisplayed();
    await browser.saveScreenshot(join(workspace.artifactsDir, 'chatPane', 'active-codex.png'));
    const priorPanes = await panes().length;
    await clickPaneAction('Split Below');
    expect(await panes().length).toBe(priorPanes + 1);
    await expect(chat()).toBeDisplayed();
    const divider = $('[data-testid="pane-divider"]');
    await drag(await divider, 0, 50);
    await browser.waitUntil(async () => Number(await divider.getAttribute('aria-valuenow')) > 54);
    const ratio = await divider.getAttribute('aria-valuenow');
    await $('[data-testid="pane-tab"][data-surface-id="0"]').click();

    const layoutPath = join(fixture().projectRoot, '.pu', 'workspaces.json');
    await browser.waitUntil(async () => {
      const text = await readFile(layoutPath, 'utf8').catch(() => '');
      if (text === '') return false;
      const document = JSON.parse(text) as {
        workspaces: Array<{
          id: string;
          worktreeId: string;
          tree: {
            type: string;
            axis?: string;
            ratio?: number;
            first?: { activeTabId: number; tabs: Array<{ id: number; agentId?: string }> };
            second?: { tabs: Array<{ agentId?: string }> };
            tabs?: Array<{ agentId?: string }>;
          };
        }>;
      };
      const saved = document.workspaces.find(({ id }) => id === `ws-${agentId}`);
      if (
        saved?.tree.type !== 'split' ||
        saved.tree.axis !== 'horizontal' ||
        Math.round((saved.tree.ratio ?? 0) * 100) !== Number(ratio) ||
        saved.tree.first?.activeTabId !== 0
      )
        return false;
      expect(saved.worktreeId).toBe(worktreeId);
      expect(saved.tree.first.tabs.map(({ id }) => id)).toEqual([0, 1]);
      const tabs = [...saved.tree.first.tabs, ...(saved.tree.second?.tabs ?? [])];
      expect(tabs.some(({ agentId }) => agentId === separateId)).toBe(false);
      const peer = document.workspaces.find(({ id }) => id === `ws-${separateId}`);
      expect(peer?.worktreeId).toBe(worktreeId);
      expect(peer?.tree.tabs?.[0]?.agentId).toBe(separateId);
      return true;
    });
    await browser.reloadSession();
    await agentRow(agentId).waitForExist();
    await agentRow(agentId).click();
    await expect(chat()).toHaveText(expect.stringContaining('Saved chat fixture reply'));
    expect(await panes().length).toBe(priorPanes + 1);
    await expect($('[data-testid="pane-divider"]')).toHaveAttribute('aria-valuenow', ratio ?? '');
    const restored = await $$(`${originalPane} [data-testid="pane-tab"]`);
    expect(await restored.map((tab) => tab.getAttribute('data-surface-id'))).toEqual(['0', '1']);
    const [selected] = restored;
    if (!selected) throw new Error('Expected the original chat tab after reopening the workspace');
    await expect(selected).toHaveAttribute('aria-selected', 'true');
    await expect(agentRow(separateId)).toBeDisplayed();
    await checkSidebarWidths('reopened');
    await browser.saveScreenshot(
      join(workspace.artifactsDir, 'chatPane', 'reopened-workspace.png'),
    );
  });
});
