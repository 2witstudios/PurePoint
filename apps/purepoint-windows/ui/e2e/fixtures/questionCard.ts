// The card of a question in a chat, and whether all of its words can be read.
import { $, browser } from '@wdio/globals';

/** A name of 250 characters without a place to break, whose end can be told from the rest. */
export const LONG = `${`${'w'.repeat(60)}.`.repeat(4)}sample`;

export const card = () => $('[data-testid="agent-chat-request"]');

/**
 * The card's texts that aren't wholly inside it, its buttons and whatever cuts them off, or that
 * aren't drawn at all; and the card itself, if it is wider than the chat.
 */
export const textsOutside = () =>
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
      // For a screen reader only.
      if (text.parentElement?.closest('.agent-chat-sr-only')) continue;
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
