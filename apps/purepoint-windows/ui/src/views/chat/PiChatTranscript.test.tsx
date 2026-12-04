import { fireEvent, render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { transcriptSections } from '../../model/agentChatTranscript.ts';
import { makeTranscriptRows } from '../../model/piChatDomain.ts';
import { piChatItems } from '../../model/piChatPresentation.ts';
import { AgentChatTranscript } from './AgentChatTranscript.tsx';

it('shows the full bridge-delivered Pi tool result when opened', () => {
  const output = 'x'.repeat(9000) + '\nEnd of native output.';
  const error = 'The tool exited with status 1.';
  const rows = makeTranscriptRows(
    [{ id: 'result', role: 'toolResult', activity: 'read', text: output, error }],
    [],
  );
  const layoutChanged = vi.fn();
  const { container } = render(
    <AgentChatTranscript
      sections={transcriptSections(piChatItems(rows, []))}
      context={{
        agentName: 'Point Guard',
        root: null,
        turn: undefined,
        now: 0,
        fullToolOutput: true,
        onToolDisclosureChange: layoutChanged,
        loadImage: () => Promise.resolve(null),
      }}
    />,
  );
  fireEvent.click(screen.getByRole('button', { name: /Read 1 file/i }));
  fireEvent.click(screen.getByRole('button', { name: /^Read read/i }));
  const rendered = container.querySelector('pre')?.textContent;
  expect(rendered).toContain('End of native output.');
  expect(rendered?.endsWith(error)).toBe(true);
  expect(rendered?.length).toBe(output.length + error.length + 2);

  // Returning to the same expanded layout still tells the scroll coordinator to try it again.
  fireEvent.click(screen.getByRole('button', { name: /^Read read/i }));
  fireEvent.click(screen.getByRole('button', { name: /^Read read/i }));
  expect(layoutChanged).toHaveBeenCalledTimes(4);
});
