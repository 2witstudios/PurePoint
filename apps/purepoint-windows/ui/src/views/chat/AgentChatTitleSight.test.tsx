// A question that only the person can answer is allowed once the first line of its title and the
// last have each been in view for a moment, in the window in front: the rule of the Mac, iPhone
// and iPad (AgentChatTitleSight in AgentChatControlsTests.swift).
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RuntimeRequest } from '../../protocol';
import { AgentChatRequestCard, SettledRequests } from './AgentChatApprovals.tsx';
import { stubSight } from './stubSight.ts';

const FIRST = '.agent-chat-card-title-first';
const LAST = '.agent-chat-card-title-last';
const HINT = /The question begins further up/;

const asked: RuntimeRequest = {
  id: 'person:rq-1',
  kind: 'tool',
  title: 'Upload the list to files.example',
  detail: 'App: Browser',
  status: 'pending',
  options: [
    { id: 'once', label: 'Allow once', kind: 'allow_once' },
    { id: 'always', label: 'Always', kind: 'allow_always' },
    { id: 'no', label: "Don't allow", kind: 'deny' },
    { id: 'never', label: 'Never', kind: 'deny' },
  ],
};

const onDecide = vi.fn();
const chat = (request: RuntimeRequest) => (
  <SettledRequests requests={[request]} offers={[]}>
    <AgentChatRequestCard
      request={request}
      items={[]}
      root={null}
      isAnswering={false}
      onDecide={onDecide}
      openUrl={vi.fn()}
      loadPlan={() => Promise.resolve(null)}
    />
  </SettledRequests>
);
const button = (name: string) => screen.getByRole('button', { name });
const wait = (ms: number) => {
  act(() => {
    vi.advanceTimersByTime(ms);
  });
};

describe('a question that only the person can answer', () => {
  let sight: ReturnType<typeof stubSight>;
  beforeEach(() => {
    vi.useFakeTimers();
    onDecide.mockClear();
    sight = stubSight();
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const expectAllowed = (is: boolean) => {
    for (const name of ['Allow once', 'Always']) {
      if (is) expect(button(name)).toBeEnabled();
      else expect(button(name)).toBeDisabled();
    }
    // A no never waits.
    for (const name of ["Don't allow", 'Never']) expect(button(name)).toBeEnabled();
  };

  it('should be allowed after both ends of its title were in view for half a second', () => {
    render(chat(asked));
    expectAllowed(false);
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    wait(499);
    expectAllowed(false);
    expect(screen.queryByText(HINT)).toBeNull();
    wait(1);
    expectAllowed(true);
    fireEvent.click(button('Allow once'));
    expect(onDecide).toHaveBeenCalledWith({ option_id: 'once' });
    // What was seen stays seen.
    sight.shows(FIRST, false);
    expectAllowed(true);
  });

  it('should count the ends one after the other, for a title higher than the chat', () => {
    render(chat(asked));
    sight.shows(LAST, true);
    sight.shows(FIRST, false);
    wait(5000);
    expectAllowed(false);
    expect(button('Allow once')).toHaveAccessibleDescription(HINT);
    sight.shows(LAST, false);
    sight.shows(FIRST, true);
    expect(screen.queryByText(HINT)).toBeNull();
    wait(500);
    expectAllowed(true);
  });

  it.each([
    ['the first line', FIRST, LAST],
    ['the last line', LAST, FIRST],
  ])('should not be allowed without %s', (_, missing, there) => {
    render(chat(asked));
    sight.shows(there, true);
    sight.shows(missing, false);
    wait(5000);
    expectAllowed(false);
    // The edge of a line can't be read, and neither can one that only flew by.
    sight.shows(missing, true, 0.5);
    wait(5000);
    expectAllowed(false);
    sight.shows(missing, true);
    wait(400);
    sight.shows(missing, false);
    wait(5000);
    expectAllowed(false);
  });

  it('should not count while the window is behind another', () => {
    sight.inFront(false);
    render(chat(asked));
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    wait(5000);
    expectAllowed(false);
    sight.inFront(true);
    wait(500);
    expectAllowed(true);
  });

  it('should not count while something covers the chat, such as Settings', () => {
    const { container } = render(chat(asked));
    container.setAttribute('inert', '');
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    wait(5000);
    expectAllowed(false);
    container.removeAttribute('inert');
    wait(400);
    expectAllowed(false);
    wait(100);
    expectAllowed(true);
  });

  it('should not count behind a dialog, such as Software Update', () => {
    render(chat(asked));
    const { unmount } = render(<div role="dialog" aria-modal="true" />);
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    wait(5000);
    expectAllowed(false);
    unmount();
    wait(400);
    expectAllowed(false);
    wait(100);
    expectAllowed(true);
  });

  it.each([
    ['title', { title: 'Upload the list to other.example' }],
    ['details', { detail: 'App: Mail' }],
    ['ID', { id: 'person:rq-2' }],
  ])('should start again with another %s', (_, other) => {
    const { rerender } = render(chat(asked));
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    wait(500);
    expectAllowed(true);
    rerender(chat({ ...asked, ...other }));
    expectAllowed(false);
  });

  it('should not take a click for right after its hint came or went', () => {
    render(chat(asked));
    const clicks = () => {
      fireEvent.click(button('Never'));
      return onDecide.mock.calls.length;
    };
    wait(600);
    expect(clicks()).toBe(1);
    sight.shows(FIRST, false);
    expect(clicks()).toBe(1);
    wait(500);
    expect(clicks()).toBe(2);
    sight.shows(FIRST, true);
    sight.shows(LAST, true);
    expect(clicks()).toBe(2);
    wait(500);
    expect(clicks()).toBe(3);
  });

  it('should leave the agents’ own questions as they are', () => {
    render(chat({ ...asked, id: 'rq-1' }));
    expect(button('Allow')).toBeEnabled();
    expect(sight.has(FIRST)).toBe(false);
  });
});
