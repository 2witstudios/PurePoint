import { readFileSync } from 'node:fs';
import { URL } from 'node:url';
import { describe, expect, it } from 'vitest';

const stylesheet = './agentChat.css';

describe('agent chat layout', () => {
  it('fills the pane and centres the reading column, composer and welcome state', () => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(readFileSync(new URL(stylesheet, import.meta.url), 'utf8'));
    const rules = Array.from(sheet.cssRules).filter((rule) => rule instanceof CSSStyleRule);
    const declaration = (selector: string, property: string) =>
      rules.find((rule) => rule.selectorText === selector)?.style.getPropertyValue(property);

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
});
