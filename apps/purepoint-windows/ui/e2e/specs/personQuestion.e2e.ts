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
  const allowsIt = async () => {
    await expect(allow()).toBeEnabled();
    await allow().click();
    await card().waitForExist({ reverse: true });
    // The yes reached the tool.
    await expect($('[data-testid="agent-chat"]')).toHaveText(expect.stringMatching(/"accept"/));
  };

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

  it('shows all of a plan with long names, and is allowed once all of it was in view', async () => {
    await asks({ plan: [LONG, LONG] });
    await expect(card()).toHaveText(expect.stringContaining('What it will do'));
    await picture('plan');
    expect(await textsOutside()).toEqual([]);
    await allowsIt();
  });

  it('is not allowed while its title is out of view, and is once both of its ends were', async () => {
    const inChat = (to: 'first' | 'last' | 'end') =>
      browser.execute((where) => {
        const chat = document.querySelector('.agent-chat-scroll');
        if (!(chat instanceof HTMLElement)) throw new Error('no chat');
        // Lower than the title: its ends can't be in view together.
        chat.style.flex = 'none';
        chat.style.height = '60px';
        const line = document.querySelector(`.agent-chat-card-title-${where}`);
        if (line) line.scrollIntoView({ block: 'center' });
        else chat.scrollTop = chat.scrollHeight;
      }, to);
    await inChat('end');
    await asks({});
    await inChat('end');
    await expect(card()).toHaveText(expect.stringContaining(HINT));
    // Longer than an end has to be in view.
    await browser.pause(1500);
    await expect(allow()).toBeDisabled();
    await expect(card().$("button=Don't allow")).toBeEnabled();

    await inChat('last');
    await browser.pause(1500);
    await picture('last line');
    await expect(allow()).toBeDisabled();

    await inChat('first');
    await expect(allow()).toBeEnabled();
    await picture('first line');
    await inChat('end');
    await expect(card()).not.toHaveText(expect.stringContaining(HINT));
    await allowsIt();
  });
});
