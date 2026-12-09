// The sidebar outline's rows (WIN-7.2), by the stable test ids the outline gives them:
// `sidebar-row-<kind>-<name>` (a project by its repository or folder name, a checkout by its
// branch, a worktree by its name, an agent's workspace by its title), and an agent's workspace row
// also by `data-agent-id`.

import { $, browser, expect } from '@wdio/globals';

export function projectRow(name: string) {
  return $(`[data-testid="sidebar-row-project-${name}"]`);
}

/**
 * The project's first checkout row (Local first), where its own actions live (MESH-TREE.1): the
 * row right after the open project row, so a later project's checkouts never match.
 */
export function checkoutRow(projectName: string) {
  return $(`[data-testid="sidebar-row-project-${projectName}"] + [data-kind="project"]`);
}

export function worktreeRow(name: string) {
  return $(`[data-testid="sidebar-row-worktree-${name}"]`);
}

/** The CSS selector of the workspace row whose first pane holds `agentId`. */
export function agentRowSelector(agentId: string): string {
  return `[data-testid^="sidebar-row-agent-"][data-agent-id="${agentId}"]`;
}

export function agentRow(agentId: string) {
  return $(agentRowSelector(agentId));
}

export async function launchTerminalFromWorktree(worktree: string): Promise<void> {
  const row = worktreeRow(worktree);
  await row.moveTo();
  await row.$('button[aria-label="Add"]').click();
  const palette = $('[data-testid="command-palette"]');
  const filter = palette.$('input[aria-label="Filter"]');
  await expect(filter).toBeFocused({ wait: 15_000 });
  await browser.keys('term'.split(''));
  await expect(palette.$('.palette-row-name')).toHaveText('Terminal');
  await browser.keys(['Enter']);
  await expect(palette.$('textarea[aria-label="Prompt"]')).toBeFocused();
  await browser.keys(['Enter']);
}
