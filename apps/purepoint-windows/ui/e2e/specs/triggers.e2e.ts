// Triggers against the fixture daemon: a preset made on the Agents & skills page, then a chat's
// own triggers from its header: added, fired by a finished turn, switched off and removed, each
// checked with the CLI.
import { $, browser, expect } from '@wdio/globals';
import {
  closeLibrary,
  libraryDetail,
  libraryRow,
  librarySheet,
  newItem,
  openLibrary,
  saveItem,
} from '../fixtures/library.ts';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { agentRow } from '../fixtures/sidebar.ts';

const fixture = DaemonFixture.existing();
const chat = () => $('[data-testid="agent-chat"]');
const chip = () => chat().$('.agent-chat-triggers-chip');
const popover = () => $('[data-testid="agent-chat-triggers"]');

async function pu(...args: string[]): Promise<string> {
  return (await fixture.pu(args)).stdout;
}

describe('Trigger presets', () => {
  it('creates a preset, lists it and deletes it', async () => {
    await openLibrary();
    await newItem('Trigger preset', 'e2e-tidy');
    await libraryDetail().$('textarea').setValue('Tidy up.');
    await saveItem();
    expect(await pu('trigger', 'preset', 'list', '--json')).toContain('Tidy up.');

    await libraryDetail().$('button=Delete').click();
    await librarySheet().$('button=Delete').click();
    await libraryRow('e2e-tidy').waitForExist({ reverse: true });
    expect(await pu('trigger', 'preset', 'list', '--json')).not.toContain('e2e-tidy');
  });

  after(closeLibrary);
});

describe('A chat’s triggers', () => {
  let agentId: string;

  before(async () => {
    ({ agentId } = await spawnCodexChat(fixture, 'trigger-fixture'));
    await agentRow(agentId).waitForExist();
    await agentRow(agentId).click();
    await expect(chat()).toBeDisplayed();
    // Beside the files sidebar the pane is too narrow for the chip, which is then in ⋯.
    await $('button[aria-label="Hide Workspace Sidebar"]').click();
    await expect(chip()).toBeDisplayed();
  });

  it('adds a trigger that the next finished turn fires', async () => {
    await chip().click();
    await expect(popover()).toHaveText(expect.stringContaining('No triggers yet'));
    await popover().$('button=Add').click();
    await popover().$('button=Turn finishes').click();
    await popover().$('textarea').setValue('Tidy up.');
    await popover().$('label*=Once').click();
    await popover().$('button=Add trigger').click();
    await expect(popover().$('[role="switch"]')).toHaveAttribute('aria-checked', 'true');
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 1 on');
    expect(await pu('trigger', 'list', agentId, '--json')).toContain('Tidy up.');
    await browser.keys('Escape');

    await pu('send', agentId, 'Start');
    await expect(chat()).toHaveText(expect.stringContaining('Sent by trigger: Turn finishes'), {
      wait: 30_000,
    });
    // Once: it switched itself off.
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 0 on', { wait: 30_000 });
  });

  it('switches it on again and removes it', async () => {
    await chip().click();
    await popover().$('[role="switch"]').click();
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 1 on');
    await popover().$('.trigger-row-open').click();
    await popover().$('button=Remove').click();
    await expect(popover()).toHaveText(expect.stringContaining('No triggers yet'));
    expect(await pu('trigger', 'list', agentId, '--json')).not.toContain('Tidy up.');
  });
});
