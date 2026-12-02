import { afterEach, expect, it, vi } from 'vitest';
import { enableTerminalTestHooks } from './terminalTestHooks.ts';

afterEach(() => vi.unstubAllGlobals());

it('installs terminal test hooks only in the document that hosts the terminal probe', () => {
  const startupDocument = {};
  vi.stubGlobal('window', startupDocument);
  expect(enableTerminalTestHooks()).toBe(false);
  expect(startupDocument).toEqual({});

  const terminalDocument = { __puTerminals: { list: () => [] } };
  vi.stubGlobal('window', terminalDocument);
  expect(enableTerminalTestHooks()).toBe(true);
  expect(terminalDocument).toMatchObject({
    __PU_TERMINAL_STATS__: true,
    __PU_OPENER_SPY__: [],
  });
});
