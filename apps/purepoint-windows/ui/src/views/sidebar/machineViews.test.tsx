// The machine views (WIN-8.14): the remote folder picker and the connection log.
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { Request, Response } from '../../protocol';
import type { MachineState } from '../../state/appState.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { RemoteFolderPicker } from './RemoteFolderPicker.tsx';
import { ConnectionLogDialog } from './ConnectionLogDialog.tsx';

describe('RemoteFolderPicker', () => {
  it('given a machine, should list its home folders and open the one chosen', async () => {
    const requests: Request[] = [];
    const send = (request: Request): Promise<Response> => {
      requests.push(request);
      return Promise.resolve({
        type: 'fs_list_result',
        path: '/home/me',
        truncated: false,
        entries: ['zeta', 'app'].map((name) => ({
          name,
          path: `/home/me/${name}`,
          is_dir: true,
          is_symlink: false,
          size: 0,
          modified_ms: 0,
          ignored: false,
        })),
      });
    };
    const openProject = vi.fn(() => Promise.resolve());
    const onDismiss = vi.fn();
    const machine = {
      machine: { id: 'm1', name: 'studio' },
      client: { send },
      openProject,
    } as unknown as MachineState;
    render(<RemoteFolderPicker machine={machine} onDismiss={onDismiss} />);
    expect(await screen.findByTestId('remote-folder-path')).toHaveTextContent('/home/me');
    expect(requests[0]).toMatchObject({ type: 'fs_list', path: '~', directories_only: true });
    const rows = screen.getAllByRole('option');
    expect(rows.map((row) => row.textContent)).toEqual(['app', 'zeta']);
    fireEvent.click(screen.getByTestId('remote-folder-app'));
    fireEvent.click(screen.getByRole('button', { name: 'Open' }));
    await waitFor(() => {
      expect(onDismiss).toHaveBeenCalled();
    });
    expect(openProject).toHaveBeenCalledWith('/home/me/app');
  });
});

describe('ConnectionLogDialog', () => {
  function renderLog(connectionLog: MachineState['connectionLog']) {
    const machine = {
      machine: { id: 'm1', name: 'studio' },
      connectionLog,
    } as unknown as MachineState;
    const onDismiss = vi.fn();
    render(
      <AppStateContext.Provider value={makeTestApp()}>
        <ConnectionLogDialog machine={machine} onDismiss={onDismiss} />
      </AppStateContext.Provider>,
    );
    return onDismiss;
  }

  it('given drops, should list them newest first with cause, message and recovery', () => {
    const onDismiss = renderLog([
      {
        at: 1_000,
        cause: 'Network',
        message: 'This machine has no network',
        recoveredAfterMs: 2_500,
      },
      { at: 9_000, cause: 'studio is busy', message: 'studio is at its limit.' },
    ]);
    expect(screen.getByRole('dialog')).toHaveAccessibleName('Connection Log for studio');
    const items = screen.getAllByRole('listitem');
    expect(items.map((item) => item.querySelector('.connection-log-cause')?.textContent)).toEqual([
      'studio is busy',
      'Network',
    ]);
    expect(items[0]).toHaveTextContent('studio is at its limit.');
    expect(items[0]).toHaveTextContent('Not recovered yet');
    expect(items[1]).toHaveTextContent('Recovered after 2.5 s');
    expect(screen.getByRole('button', { name: 'Close' })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
    expect(onDismiss).toHaveBeenCalled();
  });

  it('given no drops, should say so', () => {
    renderLog([]);
    expect(screen.queryAllByRole('listitem')).toEqual([]);
    expect(screen.getByText(/No drops since PurePoint started/)).toBeInTheDocument();
  });
});
