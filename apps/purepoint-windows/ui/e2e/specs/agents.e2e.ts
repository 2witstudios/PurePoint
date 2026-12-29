// The Agents & skills page against the fixture daemon: create a prompt and spawn from it, create a
// `terminal` agent definition, run a two-agent swarm of it, and spawn an agent saved with a role.
// Only `terminal` agents and the scripted Codex server run, so nothing calls a real AI. Each step
// is checked in the UI and in `pu.exe --json` listings.

import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, $, expect } from '@wdio/globals';
import { useScriptedCodex } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import {
  closeLibrary,
  field,
  libraryDetail,
  libraryPage,
  libraryRow,
  newItem,
  openLibrary,
  otherScrollers,
  saveItem,
  writeText,
} from '../fixtures/library.ts';
import { agentRow } from '../fixtures/sidebar.ts';

interface SpyWindow {
  __PU_OPENER_SPY__?: string[];
}

const fixture = DaemonFixture.existing();

async function puJson(args: readonly string[]): Promise<unknown> {
  const { stdout } = await fixture.pu([...args, '--json']);
  return JSON.parse(stdout) as unknown;
}

function names(list: unknown, key: string): string[] {
  const record = list as Record<string, unknown>;
  // Plain list commands answer machine-wide: the array lives on the project
  // section, falling back for any legacy single-list shape.
  const items = Array.isArray(record[key])
    ? record[key]
    : [
        ...((record.global as { name: string }[] | undefined) ?? []),
        ...(((record.projects as Record<string, unknown>[] | undefined)?.[0]?.[key] ?? []) as {
          name: string;
        }[]),
      ];
  return Array.isArray(items) ? items.map((item) => (item as { name: string }).name) : [];
}

/** Click Spawn or Run and return the agent ids the page reports starting. */
async function launch(title: string): Promise<string[]> {
  const button = libraryDetail().$(`button=${title}`);
  await button.waitForClickable();
  await button.click();
  const notice = libraryDetail().$('.library-notice > span');
  await notice.waitForDisplayed({ timeout: 60_000 });
  const text = await notice.getText();
  return text
    .replace(/^Started\s+/, '')
    .split(',')
    .map((id) => id.trim())
    .filter((id) => id !== '');
}

/** The agent `id` as `pu status` reports it, wherever in the listing it is. */
async function reported(id: string): Promise<Record<string, unknown> | null> {
  const left: unknown[] = [await puJson(['status'])];
  while (left.length > 0) {
    const value = left.pop();
    if (value === null || typeof value !== 'object') continue;
    const record = value as Record<string, unknown>;
    if (record.id === id) return record;
    left.push(...Object.values(record));
  }
  return null;
}

async function statusText(): Promise<string> {
  return JSON.stringify(await puJson(['status']));
}

describe('Agents & skills page', () => {
  before(async () => {
    // Nothing here should open a URL; the spy keeps any that does inside the test.
    await browser.execute(() => {
      (window as unknown as SpyWindow).__PU_OPENER_SPY__ = [];
    });
  });

  it('opens and closes by its icon, in the place of the workspaces', async () => {
    const icon = $('[data-action="library"]');
    await openLibrary();
    await expect(icon).toHaveAttribute('aria-current', 'page');
    await expect(libraryRow('pu')).toBeDisplayed({ wait: 30_000 });
    await browser.keys('Escape');
    await expect(libraryPage()).toBeDisplayed();
    await closeLibrary();
    await expect(icon).not.toHaveAttribute('aria-current');
    await expect($('main.detail-column')).toBeDisplayed();
    await openLibrary();
  });

  it('opens a built-in skill read-only, where only the list and the editor scroll', async () => {
    await libraryRow('pu').click();
    await expect(libraryDetail().$('.library-strip-state')).toHaveText('Read only');
    await expect(libraryDetail().$('button=Duplicate to edit')).toBeDisplayed();
    await expect(libraryDetail().$('.cm-content')).toHaveText(expect.stringContaining('name: pu'));
    expect(await otherScrollers()).toEqual([]);
  });

  it('creates a prompt and spawns a terminal agent from it', async () => {
    await openLibrary();
    await newItem('Prompt', 'e2e-prompt', 'e2e-project');
    await field(libraryDetail(), 'Description').setValue('Echo from a prompt');
    await field(libraryDetail(), 'Agent').selectByAttribute('value', 'terminal');
    await writeText('echo from-e2e-prompt');
    await expect(libraryRow('e2e-prompt').$('[aria-label="Unsaved changes"]')).toBeDisplayed();
    await expect(libraryDetail().$('button=Spawn')).toBeDisabled();
    await saveItem();
    await expect(libraryRow('e2e-prompt').$('[aria-label="Unsaved changes"]')).not.toBeExisting();
    await expect(libraryRow('e2e-prompt')).toHaveText(expect.stringContaining('e2e-project'));
    expect(await otherScrollers()).toEqual([]);

    const listed = await puJson(['prompt', 'list']);
    expect(names(listed, 'templates')).toContain('e2e-prompt');

    const [agentId] = await launch('Spawn');
    expect(agentId).toMatch(/\S+/);
    await browser.waitUntil(async () => (await statusText()).includes(String(agentId)), {
      timeout: 30_000,
      timeoutMsg: `pu status never listed ${String(agentId)}`,
    });
    await expect(agentRow(String(agentId))).toBeExisting({ wait: 30_000 });
  });

  it('creates a terminal agent definition', async () => {
    await openLibrary();
    await newItem('Agent', 'e2e-term');
    await field(libraryDetail(), 'Agent type').selectByAttribute('value', 'terminal');
    await expect(field(libraryDetail(), 'Prompt')).not.toBeExisting();
    await field(libraryDetail(), 'Tags').setValue('e2e');
    await saveItem();
    await expect(libraryRow('e2e-term')).toHaveText(expect.stringContaining('Global'));
    const listed = await puJson(['agent', 'list']);
    expect(names(listed, 'agent_defs')).toContain('e2e-term');
  });

  it('runs a two-agent swarm of terminal agents', async () => {
    await openLibrary();
    await newItem('Swarm', 'e2e-pair');
    await field(libraryDetail(), 'Worktrees').click();
    await browser.keys('ArrowDown'); // 2 -> 1
    await expect(field(libraryDetail(), 'Worktrees')).toHaveValue('1');
    await libraryDetail().$('button=Add agent').click();
    await field(libraryDetail(), 'Agent').setValue('e2e-term');
    await field(libraryDetail(), 'Role').setValue('shell');
    await field(libraryDetail(), 'Quantity').click();
    await browser.keys('ArrowUp');
    await expect(field(libraryDetail(), 'Quantity')).toHaveValue('2');
    // Just the roster: a new swarm has no extra terminal per worktree.
    await expect(libraryDetail().$('input[type="checkbox"]')).not.toBeSelected();
    await saveItem();
    const listed = await puJson(['swarm', 'list']);
    expect(names(listed, 'swarm_defs')).toContain('e2e-pair');

    const started = await launch('Run');
    expect(started).toHaveLength(2);
    await browser.waitUntil(
      async () => {
        const status = await statusText();
        return started.every((id) => status.includes(id));
      },
      { timeout: 30_000, timeoutMsg: `pu status never listed ${started.join(', ')}` },
    );
    const status = await puJson(['status']);
    const worktrees =
      (
        status as { projects?: { worktrees?: { name: string; agents: object } }[] }
      ).projects?.flatMap((project) => project.worktrees ?? []) ?? [];
    const worktree = worktrees
      .filter((wt) => started.some((id) => Object.hasOwn(wt.agents, id)))
      .map((wt) => wt.name);
    expect(worktree).toEqual(['e2e-pair-0']);
  });

  it('spawns a saved agent in the role it was saved with', async () => {
    await useScriptedCodex(fixture);
    const roles = join(fixture.projectRoot, '.pu', 'roles');
    await mkdir(roles, { recursive: true });
    await writeFile(join(roles, 'e2e-reader.yaml'), 'permissions: [read]\n');
    await fixture.pu(['role', 'approve', 'e2e-reader', '--yes']);

    await openLibrary();
    await newItem('Agent', 'e2e-in-role', 'e2e-project');
    await field(libraryDetail(), 'Agent type').selectByAttribute('value', 'codex');
    const role = field(libraryDetail(), 'Role');
    await role.$('option[value="e2e-reader"]').waitForExist();
    await role.selectByAttribute('value', 'e2e-reader');
    await writeText('Say hello.');
    await saveItem();

    const [agentId] = await launch('Spawn');
    expect(agentId).toMatch(/^ag-/);
    await browser.waitUntil(async () => (await reported(String(agentId))) !== null, {
      timeout: 30_000,
      timeoutMsg: `pu status never listed ${String(agentId)}`,
    });
    // One that started as Full has no role there.
    expect((await reported(String(agentId)))?.role).toBe('e2e-reader');
  });

  after(async () => {
    await closeLibrary();
    const opened = await browser.execute(
      () => (window as unknown as SpyWindow).__PU_OPENER_SPY__ ?? [],
    );
    expect(opened).toEqual([]);
  });
});
