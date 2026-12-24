// The pull request offer (TRIG-2.7) against the fixture daemon and a stand-in for GitHub's CLI
// (fake-gh.cjs): a chat whose branch has an open pull request offers its events once a turn ends.
// Each chat dismisses or takes it, checked with the CLI.
import { $, expect } from '@wdio/globals';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { agentRow } from '../fixtures/sidebar.ts';

const fixture = DaemonFixture.existing();
const chat = () => $('[data-testid="agent-chat"]');
const chip = () => chat().$('.agent-chat-triggers-chip');
const sidebarToggle = () => $('button[aria-label$="Workspace Sidebar"]');
const offer = () => chat().$('[aria-label="PR #702 opened"]');

async function triggerList(agentId: string): Promise<string> {
  return (await fixture.pu(['trigger', 'list', agentId, '--json'])).stdout;
}

/** A chat that has finished a turn, so the daemon looks for its pull request. */
async function openChat(name: string): Promise<string> {
  const { agentId } = await spawnCodexChat(fixture, name);
  await agentRow(agentId).waitForExist();
  await agentRow(agentId).click();
  await expect(chat()).toBeDisplayed();
  // Beside the files sidebar the pane is too narrow for the chip, which is then in ⋯.
  if ((await sidebarToggle().getAttribute('aria-label'))?.startsWith('Hide')) {
    await sidebarToggle().click();
  }
  await expect(chip()).toBeDisplayed();
  await fixture.pu(['send', agentId, 'Start']);
  // The daemon looks every 15 s.
  await offer().waitForDisplayed({ timeout: 60_000 });
  return agentId;
}

describe('A pull request’s offer', () => {
  before(async () => {
    await fixture.openPullRequest({
      number: 702,
      url: 'https://github.com/e2e/project/pull/702',
      title: 'Fix tabs',
    });
  });

  it('adds nothing when dismissed', async () => {
    const agentId = await openChat('offer-dismissed');
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 0 on');
    await offer().$('button[aria-label="Dismiss"]').click();
    await offer().waitForExist({ reverse: true });
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 0 on');
    expect(await triggerList(agentId)).not.toContain('checks_failed');
  });

  it('adds failed checks, reviews and conflicts with one click', async () => {
    const agentId = await openChat('offer-taken');
    await offer().$('button=Subscribe to PR events').click();
    await offer().waitForExist({ reverse: true });
    await expect(chip()).toHaveAttribute('aria-label', 'Triggers, 3 on');
    const list = await triggerList(agentId);
    for (const event of ['checks_failed', 'review', 'conflict']) expect(list).toContain(event);
  });
});
