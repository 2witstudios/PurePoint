// The New worktree location dialog (MESH-PROJ.5): it offers each checkout's location with the
// unreachable ones disabled, creates at the chosen one, and keeps a failed fetch inline with Retry
// and, when the daemon knows the local tip, the explicit "Use local <base>".
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { LocationOption, NewWorktreeOutcome } from '../../model/locationPicker.ts';
import type { NewWorktreeDialogTarget } from '../../state/newWorktreeDialog.ts';
import type { WorktreeFetchFailed } from '../../services/subscriptions.ts';
import { NewWorktreeLocationDialog } from './NewWorktreeLocationDialog.tsx';

const LOCAL: LocationOption = {
  key: 'local',
  locationKey: 'local',
  root: null,
  label: 'Windows',
  checkoutId: '/Users/me/notes',
  isEnabled: true,
  reason: null,
  baseIsLocal: false,
  warning: null,
};
const STUDIO: LocationOption = {
  key: 's1',
  locationKey: 's1',
  root: null,
  label: 'studio',
  checkoutId: 's1:/srv/notes',
  isEnabled: true,
  reason: null,
  baseIsLocal: false,
  warning: null,
};
const ATTIC: LocationOption = {
  key: 'a1',
  locationKey: 'a1',
  root: null,
  label: 'attic',
  checkoutId: 'a1:/srv/notes',
  isEnabled: false,
  reason: 'attic is offline: Connection refused',
  baseIsLocal: false,
  warning: null,
};

const FAILURE: WorktreeFetchFailed = {
  type: 'worktree_fetch_failed',
  project_root: '/srv/notes',
  base: 'main',
  reason: 'Could not resolve host: github.com',
  local_tip: '0123456789abcdef0123456789abcdef01234567',
};

function show(outcomes: NewWorktreeOutcome[], overrides: Partial<NewWorktreeDialogTarget> = {}) {
  const calls: { key: string; allowLocalBase: boolean }[] = [];
  const submit = vi.fn((option: LocationOption, allowLocalBase: boolean) => {
    calls.push({ key: option.key, allowLocalBase });
    const created: NewWorktreeOutcome = { kind: 'created', worktreeId: 'wt' };
    return Promise.resolve(outcomes.shift() ?? created);
  });
  const onDismiss = vi.fn();
  render(
    <NewWorktreeLocationDialog
      target={{
        projectName: 'notes',
        options: [LOCAL, ATTIC, STUDIO],
        showsPicker: true,
        initialKey: 's1',
        initialFailure: null,
        submit: (option, allowLocalBase) => submit(option, allowLocalBase),
        ...overrides,
      }}
      onDismiss={onDismiss}
    />,
  );
  return { calls, onDismiss };
}

describe('NewWorktreeLocationDialog', () => {
  it('should offer every location, start on the default, and disable an unreachable one', () => {
    show([]);
    expect(screen.getByRole('radio', { name: 'studio' })).toBeChecked();
    expect(screen.getByRole('radio', { name: 'Windows' })).not.toBeChecked();
    expect(screen.getByRole('radio', { name: /attic/ })).toBeDisabled();
    expect(screen.getByText(/attic is offline: Connection refused/)).toBeInTheDocument();
  });

  it("should show the chosen location's TCC warning, and none for another (MESH-PLACE)", () => {
    show([], { options: [LOCAL, ATTIC, { ...STUDIO, warning: 'macOS protects this folder' }] });
    expect(screen.getByTestId('new-worktree-location-warning').textContent).toBe(
      'macOS protects this folder',
    );
    fireEvent.click(screen.getByDisplayValue('local'));
    expect(screen.queryByTestId('new-worktree-location-warning')).toBeNull();
  });

  it("should say a refused launch's code readably, naming the chosen computer", async () => {
    show([{ kind: 'error', message: 'raw', code: 'SOURCE_UNAVAILABLE' }]);
    await act(async () => {
      fireEvent.click(screen.getByText('Create'));
      await Promise.resolve();
    });
    expect(screen.getByRole('alert').textContent).toContain(
      "studio couldn't get the starting commit",
    );
  });

  it('should label a location below protocol 24 as base is local', () => {
    show([], { options: [LOCAL, { ...STUDIO, baseIsLocal: true }] });
    expect(screen.getByRole('radio', { name: /^studio ?\(base is local\)$/ })).toBeChecked();
    expect(screen.getByRole('radio', { name: 'Windows' })).toBeInTheDocument();
  });

  it('should create at the chosen location and close', async () => {
    const { calls, onDismiss } = show([{ kind: 'created', worktreeId: 'wt' }]);
    fireEvent.click(screen.getByRole('radio', { name: 'Windows' }));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Create' }));
      await Promise.resolve();
    });
    expect(calls).toEqual([{ key: 'local', allowLocalBase: false }]);
    expect(onDismiss).toHaveBeenCalled();
  });

  it('should keep a failed fetch inline, then use the local tip only when chosen', async () => {
    const { calls, onDismiss } = show([{ kind: 'fetchFailed', failure: FAILURE }]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Create' }));
      await Promise.resolve();
    });
    expect(onDismiss).not.toHaveBeenCalled();
    expect(screen.getByRole('alert')).toHaveTextContent(
      "Couldn't fetch main from the remote on studio. Could not resolve host: github.com",
    );
    expect(screen.getByRole('button', { name: 'Retry' })).toBeEnabled();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Use local main at 0123456' }));
      await Promise.resolve();
    });
    expect(calls).toEqual([
      { key: 's1', allowLocalBase: false },
      { key: 's1', allowLocalBase: true },
    ]);
    expect(onDismiss).toHaveBeenCalled();
  });

  it('should offer only Cancel and Retry when the daemon reported no local tip', () => {
    show([], {
      showsPicker: false,
      options: [STUDIO],
      initialFailure: { failure: { ...FAILURE, local_tip: null }, key: 's1' },
    });
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.getByRole('alert')).toHaveTextContent("Couldn't fetch main");
    expect(screen.queryByRole('button', { name: /Use local/ })).toBeNull();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeInTheDocument();
  });

  it('should drop a failure shown for another location when the choice changes', async () => {
    show([{ kind: 'fetchFailed', failure: FAILURE }]);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Create' }));
      await Promise.resolve();
    });
    fireEvent.click(screen.getByRole('radio', { name: 'Windows' }));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByRole('button', { name: 'Create' })).toBeEnabled();
  });
});
