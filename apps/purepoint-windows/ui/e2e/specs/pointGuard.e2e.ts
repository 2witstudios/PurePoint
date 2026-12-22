// Point Guard (WIN-8.13, WIN-9.5) against the app-managed runtime in development mode
// (`PUREPOINT_POINTGUARD_DEV=1`: the repo's bridge on the system node) in the spec's temp
// profile, with Pi answering from the loopback fixture provider (fixtures/fakeProvider.ts):
// open Point Guard, send a message and see the streamed reply (the bridge sends it whole once it
// settles, with a typing indicator meanwhile), queue a second behind a long
// reply, Stop (the queued one comes back for restore), then relaunch and find the draft again.
// No real AI provider is called and nothing leaves the machine.

import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { browser, $, $$, expect } from '@wdio/globals';
import { workspace } from '../fixtures/paths.ts';

const chat = () => $('[data-testid="pg-chat"]');
const composer = () => $('[data-testid="pg-composer-input"]');
const assistantMessages = () => $$('[data-testid="agent-chat-section"] .agent-chat-text');

async function capture(name: string): Promise<void> {
  const dir = join(workspace.artifactsDir, 'point-guard-presentation');
  mkdirSync(dir, { recursive: true });
  await browser.saveScreenshot(join(dir, name + '.png'));
}

async function waitConnected(timeout = 240_000): Promise<void> {
  await $('.pg-connection-dot[data-connected="true"]').waitForExist({
    timeout,
    timeoutMsg: 'Point Guard never connected (is the dev runtime built?)',
  });
}

async function openPointGuard(): Promise<void> {
  const nav = $('[data-testid="sidebar-nav-dashboard"]');
  await nav.waitForExist({ timeout: 30_000 });
  await nav.click();
  await expect(chat()).toBeDisplayed({ wait: 30_000 });
}

async function type(text: string): Promise<void> {
  await composer().click();
  await composer().setValue(text);
}

async function lastAssistantText(): Promise<string> {
  const messages = await assistantMessages();
  const last = messages.at(-1);
  return last === undefined ? '' : await last.getText();
}

describe('Point Guard', () => {
  it('opens Point Guard on the court and connects to the managed runtime', async function () {
    this.timeout(300_000);
    await openPointGuard();
    await waitConnected();
    await expect($('[data-testid="pg-court"]')).toBeDisplayed();
    await expect($('[data-testid="pg-play-0"]')).toHaveText(expect.stringContaining('Catch me up'));
  });

  it('sends a message and shows the streamed reply when it settles', async () => {
    await type('Hello fixture');
    await browser.execute(() => {
      const surface = document.querySelector('[data-testid="pg-composer"]');
      const transfer = new DataTransfer();
      transfer.items.add(new File(['Fixture attachment'], 'fixture.txt', { type: 'text/plain' }));
      surface?.dispatchEvent(
        new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: transfer }),
      );
    });
    const attachment = $('[data-testid="attachment-chip"]');
    await expect(attachment).toHaveText(expect.stringContaining('fixture.txt'));
    await browser.keys('Enter');
    await expect(attachment).not.toBeExisting();
    await expect($('[data-testid="agent-chat-user"]')).toHaveText(
      expect.stringContaining('Hello fixture'),
      { wait: 30_000 },
    );
    await browser.waitUntil(
      async () => (await lastAssistantText()).includes('streamed from the loopback provider.'),
      { timeout: 60_000, timeoutMsg: 'the fixture reply never arrived' },
    );
    await expect($('[data-testid="pg-send"]')).toBeExisting({ wait: 30_000 });
    await capture('bundled-pi');
  });

  it('works on a long reply, queues a second message and stops both', async () => {
    const replies = (await assistantMessages()).length;
    await type('Answer slowly please');
    await browser.keys('Enter');
    // The bridge withholds a reply until it settles; meanwhile the transcript shows Point Guard
    // typing and the composer offers Stop.
    await expect($('[aria-label="Point Guard is typing"]')).toBeDisplayed({ wait: 30_000 });
    await expect($('[data-testid="pg-stop"]')).toBeDisplayed();
    expect((await assistantMessages()).length).toBe(replies);

    await type('Queued follow-up');
    await $('[aria-label="Send options"]').click();
    await $('[role="menuitem"]=Send after reply').click();
    await expect($('[data-testid="pg-queued"]')).toHaveText('Queued · 1', { wait: 20_000 });
    await $('[data-testid="pg-queued"] button').click();
    await expect($('[aria-label="Queued messages"]')).toHaveText(
      expect.stringContaining('Queued follow-up'),
    );
    await capture('bundled-pi-running-and-queued');

    await $('[data-testid="pg-stop"]').click();
    await expect($('[data-testid="pg-send"]')).toBeExisting({ wait: 30_000 });
    await expect($('[data-testid="pg-queued"]')).not.toBeExisting({ wait: 20_000 });
    // Stop cancelled the queued message; it is offered back for restore, never sent.
    const receipt = $('[data-testid="pg-receipt"]');
    await expect(receipt).toHaveText(expect.stringContaining('Queued follow-up'), { wait: 20_000 });
    await expect(receipt.$('button=Restore')).toBeDisplayed();
    expect(await lastAssistantText()).not.toContain('slow part 60.');
  });

  it('restores a queued draft only after resuming its original Pi session from the rail', async () => {
    const newChat = $('[data-testid="pg-new-chat"]');
    await newChat.click();
    await expect($('[data-testid="pg-court"]')).toBeDisplayed();
    const receipt = $('[data-testid="pg-receipt"]');
    await expect(receipt).toHaveText(expect.stringContaining('Queued follow-up'));
    await expect(receipt.$('button=Restore')).not.toBeExisting();
    await expect(receipt.$('button=Dismiss')).toBeDisplayed();

    const rail = $('[data-testid="pg-conversations"]');
    if (!(await rail.isDisplayed())) {
      await $('[aria-label="Show conversations"]').click();
    }
    const firstSession = await browser.waitUntil(
      async () => {
        const entries = await rail.$$('.pg-conversation-row');
        for (const entry of entries) {
          if ((await entry.getText()).includes('Hello fixture')) return entry;
        }
        return false;
      },
      { timeoutMsg: 'The previous Pi session did not appear in the rail' },
    );
    await firstSession.click();
    await browser.waitUntil(
      async () => {
        for (const message of await $$('[data-testid="agent-chat-user"]')) {
          if ((await message.getText()).includes('Hello fixture')) return true;
        }
        return false;
      },
      { timeoutMsg: 'The resumed Pi session did not display its original prompt' },
    );
    await expect(firstSession).toHaveAttribute('aria-current', 'true');
    await expect(receipt).toHaveText(expect.stringContaining('Queued follow-up'));
    await receipt.$('button=Restore').click();
    await expect(composer()).toHaveValue('Queued follow-up');
    await expect(receipt).not.toBeExisting();
  });

  it('uses the ordinary renderer when the owner selects an ACP backend', async () => {
    await browser.keys(['Control', ',']);
    const settings = $('[data-testid="settings-view"]');
    await expect(settings).toBeDisplayed();
    await $('[data-testid="settings-section-pointGuard"]').click();
    const backend = $('form:has(select[aria-label="Point Guard backend"])');
    await backend.$('select').selectByAttribute('value', 'custom');
    await backend.$('input[required]').setValue(process.execPath);
    await backend
      .$('textarea')
      .setValue(join(workspace.appDir, 'ui', 'e2e', 'fixtures', 'pointGuardAdapter.mjs'));
    const apply = backend.$('button[type="submit"]');
    await apply.click();
    await expect(apply).toBeEnabled();
    await browser.keys('Escape');
    await settings.waitForExist({ reverse: true });

    const field = $('[data-testid="agent-chat-composer"] textarea');
    await expect(field).toBeDisplayed();
    await field.setValue('Hello fixture');
    await field.click();
    await browser.keys('Enter');
    await browser.waitUntil(
      async () => (await lastAssistantText()).includes('streamed from the loopback provider.'),
      { timeout: 60_000, timeoutMsg: 'the ACP fixture reply never arrived' },
    );
    await capture('acp-ordinary-chat');
  });

  // TODO(WIN-9.5): the harness cannot relaunch through Point Guard's quit gate. Closing the
  // window while the managed runtime runs goes through the gate (stop while idle, WIN-9.3), which
  // prevents the close and exits the app itself, so tauri-driver loses its session ("invalid
  // session id") and `reloadSession` times out. What the case would check is now guaranteed by
  // `PiChatModel.saveDraft`: every draft edit is written to localStorage at once (not on the
  // coalesced writer's timer), so no draft write is pending when the gate exits the app. The
  // recovery across the bridge's per-launch port is covered by piChat.test.ts "given a relaunch
  // onto a new managed port should recover the draft", and the immediate write by "given a quit
  // right after typing should already have the draft in storage".
  it.skip('recovers the draft after a relaunch', async function () {
    this.timeout(300_000);
    await type('A draft that survives a relaunch');
    // The draft reaches localStorage on the keystroke; WebView2 commits it to disk within about
    // five seconds, and the relaunch ends the app without a shutdown.
    await browser.pause(8000);
    await browser.reloadSession();
    await openPointGuard();
    await waitConnected();
    await browser.waitUntil(
      async () => (await composer().getValue()) === 'A draft that survives a relaunch',
      { timeout: 30_000, timeoutMsg: 'the draft was not recovered after the relaunch' },
    );
  });
});
