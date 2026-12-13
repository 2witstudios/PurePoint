// The Open at dialog (MESH-PROJ.4): it prefills the computer's suggested folder, shows each phase
// of the clone, keeps a refusal inline with the dialog open, cancels by request ID, and closes once
// the clone succeeds.
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { CloneProjectError } from '../../model/openAtComputer.ts';
import type { CloneProgress } from '../../services/subscriptions.ts';
import { OpenAtComputerSheet } from './OpenAtComputerSheet.tsx';

function deferred() {
  let resolve!: (value: unknown) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<unknown>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

async function show(suggestion: string | null = '/Users/me/code/notes') {
  const clones: { destDir: string; requestId: string; onProgress: (p: CloneProgress) => void }[] =
    [];
  const pending: ReturnType<typeof deferred>[] = [];
  const clone = vi.fn(
    (destDir: string, requestId: string, onProgress: (p: CloneProgress) => void) => {
      clones.push({ destDir, requestId, onProgress });
      const next = deferred();
      pending.push(next);
      return next.promise;
    },
  );
  const cancelled = deferred();
  const cancel = vi.fn(() => cancelled.promise);
  const onDismiss = vi.fn();
  render(
    <OpenAtComputerSheet
      projectName="notes"
      computer="studio"
      remoteUrl="git@github.com:me/notes.git"
      suggest={() => Promise.resolve(suggestion)}
      clone={clone}
      cancel={cancel}
      newRequestId={() => 'r-1'}
      onDismiss={onDismiss}
    />,
  );
  // Let the suggestion arrive.
  await act(async () => {
    await Promise.resolve();
  });
  const folder = screen.getByRole('textbox', { name: 'Folder on studio' });
  const open = screen.getByRole('button', { name: 'Open' });
  return { clones, pending, clone, cancel, cancelled, onDismiss, folder, open };
}

describe('OpenAtComputerSheet', () => {
  it('should title the dialog, show the remote read-only and prefill the suggested folder', async () => {
    const { folder } = await show();
    expect(screen.getByRole('dialog', { name: 'Open notes at studio' })).toBeTruthy();
    const remote = screen.getByRole('textbox', { name: 'Remote' });
    expect(remote).toHaveProperty('value', 'git@github.com:me/notes.git');
    expect(remote).toHaveProperty('readOnly', true);
    expect(folder).toHaveProperty('value', '/Users/me/code/notes');
  });

  it('given no suggestion, should leave the folder empty and Open disabled', async () => {
    const { folder, open } = await show(null);
    expect(folder).toHaveProperty('value', '');
    expect(open).toHaveProperty('disabled', true);
    fireEvent.change(folder, { target: { value: '/d/notes' } });
    expect(screen.getByRole('button', { name: 'Open' })).toHaveProperty('disabled', false);
  });

  it('should clone into the folder, show each phase and close when it succeeds', async () => {
    const { clones, pending, onDismiss, open } = await show();
    fireEvent.click(open);
    expect(clones.map(({ destDir, requestId }) => [destDir, requestId])).toEqual([
      ['/Users/me/code/notes', 'r-1'],
    ]);
    expect(screen.getByRole('button', { name: 'Opening…' })).toHaveProperty('disabled', true);
    expect(screen.getByRole('textbox', { name: 'Folder on studio' })).toHaveProperty(
      'disabled',
      true,
    );
    act(() => {
      clones[0]?.onProgress({
        type: 'clone_progress',
        request_id: 'r-1',
        phase: 'connecting',
        percent: null,
      });
    });
    expect(screen.getByText('Connecting…')).toBeTruthy();
    expect(screen.getByLabelText('Clone progress').getAttribute('value')).toBeNull();
    act(() => {
      clones[0]?.onProgress({
        type: 'clone_progress',
        request_id: 'r-1',
        phase: 'receiving',
        percent: 42,
      });
    });
    expect(screen.getByText('Receiving objects…')).toBeTruthy();
    expect(screen.getByLabelText('Clone progress').getAttribute('value')).toBe('42');
    expect(onDismiss).not.toHaveBeenCalled();
    await act(async () => {
      pending[0]?.resolve({});
      await Promise.resolve();
    });
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('given a refusal, should say why inline and keep the dialog open', async () => {
    const { pending, onDismiss, open } = await show();
    fireEvent.click(open);
    await act(async () => {
      pending[0]?.reject(new CloneProjectError('DEST_EXISTS', 'exists'));
      await Promise.resolve();
    });
    expect(screen.getByRole('alert').textContent).toBe(
      "That folder already exists and isn't empty. Choose another folder.",
    );
    expect(onDismiss).not.toHaveBeenCalled();
    // The form is back, so the person can choose another folder and try again.
    expect(screen.getByRole('button', { name: 'Open' })).toHaveProperty('disabled', false);
  });

  it('given Cancel while cloning, should send the cancel and stay until the clone says CANCELLED', async () => {
    const { pending, cancel, cancelled, onDismiss, open } = await show();
    fireEvent.click(open);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(cancel).toHaveBeenCalledWith('r-1');
    expect(screen.getByText('Cancelling…')).toBeTruthy();
    // The daemon's Ok only means the cancel was sent (C5 Rev 2.1).
    await act(async () => {
      cancelled.resolve({ type: 'ok' });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onDismiss).not.toHaveBeenCalled();
    expect(screen.getByText('Cancelling…')).toBeTruthy();
    await act(async () => {
      pending[0]?.reject(new CloneProjectError('CANCELLED', 'cancelled'));
      await Promise.resolve();
    });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('given Esc or a click outside while cloning, should go through Cancel and never just close', async () => {
    const { cancel, onDismiss, open } = await show();
    fireEvent.click(open);
    const dialog = screen.getByRole('dialog');
    const backdrop = dialog.parentElement;
    if (backdrop === null) throw new Error('no backdrop');
    fireEvent.pointerDown(backdrop);
    expect(cancel).not.toHaveBeenCalled();
    expect(onDismiss).not.toHaveBeenCalled();
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(cancel).toHaveBeenCalledWith('r-1');
    expect(screen.getByText('Cancelling…')).toBeTruthy();
    expect(onDismiss).not.toHaveBeenCalled();
  });

  it('given a cancel sent after the clone finished, should close on its result as a success', async () => {
    const { pending, cancelled, onDismiss, open } = await show();
    fireEvent.click(open);
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await act(async () => {
      cancelled.resolve({ type: 'ok' });
      pending[0]?.resolve({ type: 'clone_project_result' });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('given a cancelled clone, should close without a word', async () => {
    const { pending, onDismiss, open } = await show();
    fireEvent.click(open);
    await act(async () => {
      pending[0]?.reject(new CloneProjectError('CANCELLED', 'cancelled'));
      await Promise.resolve();
    });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('given Cancel before cloning, should close without sending anything', async () => {
    const { cancel, onDismiss } = await show();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(cancel).not.toHaveBeenCalled();
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });
});
