import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Request, Response, WhoseAgent } from '../../protocol';
import { WhoseAgentsCard } from './WhoseAgents.tsx';

const cart: WhoseAgent = { id: 'ag-1', name: 'Fix the cart', project: 'shop' };
const shell: WhoseAgent = { id: 'ag-2', name: 'zsh', terminal: true, from: 'laptop' };

function renderCard(agents: WhoseAgent[], lost = false, notMine: WhoseAgent[] = []) {
  let now: Response = { type: 'agents_whose', agents, lost, not_mine: notMine };
  const sent: Request[] = [];
  const daemon = { refuses: false };
  const client = {
    send: (request: Request): Promise<Response> => {
      sent.push(request);
      if (request.type === 'agents_say_whose') {
        if (daemon.refuses) {
          return Promise.resolve({ type: 'error', code: 'IO_ERROR', message: 'The disk is full.' });
        }
        now = { type: 'agents_whose', agents: [], lost: false };
      }
      return Promise.resolve(now);
    },
  };
  render(<WhoseAgentsCard client={client} />);
  return { sent, daemon };
}

const theCard = () => screen.findByTestId('whose-agents');

describe('“Which of these are yours?”', () => {
  it('should ask about one agent that nobody knows, and be gone with the answer', async () => {
    const { sent } = renderCard([cart]);
    const card = await theCard();
    expect(card).toHaveTextContent('Which of these are yours?');
    expect(card).toHaveTextContent('PurePoint can’t tell whether only you started these agents');
    expect(card).toHaveTextContent("they can't act for you under “Never ask me”");
    expect(card).toHaveTextContent('Agent · shop · ag-1');
    // It isn't a window: nothing is covered, and nothing has to be answered.
    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.click(within(card).getByRole('checkbox', { name: /Fix the cart/ }));
    fireEvent.click(within(card).getByRole('button', { name: 'These Are All Mine' }));
    await waitFor(() => {
      expect(screen.queryByTestId('whose-agents')).toBeNull();
    });
    expect(sent).toEqual([
      { type: 'agents_whose' },
      { type: 'agents_say_whose', mine: ['ag-1'], not_mine: [] },
    ]);
  });

  it('should not be there while every agent is known', async () => {
    const { sent } = renderCard([]);
    await waitFor(() => {
      expect(sent).toHaveLength(1);
    });
    expect(screen.queryByTestId('whose-agents')).toBeNull();
  });

  it('should say that the note was lost, and where a terminal came from', async () => {
    renderCard([cart, shell], true);
    const card = await theCard();
    expect(card).toHaveTextContent('PurePoint lost its note of who started these agents');
    expect(card).not.toHaveTextContent('can’t tell whether');
    expect(card).toHaveTextContent('Terminal · Home · started from laptop · ag-2');
  });

  it('should say of those that are not chosen that they are not theirs', async () => {
    const { sent } = renderCard([cart, shell]);
    const card = await theCard();
    // Nothing is chosen for them.
    expect(within(card).getByRole('button')).toHaveTextContent('None of These Are Mine');
    fireEvent.click(within(card).getByRole('checkbox', { name: /Fix the cart/ }));
    fireEvent.click(within(card).getByRole('button', { name: 'The Chosen Ones Are Mine' }));
    await waitFor(() => {
      expect(sent.at(-1)).toEqual({
        type: 'agents_say_whose',
        mine: ['ag-1'],
        not_mine: ['ag-2'],
      });
    });
  });

  it('should let them take back that one is not theirs, in the same place', async () => {
    const { sent } = renderCard([], false, [cart]);
    const card = await theCard();
    expect(card).toHaveTextContent('You said that these aren’t yours (1)');
    // Nothing is asked.
    expect(card).not.toHaveTextContent('can’t tell whether');
    expect(within(card).queryByRole('checkbox')).toBeNull();
    fireEvent.click(within(card).getByText('This One Is Mine'));
    await waitFor(() => {
      expect(screen.queryByTestId('whose-agents')).toBeNull();
    });
    expect(sent.at(-1)).toEqual({ type: 'agents_say_whose', mine: ['ag-1'], not_mine: [] });
  });

  it('should say why it asks again about one they called theirs on another phone', async () => {
    renderCard([{ ...cart, said_on: 'old iPhone' }]);
    expect(await theCard()).toHaveTextContent(
      'you said it was yours on old iPhone, which can’t answer for you now',
    );
  });

  it('should not have one chosen already when it asks about it again', async () => {
    const asks: Response = { type: 'agents_whose', agents: [cart], lost: false };
    const sent: Request[] = [];
    const send = (request: Request): Promise<Response> => {
      sent.push(request);
      return Promise.resolve(asks);
    };
    render(<WhoseAgentsCard client={{ send }} />);
    const card = await theCard();
    fireEvent.click(within(card).getByRole('checkbox'));
    fireEvent.click(within(card).getByRole('button', { name: 'These Are All Mine' }));
    await waitFor(() => {
      expect(within(card).getByRole('checkbox')).toBeEnabled();
      expect(sent).toHaveLength(2);
    });
    expect(within(card).getByRole('checkbox')).not.toBeChecked();
  });

  it('should stay, and say why, when the answer was not taken', async () => {
    const { daemon } = renderCard([cart]);
    daemon.refuses = true;
    const card = await theCard();
    fireEvent.click(within(card).getByRole('button'));
    expect(await within(card).findByRole('alert')).toHaveTextContent('The disk is full.');
    expect(within(card).getByRole('checkbox')).toBeEnabled();
  });
});
