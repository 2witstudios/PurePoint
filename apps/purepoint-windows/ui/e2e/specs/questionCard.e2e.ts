// What a question is about stays readable: a website or path of 250 characters without a place
// to break wraps inside the card, so its end, which says whose it is, is never out of sight.
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { $, browser, expect } from '@wdio/globals';
import { spawnCodexChat } from '../fixtures/codexChat.ts';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { workspace } from '../fixtures/paths.ts';
import { agentRow } from '../fixtures/sidebar.ts';

const LONG = `${`${'w'.repeat(60)}.`.repeat(4)}sample`;
const card = () => $('[data-testid="agent-chat-request"]');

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

/**
 * The card's texts that aren't wholly inside it, its buttons and whatever cuts them off, or that
 * aren't drawn at all; and the card itself, if it is wider than the chat.
 */
const textsOutside = () =>
  browser.execute(() => {
    const root = document.querySelector('[data-testid="agent-chat-request"]');
    if (!root) return ['no card'];
    const outside: string[] = [];
    const chat = root.closest('.agent-chat-scroll')?.getBoundingClientRect();
    const own = root.getBoundingClientRect();
    if (!chat || own.left < chat.left - 1 || own.right > chat.right + 1) outside.push('the card');
    const texts = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    while (texts.nextNode()) {
      const text = texts.currentNode;
      if ((text.textContent ?? '').trim() === '') continue;
      const boxes: DOMRect[] = [];
      for (let at = text.parentElement; at && root.contains(at); at = at.parentElement) {
        const cuts = getComputedStyle(at).overflow !== 'visible';
        if (at === root || cuts || at.tagName === 'BUTTON') boxes.push(at.getBoundingClientRect());
      }
      const range = document.createRange();
      range.selectNodeContents(text);
      const lines = [...range.getClientRects()];
      const inside =
        lines.length > 0 &&
        lines.every((line) =>
          boxes.every(
            (box) =>
              line.left >= box.left - 1 &&
              line.right <= box.right + 1 &&
              line.top >= box.top - 1 &&
              line.bottom <= box.bottom + 1,
          ),
        );
      if (!inside) {
        outside.push(`${text.parentElement?.className ?? ''}: ${text.textContent ?? ''}`);
      }
    }
    return outside;
  });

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
