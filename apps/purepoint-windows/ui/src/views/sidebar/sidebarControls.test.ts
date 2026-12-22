/// <reference types="node" />
import { readFileSync } from 'node:fs';
import { URL } from 'node:url';
import { describe, expect, it } from 'vitest';

const stylesheet = './sidebar.css';
const css = readFileSync(new URL(stylesheet, import.meta.url), 'utf8');

/** The selectors of the rules that make a row's + visible. */
const showing = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
  .filter(([, selector = '', body = '']) => {
    return selector.includes('.sidebar-add-button') && /opacity:\s*1\b/.test(body);
  })
  .map(([, selector = '']) => selector);

describe("a sidebar row's +", () => {
  it('given a touchscreen beside a mouse, should follow the primary pointer', () => {
    expect(css).not.toMatch(/any-pointer|any-hover/);
  });

  it('should show only on the hovered, focused or selected row', () => {
    expect(showing.length).toBeGreaterThan(0);
    for (const selector of showing) {
      expect(selector).toContain(":is(:hover, :focus-within, [aria-selected='true'])");
    }
  });
});

describe('touch only (C7.3)', () => {
  const touch = /@media \(hover: none\) \{\n([\s\S]*?)\n\}/.exec(css)?.[1] ?? '';

  it("should keep every row's chevron, in place of its glyph", () => {
    expect(touch).toMatch(
      /\.sidebar-row \.sidebar-disclosure \{\s*opacity: 1;\s*pointer-events: auto;/,
    );
    expect(touch).toMatch(/\[data-disclosure='true'\] \.sidebar-row-glyph \{\s*opacity: 0;/);
  });

  it('should not show the +', () => {
    expect(touch).not.toContain('sidebar-add-button');
  });
});
