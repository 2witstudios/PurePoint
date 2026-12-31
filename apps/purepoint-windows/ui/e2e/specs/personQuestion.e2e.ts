// What only the person can answer, asked for real: the scripted Codex calls a tool through
// PurePoint's own server, the tool asks, and the daemon puts the question into the chat. Nothing
// can be allowed before the title was in view, its first line and its last (AgentChatTitleSight).
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { $, browser, expect } from '@wdio/globals';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { workspace } from '../fixtures/paths.ts';
import { LONG, card, textsOutside } from '../fixtures/questionCard.ts';
import { agentRow } from '../fixtures/sidebar.ts';

const TITLE = `Upload the list to ${LONG}`;
const HINT = 'The question begins further up';
const fakeTool = join(workspace.repoRoot, 'crates/pu-engine/tests/fixtures/fake_mcp.py');

describe('a question that only the person can answer', () => {
  let agentId: string;
  const allow = () => card().$('button=Allow once');
  const picture = (name: string) =>
    browser.saveScreenshot(join(workspace.artifactsDir, 'personQuestion', `${name}.png`));

  const asks = async (about: object) => {
    const mark = { 'dev.purepoint/person-only': { app: 'Browser', ...about } };
    const params = {
      name: 'asker__only_the_person',
      arguments: { says: [TITLE], offers: ['once'], mark },
    };
    await DaemonFixture.current().pu(['send', agentId, `CALL ${JSON.stringify(params)}`]);
    await expect(card()).toHaveText(expect.stringContaining(TITLE));
  };
  /** What the tool was told so far. */
  const yeses = async () =>
    (await $('[data-testid="agent-chat"]').getText()).split('"accept"').length - 1;
  const allowsIt = async () => {
    const before = await yeses();
    await expect(allow()).toBeEnabled();
    await allow().click();
    await card().waitForExist({ reverse: true });
    await browser.waitUntil(async () => (await yeses()) === before + 1, {
      timeoutMsg: 'The yes did not reach the tool.',
    });
  };
  /** Scroll the chat to what matches, or to its end. */
  const goTo = (selector: string | null) =>
    browser.execute((to) => {
      const chat = document.querySelector('.agent-chat-scroll');
      if (chat === null) throw new Error('no chat');
      if (to === null) chat.scrollTop = chat.scrollHeight;
      else document.querySelector(to)?.scrollIntoView({ block: 'center' });
    }, selector);
  const FIRST = '.agent-chat-card-title-first';
  const LAST = '.agent-chat-card-title-last';
  // Longer than a line has to be in view.
  const looks = () => browser.pause(1500);

  before(async () => {
    const add = ['tool', 'add', 'asker', '--', 'python', '-u', fakeTool];
    await DaemonFixture.current().pu([...add, '--speaks', 'new', '--computer']);
    // Without it agents don't get a tool that uses the apps here.
    await DaemonFixture.current().pu(['computer', 'ask']);
    ({ agentId } = await spawnCodexChat(DaemonFixture.current(), 'person-question-fixture'));
    await agentRow(agentId).waitForExist();
    await agentRow(agentId).click();
    await mkdir(join(workspace.artifactsDir, 'personQuestion'), { recursive: true });
  });

  it('shows all of a plan with a long name, and is allowed once all of it was in view', async () => {
    await asks({ plan: [LONG, 'Check it'] });
    await expect(card()).toHaveText(expect.stringContaining('What it will do'));
    await picture('plan');
    expect(await textsOutside()).toEqual([]);
    for (const line of ['.agent-chat-plan-end', LAST, FIRST]) {
      await goTo(line);
      await looks();
    }
    await goTo(null);
    await allowsIt();
  });

  it('is not allowed while its title is out of view, and is once both of its ends were', async () => {
    // Lower than the title, so its ends can't be in view together, and high enough for the hint
    // and the buttons.
    await browser.execute(() => {
      const chat = document.querySelector('.agent-chat-scroll');
      if (!(chat instanceof HTMLElement)) throw new Error('no chat');
      chat.style.flex = 'none';
      chat.style.height = '150px';
    });
    await goTo(null);
    await asks({});
    await expect(card()).toHaveText(expect.stringContaining(HINT));
    await looks();
    await picture('as it arrives');
    await expect(allow()).toBeDisabled();
    await expect(card().$("button=Don't allow")).toBeEnabled();
    // Nobody scrolled, and the hint that came didn't push the buttons out of the chat.
    const below = await browser.execute(() => {
      const bottom = (selector: string) =>
        document.querySelector(selector)?.getBoundingClientRect().bottom ?? NaN;
      return bottom('.agent-chat-approval-buttons') - bottom('.agent-chat-scroll');
    });
    expect(below).toBeLessThanOrEqual(1);

    await goTo(LAST);
    await looks();
    await picture('last line');
    await expect(allow()).toBeDisabled();

    await goTo(FIRST);
    await expect(allow()).toBeEnabled();
    await picture('first line');
    await goTo(null);
    await expect(card()).not.toHaveText(expect.stringContaining(HINT));
    await allowsIt();
  });
});
