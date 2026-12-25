// A terminal that appears by itself (its agent just arrived) never takes the keyboard from a
// field the person is typing in outside the panes, such as the sidebar's rename.
import { act, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { TerminalHost } from './terminals';
import { TerminalPane } from './TerminalPane';

function fakeHost() {
  const element = document.createElement('div');
  const view = {
    element,
    mount: (container: HTMLElement) => {
      container.appendChild(element);
    },
    park: vi.fn(),
    focus: vi.fn(),
  };
  const host = {
    cache: { acquire: () => view, release: vi.fn() },
    parking: document.createElement('div'),
  } as unknown as TerminalHost;
  return { host, view };
}

async function nextFrame() {
  await act(async () => {
    await new Promise((resolve) => requestAnimationFrame(resolve));
  });
}

afterEach(() => {
  document.body.innerHTML = '';
});

describe('TerminalPane', () => {
  it('takes focus when it appears with nothing else typed into', async () => {
    const { host, view } = fakeHost();
    render(
      <div className="pane-grid">
        <TerminalPane agentId="ag-1" host={host} />
      </div>,
    );
    await nextFrame();
    expect(view.focus).toHaveBeenCalled();
  });

  it('leaves the keyboard with the sidebar’s rename field when it appears meanwhile', async () => {
    const rename = document.createElement('input');
    rename.className = 'sidebar-rename';
    document.body.appendChild(rename);
    rename.focus();
    const { host, view } = fakeHost();
    render(
      <div className="pane-grid">
        <TerminalPane agentId="ag-1" host={host} />
      </div>,
    );
    await nextFrame();
    expect(view.focus).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(rename);
  });
});
