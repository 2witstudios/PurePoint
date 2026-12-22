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
  it('given a touchscreen, should not show on every row (C7.2)', () => {
    expect(css).not.toMatch(/any-pointer|any-hover|hover:\s*none|pointer:\s*coarse/);
  });

  it('should show only on the hovered, focused or selected row', () => {
    expect(showing.length).toBeGreaterThan(0);
    for (const selector of showing) {
      expect(selector).toContain(":is(:hover, :focus-within, [aria-selected='true'])");
    }
  });
});
