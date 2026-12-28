import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { Response } from '../../protocol';
import type { MeshFollower } from '../../services/meshStream.ts';
import { meshFollower, rosterReply } from '../../test/meshDaemon.ts';
import { WhoseQuestion } from './WhoseQuestion.tsx';

const renderQuestion = async (follower: MeshFollower) => {
  render(<WhoseQuestion app={{ mesh: follower, meshStore: follower.store }} />);
  await act(() => follower.refreshRoster());
};

const asked = (known: string[], askWhose: boolean): Response => rosterReply({ known, askWhose });

describe('“Which of these are yours?”', () => {
  it('should ask by itself, and not again after “Later”', async () => {
    let now = asked([], true);
    const mesh = meshFollower(now, () => Promise.resolve(now));
    await renderQuestion(mesh.follower);
    const sheet = await screen.findByTestId('whose-question');
    expect(sheet).toHaveAccessibleName('Which of these are yours?');
    expect(within(sheet).getAllByRole('checkbox')).toHaveLength(3);
    // A click beside it is no answer.
    fireEvent.pointerDown(sheet.parentElement ?? sheet);
    expect(sheet).toBeInTheDocument();
    now = asked([], false);
    mesh.status.mockImplementation(() => Promise.resolve(now));
    fireEvent.click(within(sheet).getByRole('button', { name: 'Later' }));
    expect(screen.queryByTestId('whose-question')).toBeNull();
    expect(mesh.request).toHaveBeenCalledExactlyOnceWith({ type: 'mesh_asked_whose' });
  });

  it('should stay until the person is done with the rest', async () => {
    let now = asked([], true);
    const mesh = meshFollower(now, () => Promise.resolve(now));
    await renderQuestion(mesh.follower);
    const sheet = await screen.findByTestId('whose-question');
    fireEvent.click(within(sheet).getByRole('checkbox', { name: /attic/ }));
    now = asked(['m-studio', 'd-phone'], false);
    mesh.status.mockImplementation(() => Promise.resolve(now));
    fireEvent.click(within(sheet).getByRole('button', { name: 'The Chosen Ones Are Mine' }));
    await waitFor(() => {
      expect(sheet).not.toHaveTextContent('m-studio');
    });
    expect(sheet).toHaveTextContent('m-attic');
    fireEvent.click(within(sheet).getByRole('button', { name: 'Done' }));
    expect(screen.queryByTestId('whose-question')).toBeNull();
    expect(mesh.request).toHaveBeenCalledExactlyOnceWith({
      type: 'mesh_confirm',
      members: ['m-studio', 'd-phone'],
    });
  });

  it('should close once all are confirmed', async () => {
    let now = asked([], true);
    const mesh = meshFollower(now, () => Promise.resolve(now));
    await renderQuestion(mesh.follower);
    const sheet = await screen.findByTestId('whose-question');
    now = asked(['m-studio', 'm-attic', 'd-phone'], false);
    mesh.status.mockImplementation(() => Promise.resolve(now));
    fireEvent.click(within(sheet).getByRole('button', { name: 'These Are All Mine' }));
    await waitFor(() => {
      expect(screen.queryByTestId('whose-question')).toBeNull();
    });
  });

  it('should not ask where the daemon has nothing to ask', async () => {
    const mesh = meshFollower(asked([], false));
    await renderQuestion(mesh.follower);
    expect(screen.queryByTestId('whose-question')).toBeNull();
  });
});
