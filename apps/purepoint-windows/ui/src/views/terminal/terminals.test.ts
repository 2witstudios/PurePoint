// Remote terminals' loopback links (Swift `BrowserLinks.handler`, wired in TerminalPaneView).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { configureTerminals, terminalLinkOpener } from './terminals.ts';

afterEach(() => {
  configureTerminals({ machineIdFor: () => undefined, openBrowserLink: () => false });
});

describe('terminalLinkOpener', () => {
  it("opens a remote agent's loopback link in a browser pane of its project", () => {
    const pane = vi.fn(() => true);
    const system = vi.fn();
    configureTerminals({
      machineIdFor: (agentId) => (agentId === 'ag-remote' ? 'm1' : undefined),
      openBrowserLink: pane,
    });
    terminalLinkOpener('ag-remote', system)('http://localhost:3000/');
    terminalLinkOpener('ag-local', system)('http://localhost:3000/');
    terminalLinkOpener('ag-remote', system)('https://example.com/');
    expect(pane.mock.calls).toEqual([['ag-remote', 'http://localhost:3000/']]);
    expect(system.mock.calls).toEqual([['http://localhost:3000/'], ['https://example.com/']]);
  });
});
