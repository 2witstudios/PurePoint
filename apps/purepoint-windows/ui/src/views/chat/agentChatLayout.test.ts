/// <reference types="node" />
import { readFileSync } from 'node:fs';
import { URL } from 'node:url';
import { describe, expect, it } from 'vitest';

const stylesheet = './agentChat.css';

const declaration = (() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(readFileSync(new URL(stylesheet, import.meta.url), 'utf8'));
  const rules = Array.from(sheet.cssRules).filter((rule) => rule instanceof CSSStyleRule);
  return (selector: string, property: string) =>
    rules.findLast((rule) => rule.selectorText === selector)?.style.getPropertyValue(property);
})();

describe('agent chat layout', () => {
  it('fills the pane and centres the reading column, composer and welcome state', () => {
    expect(declaration('.agent-chat', 'height')).toBe('100%');
    expect(declaration('.agent-chat', 'width')).toBe('100%');
    expect(declaration('.agent-chat', 'min-width')).toBe('0px');
    expect(declaration('.agent-chat-columns', 'justify-content')).toBe('center');
    expect(declaration('.agent-chat-column', 'max-width')).toBe('720px');
    expect(declaration('.agent-chat-section', 'flex-direction')).toBe('column');
    expect(declaration('.agent-chat-footer', 'justify-content')).toBe('center');
    expect(declaration('.agent-chat-footer-column', 'max-width')).toBe(
      'var(--pp-agent-chat-content-width)',
    );
    expect(declaration('.agent-chat-welcome', 'align-items')).toBe('center');
  });

  it('draws the header over the transcript, whose rows would cover the overhanging context line', () => {
    expect(declaration('.agent-chat-context-line', 'bottom')).toBe('-5px');
    expect(declaration('.agent-chat-header', 'position')).toBe('relative');
    expect(Number(declaration('.agent-chat-header', 'z-index'))).toBeGreaterThan(0);
  });

  it('keeps the composer toolbar on one row, truncating the chip labels in a narrow pane', () => {
    expect(declaration('.agent-chat-toolbar', 'flex-wrap')).toBe('nowrap');
    expect(declaration('.agent-chat-toolbar', 'min-width')).toBe('0px');
    // Attach, ⚙, send options and Send keep their size; only the chip slots shrink.
    expect(declaration('.agent-chat-toolbar > *', 'flex-shrink')).toBe('0');
    expect(declaration('.agent-chat-toolbar > .agent-chat-chip-slot', 'min-width')).toBe('0px');
    expect(declaration('.agent-chat-chip-slot > button', 'min-width')).toBe('0px');
    expect(declaration('.agent-chat-chip-slot > button', 'overflow')).toBe('hidden');
    // The spacer still takes the free space.
    expect(declaration('.agent-chat-toolbar > .agent-chat-spacer', 'flex-grow')).toBe('1');
    expect(declaration('.agent-chat-chip-label', 'text-overflow')).toBe('ellipsis');
    expect(declaration('.agent-chat-chip-label', 'white-space')).toBe('nowrap');
    expect(declaration('.agent-chat-chip-label', 'overflow')).toBe('hidden');
    // Mode gives way first, then effort, then model (as on macOS).
    const shrink = (slot: string) =>
      Number(declaration(`.agent-chat-toolbar > .agent-chat-chip-slot-${slot}`, 'flex-shrink'));
    expect(shrink('mode')).toBeGreaterThan(shrink('effort'));
    expect(shrink('effort')).toBeGreaterThan(shrink('model'));
    expect(shrink('model')).toBeGreaterThan(0);
  });
});
