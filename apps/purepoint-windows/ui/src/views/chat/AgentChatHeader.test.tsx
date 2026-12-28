// The header at each width and its context line (Swift AgentChatHeaderBar): the row never wraps,
// items shorten and move into ⋯, and the bottom border shows the context in use.
import { fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { NEVER_ASK } from '../../model/computerUse.ts';
import type { ChatComputer } from '../../state/chatComputer.ts';
import { contextLine } from '../../model/agentChatSession.ts';
import type { ChatStatus } from '../../model/agentChatSession.ts';
import type { BackgroundTask } from '../../protocol';
import { AgentChatHeader, type UsagePopoverData } from './AgentChatHeader.tsx';
import { AgentChatMoreMenu } from './AgentChatMore.tsx';
import { AgentChatCompactionRow, AgentChatTranscript } from './AgentChatTranscript.tsx';
import type { TranscriptContext } from './AgentChatTranscript.tsx';

const realResizeObserver = globalThis.ResizeObserver;

/** Lay the header out at `width`: jsdom has no layout. */
function atWidth(width: number) {
  globalThis.ResizeObserver = class {
    private readonly callback: ResizeObserverCallback;
    constructor(callback: ResizeObserverCallback) {
      this.callback = callback;
    }
    observe(target: Element) {
      this.callback([{ target, contentRect: { width } } as unknown as ResizeObserverEntry], this);
    }
    unobserve() {}
    disconnect() {}
  };
}

afterEach(() => {
  globalThis.ResizeObserver = realResizeObserver;
});

const working: ChatStatus = {
  kind: 'working',
  label: 'Working · 1:12',
  accessibleLabel: 'Status: Working',
  spinner: false,
  clock: '1:12',
};

const usage: UsagePopoverData = {
  usage: {
    used: 70_000,
    window: 200_000,
    percent: 35,
    badge: '35%',
    label: 'Context used: 35 percent of 200k tokens',
    headline: '70k of 200k',
    compactAt: 167_000,
    caption: 'context used · compacts at 167k',
    rows: [],
  },
  model: null,
  mcp: null,
  account: null,
  limitChip: {
    label: 'Limit 87%',
    accessibleLabel: 'Usage limit 87 percent used. Show limits',
    percent: 87,
  },
};

const shell: BackgroundTask = {
  id: 'b1',
  kind: 'shell',
  description: 'npm run dev',
  command: 'npm run dev',
  status: 'running',
};

function renderHeader(width: number, status: ChatStatus = working) {
  atWidth(width);
  return render(
    <AgentChatHeader
      title="Fix the parser"
      subtitle="Claude · purepoint"
      status={status}
      usage={usage}
      cost="$47.96"
      contextLine={contextLine({
        context_used: 70_000,
        context_window: 200_000,
        compact_at: 167_000,
      })}
      shells={{
        shells: [shell, { ...shell, id: 'b2' }],
        now: 0,
        canStop: true,
        runAction: vi.fn(() => Promise.resolve(null)),
        announce: vi.fn(),
      }}
      more={(overflow) =>
        overflow.length === 0 ? null : (
          <AgentChatMoreMenu
            items={[]}
            overflow={overflow}
            runAction={vi.fn(() => Promise.resolve(null))}
            currentSessionId={undefined}
            title="Fix the parser"
            projectName={null}
            agent="Claude"
            announce={vi.fn()}
          />
        )
      }
    />,
  );
}

const pill = () => screen.getByRole('status', { name: 'Status: Working' });
const limit = () => screen.getByRole('button', { name: /Usage limit 87 percent/ });

describe('AgentChatHeader at each width', () => {
  it('given a full width should show every item with its words', () => {
    renderHeader(720);
    expect(pill()).toHaveTextContent('Working · 1:12');
    expect(limit()).toHaveTextContent('Limit 87%');
    expect(screen.getByRole('button', { name: '2 background shells running' })).toHaveTextContent(
      '2 shells',
    );
    expect(screen.getByText('$47.96')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'More options' })).not.toBeInTheDocument();
  });

  it('given a compact width should keep the timer, the percent and the shell count', () => {
    renderHeader(500);
    expect(pill()).toHaveTextContent(/^1:12$/);
    expect(limit()).toHaveTextContent(/^87%$/);
    expect(screen.getByRole('button', { name: '2 background shells running' })).toHaveTextContent(
      /^2$/,
    );
    expect(screen.getByText('$47.96')).toBeInTheDocument();
  });

  it('given a tight width should move usage and shells into ⋯, first and above a rule', () => {
    renderHeader(400);
    expect(pill()).toHaveTextContent(/^$/);
    expect(limit()).toHaveTextContent(/^87%$/);
    expect(screen.queryByText('$47.96')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: '2 background shells running' }),
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'More options' }));
    const menu = screen.getByRole('menu');
    const items = within(menu).getAllByRole('menuitem');
    expect(items.map((item) => item.getAttribute('aria-label'))).toEqual([
      'Usage…, 35% · $47.96',
      'Background shells, 2',
    ]);
    fireEvent.click(items[1] as HTMLElement);
    const popover = screen.getByTestId('agent-chat-usage');
    expect(within(popover).getByRole('list', { name: 'Background shells' })).toBeInTheDocument();
  });

  it('given a minimal width should leave the limit chip its clock alone', () => {
    renderHeader(300);
    expect(limit()).toHaveTextContent(/^$/);
    expect(limit()).toHaveAccessibleName('Usage limit 87 percent used. Show limits');
  });

  it('given a compaction should keep its word to the tight width', () => {
    const compacting: ChatStatus = {
      kind: 'compacting',
      label: 'Compacting · 0:21',
      accessibleLabel: 'Status: Compacting',
      spinner: true,
      clock: '0:21',
    };
    renderHeader(400, compacting);
    expect(screen.getByRole('status', { name: 'Status: Compacting' })).toHaveTextContent(
      'Compacting',
    );
  });
});

describe('the context line', () => {
  it('given a window and a compaction point should fill, mark and open Usage', () => {
    renderHeader(720);
    const line = screen.getByRole('button', {
      name: 'Context used: 35 percent of 200k tokens. Compacts at 167k.',
    });
    expect(line).toHaveAttribute('title', '70k of 200k · compacts at 167k (97k left)');
    expect(line).toHaveAttribute('data-tone', 'room');
    expect(line.querySelector('.agent-chat-context-line-mark')).not.toBeNull();
    fireEvent.click(line);
    const popover = screen.getByTestId('agent-chat-usage');
    expect(within(popover).getByText('context used · compacts at 167k')).toBeInTheDocument();
    expect(line).toHaveAttribute('aria-expanded', 'true');
  });
});

describe('compaction in the transcript', () => {
  const context = {
    agentName: 'Claude',
    turn: undefined,
    now: 0,
    root: null,
    loadImage: () => Promise.resolve(null),
  } satisfies TranscriptContext;

  it('given the agent’s stats should show what the compaction freed', () => {
    render(
      <AgentChatTranscript
        sections={[
          {
            kind: 'compaction',
            item: {
              id: 'c',
              status: 'completed',
              type: 'compaction',
              stats: {
                trigger: 'auto',
                tokens_before: 165_200,
                tokens_after: 13_600,
                duration_ms: 24_000,
              },
            },
          },
          {
            kind: 'compaction',
            item: { id: 'd', status: 'completed', type: 'compaction' },
          },
        ]}
        context={context}
      />,
    );
    const [withStats, without] = screen.getAllByRole('separator');
    expect(withStats).toHaveTextContent('Compacted automatically · 165k → 13.6k tokens · 0:24');
    expect(withStats).toHaveAccessibleName('Compacted automatically, 165k to 13.6k tokens, 0:24');
    expect(without).toHaveTextContent('Earlier messages summarized');
  });

  it('given a live compaction should say what is happening and for how long', () => {
    render(
      <AgentChatCompactionRow
        agentName="Claude"
        sinceMs={1_000}
        contextUsed={165_000}
        now={22_000}
      />,
    );
    const row = screen.getByRole('status', { name: 'Claude is compacting the conversation' });
    expect(row).toHaveTextContent('Compacting the conversation · 0:21');
    expect(row).toHaveTextContent(
      "Claude is summarizing earlier messages (165k tokens) to free its context. It carries on when it's done.",
    );
  });
});

describe('the role in AgentChatHeader', () => {
  it('names what the agent is held to, and what holds it', () => {
    const header = (role: string | null) => (
      <AgentChatHeader
        title="Review the login"
        subtitle="Claude"
        role={role}
        status={working}
        usage={null}
        cost={null}
        contextLine={null}
      />
    );
    const { rerender } = render(header('reviewer'));
    const badge = screen.getByText('reviewer');
    expect(badge).toHaveTextContent('Role: reviewer');
    expect(badge.title).toContain('not by a sandbox');
    rerender(header(null));
    expect(screen.queryByText('reviewer')).toBeNull();
  });
});

describe('the apps on the computer in AgentChatHeader', () => {
  const header = (computer?: ChatComputer, openComputerUse?: () => void) => (
    <AgentChatHeader
      title="Upload the app"
      subtitle="Claude"
      computer={computer}
      openComputerUse={openComputerUse}
      status={working}
      usage={null}
      cost={null}
      contextLine={null}
    />
  );
  const level = { trust: 'ask', computer: 'full', role: 'app-release' } as const;

  it('should show the level, what it means and why', () => {
    const openComputerUse = vi.fn();
    render(header({ level, using: [], neverAsks: false }, openComputerUse));
    const chip = screen.getByRole('button', { name: 'Apps on this PC: Ask me first' });
    fireEvent.click(chip);
    const popover = screen.getByRole('dialog', { name: 'Apps on this PC' });
    expect(popover).toHaveTextContent('Agents ask you before they use an app or website');
    expect(popover).toHaveTextContent(
      'This PC allows Full, and the role app-release Ask me first. The stricter one counts.',
    );
    fireEvent.keyDown(popover, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(chip).toHaveFocus();
    fireEvent.click(chip);
    fireEvent.click(screen.getByRole('button', { name: 'Computer use settings…' }));
    expect(openComputerUse).toHaveBeenCalledOnce();
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('should say wherever nothing asks the person', () => {
    const full = { trust: 'full', computer: 'full' } as const;
    const { rerender } = render(header({ level: full, using: [], neverAsks: true }));
    fireEvent.click(screen.getByRole('button', { name: 'Apps on this PC: Full · Never asks' }));
    expect(screen.getByRole('dialog')).toHaveTextContent(NEVER_ASK.means);
    // The level says that agents ask, and they don't.
    rerender(header({ level, using: [], neverAsks: true }));
    expect(screen.getByRole('dialog')).not.toHaveTextContent('Agents ask you');
    rerender(header({ level: null, using: [], neverAsks: true }));
    expect(screen.getByRole('button', { name: 'Apps on this PC: Never asks' })).toBeInTheDocument();
  });

  it('should say which app it uses, and where', () => {
    const using = [{ app: 'Mail' }, { app: 'Edge', machine: 'studio' }];
    const { rerender } = render(header({ level, using, neverAsks: false }));
    expect(screen.getByText('Using Mail on this PC and Edge on studio')).toBeInTheDocument();
    rerender(header({ level, using: [], neverAsks: false }));
    expect(screen.queryByText(/^Using/)).toBeNull();
  });

  it.each([
    undefined,
    { level: null, using: [], neverAsks: false },
    { level: { ...level, trust: 'off' as const }, using: [], neverAsks: false },
  ])('should show no level where there is none to promise (%#)', (computer) => {
    render(header(computer));
    expect(screen.queryByRole('button', { name: /^Apps on/ })).toBeNull();
  });
});
