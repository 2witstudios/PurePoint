// What a question is about stays readable: a website or path of 250 characters without a place
// to break wraps inside the card, so its end, which says whose it is, is never out of sight.
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, expect } from '@wdio/globals';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { workspace } from '../fixtures/paths.ts';
import { LONG, card, textsOutside } from '../fixtures/questionCard.ts';
import { agentRow } from '../fixtures/sidebar.ts';

const elicitation = (params: object) => ({ method: 'mcpServer/elicitation/request', params });
const TOOL = { codex_approval_kind: 'mcp_tool_call', persist: ['session', 'always'] };

/** What Codex sends (codex-chat.mjs), and the button that ends the question. */
const QUESTIONS: Record<string, { frames: object[]; no: string }> = {
  title: {
    frames: [
      elicitation({ serverName: 'web', _meta: { ...TOOL, tool_name: LONG }, message: LONG }),
    ],
    no: 'Deny',
  },
  command: {
    frames: [
      {
        method: 'item/commandExecution/requestApproval',
        params: { itemId: 'command', command: `curl ${LONG}`, reason: LONG },
      },
    ],
    no: 'Deny',
  },
  edit: {
    frames: [
      {
        method: 'item/started',
        params: {
          item: {
            id: 'edit',
            type: 'fileChange',
            status: 'inProgress',
            changes: [{ path: LONG, kind: { type: 'add' }, diff: 'one line\n' }],
          },
        },
      },
      { method: 'item/fileChange/requestApproval', params: { itemId: 'edit' } },
    ],
    no: 'Deny',
  },
  'sign-in': {
    frames: [
      elicitation({
        serverName: LONG,
        mode: 'url',
        elicitationId: 'sign-in',
        url: `https://${LONG}/login`,
        message: LONG,
      }),
    ],
    no: 'Decline',
  },
  form: {
    frames: [
      elicitation({
        serverName: LONG,
        mode: 'form',
        message: LONG,
        requestedSchema: {
          type: 'object',
          properties: { where: { type: 'string', title: LONG } },
        },
      }),
    ],
    no: 'Decline',
  },
  choices: {
    frames: [
      {
        method: 'item/tool/requestUserInput',
        params: {
          questions: ['first', 'second'].map((id) => ({
            id,
            header: LONG,
            question: LONG,
            options: [{ label: LONG, description: LONG }],
          })),
        },
      },
    ],
    no: 'Skip',
  },
};

describe('a question about something with a very long name', () => {
  let agentId: string;

  before(async () => {
    ({ agentId } = await spawnCodexChat(DaemonFixture.current(), 'question-card-fixture'));
    await agentRow(agentId).waitForExist();
    await agentRow(agentId).click();
    await mkdir(join(workspace.artifactsDir, 'questionCard'), { recursive: true });
  });

  for (const [name, { frames, no }] of Object.entries(QUESTIONS)) {
    it(`shows all of it inside the card: ${name}`, async () => {
      await DaemonFixture.current().pu(['send', agentId, `ASK ${JSON.stringify(frames)}`]);
      await expect(card()).toHaveText(expect.stringContaining(LONG));
      await browser.saveScreenshot(join(workspace.artifactsDir, 'questionCard', `${name}.png`));
      const outside = await textsOutside();
      // Answered first, so that the next question comes in either case.
      // "Deny" and "Deny and stop" are both called Deny.
      const [answer] = await card().$$(`button=${no}`);
      if (!answer) throw new Error(`Expected a ${no} button`);
      await answer.click();
      await card().waitForExist({ reverse: true });
      expect(outside).toEqual([]);
    });
  }
});
