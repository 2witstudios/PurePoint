// Text added to a chat's message box from a simulator pane: after what is typed, never sent.
import { afterEach, describe, expect, it } from 'vitest';
import { clearHandedDraft, handedDraft } from './chatDraftHandoff';
import { addToChatDraft, chatUsedAt, noteChatUsed, onChatDraftAddition } from './chatDrafts';

afterEach(() => {
  clearHandedDraft('ag-1');
});

describe('chatDrafts', () => {
  it('gives the text to an open composer', () => {
    const got: string[] = [];
    const stop = onChatDraftAddition('ag-1', (text) => got.push(text));
    addToChatDraft('ag-1', 'On X: button.');
    stop();
    expect(got).toEqual(['On X: button.']);
    expect(handedDraft('ag-1')).toBeNull();
  });

  it('keeps it for a chat that is not open, each on its own line', () => {
    addToChatDraft('ag-1', 'On X: button.');
    addToChatDraft('ag-1', 'On X: image.');
    expect(handedDraft('ag-1')).toBe('On X: button.\nOn X: image.\n');
  });

  it('remembers when each chat had the focus', () => {
    expect(chatUsedAt('ag-2')).toBeNull();
    noteChatUsed('ag-2', 42);
    expect(chatUsedAt('ag-2')).toBe(42);
  });
});
