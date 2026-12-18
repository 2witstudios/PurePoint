// The New worktree dialog (MESH-PROJ.5): a failed fetch at the computer the palette chose, with
// Retry and, when the daemon knows the local tip, the explicit "Use local <base>".
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { LocationOption, NewWorktreeOutcome } from '../../model/locationPicker.ts';
import type { NewWorktreeDialogTarget } from '../../state/newWorktreeDialog.ts';
import type { WorktreeFetchFailed } from '../../services/subscriptions.ts';
import { NewWorktreeLocationDialog } from './NewWorktreeLocationDialog.tsx';

const STUDIO: LocationOption = {
  key: 's1',
  locationKey: 's1',
  label: 'studio',
  checkoutId: 's1:/srv/notes',
};

const FAILURE: WorktreeFetchFailed = {
  type: 'worktree_fetch_failed',
  project_root: '/srv/notes',
  base: 'main',
  reason: 'Could not resolve host: github.com',
  local_tip: '0123456789abcdef0123456789abcdef01234567',
};

function show(outcomes: NewWorktreeOutcome[], overrides: Partial<NewWorktreeDialogTarget> = {}) {
  const calls: boolean[] = [];
  const submit = vi.fn((allowLocalBase: boolean) => {
    calls.push(allowLocalBase);
    const created: NewWorktreeOutcome = { kind: 'created', worktreeId: 'wt' };
    return Promise.resolve(outcomes.shift() ?? created);
  });
  const onDismiss = vi.fn();
  render(
    <NewWorktreeLocationDialog
      target={{
        projectName: 'notes',
        option: STUDIO,
        initialFailure: FAILURE,
        submit: (allowLocalBase) => submit(allowLocalBase),
        ...overrides,
      }}
      onDismiss={onDismiss}
    />,
  );
  return { calls, onDismiss };
}

describe('NewWorktreeLocationDialog', () => {
  it('should name the project and the computer, and say why the fetch failed', () => {
    show([]);
    expect(screen.getByRole('heading').textContent).toBe('New worktree in notes on studio');
    expect(screen.getByRole('alert')).toHaveTextContent(
      "Couldn't fetch main from the remote on studio. Could not resolve host: github.com",
    );
    expect(screen.getByRole('button', { name: 'Retry' })).toBeEnabled();
  });

  it("should say a refused launch's code readably, naming the computer", async () => {
    show([{ kind: 'error', message: 'raw', code: 'SOURCE_UNAVAILABLE' }]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
      await Promise.resolve();
    });
    expect(screen.getByRole('alert').textContent).toContain(
      "studio couldn't get the starting commit",
    );
  });

  it('should retry, keep a second failure inline, then use the local tip only when chosen', async () => {
    const { calls, onDismiss } = show([{ kind: 'fetchFailed', failure: FAILURE }]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
      await Promise.resolve();
    });
    expect(onDismiss).not.toHaveBeenCalled();
    expect(screen.getByRole('alert')).toHaveTextContent("Couldn't fetch main");
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Use local main at 0123456' }));
      await Promise.resolve();
    });
    expect(calls).toEqual([false, true]);
    expect(onDismiss).toHaveBeenCalled();
  });

  it('should offer only Cancel and Retry when the daemon reported no local tip', () => {
    show([], { initialFailure: { ...FAILURE, local_tip: null } });
    expect(screen.getByRole('alert')).toHaveTextContent("Couldn't fetch main");
    expect(screen.queryByRole('button', { name: /Use local/ })).toBeNull();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
  });
});
