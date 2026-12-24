import { mkdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { $, $$, browser, expect } from '@wdio/globals';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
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
  await drag(await resizer, 240, 0);
  const strip = $(originalPane);
  const originalWidth = (await strip.getSize()).width;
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
    ({ agentId, separateId, worktreeId } = await spawnCodexChat(fixture(), 'chat-pane-fixture'));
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
