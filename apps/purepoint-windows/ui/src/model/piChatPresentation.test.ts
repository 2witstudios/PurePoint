import { expect, test } from 'vitest';
import { activitySummaryParts } from './agentChatTranscript.ts';
import { piChatItems } from './piChatPresentation.ts';
import { makeTranscriptRows } from './piChatDomain.ts';

test('projects native history and live tools into ordinary chat without changing their order', () => {
  const rows = makeTranscriptRows(
    [
      { id: 'u', role: 'user', text: 'Read the fixture' },
      { id: 'result-call-with-hyphens', role: 'toolResult', text: 'contents', activity: 'read' },
      { id: 'a', role: 'assistant', text: '**Done**', error: 'Provider disconnected' },
    ],
    [
      { id: 'call-with-hyphens', name: 'read', state: 'finished', text: '' },
      { id: 'next', name: 'bash', state: 'running', text: 'partial output' },
    ],
  );
  const items = piChatItems(rows, ['Resumed session']);

  expect(items).toMatchObject([
    { id: 'message:u', type: 'user_message', text: 'Read the fixture' },
    {
      id: 'tool:call-with-hyphens',
      type: 'tool',
      category: 'read',
      status: 'completed',
      output: 'contents',
    },
    { id: 'message:a', type: 'assistant_message', text: '**Done**' },
    { id: 'error:a', type: 'notice', level: 'error', text: 'Provider disconnected' },
    {
      id: 'tool:next',
      type: 'tool',
      category: 'execute',
      status: 'running',
      output: 'partial output',
    },
    { id: 'notice:0', type: 'notice', text: 'Resumed session' },
  ]);
});

test('summarizes edits without file targets as tool calls', () => {
  const items = piChatItems(
    makeTranscriptRows(
      [],
      [
        { id: 'first', name: 'edit', state: 'finished', text: 'Changed the first file' },
        { id: 'second', name: 'edit', state: 'finished', text: 'Changed the second file' },
      ],
    ),
    [],
  );

  expect(items).toMatchObject([
    { name: 'edit', category: 'edit' },
    { name: 'edit', category: 'edit' },
  ]);
  expect(activitySummaryParts(items)).toEqual([{ text: 'Used 2 tools' }]);
});
