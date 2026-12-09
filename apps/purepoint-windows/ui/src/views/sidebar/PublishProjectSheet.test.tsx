// The Publish sheet (MESH-PROJ.3): it sends the form as a C4 request, keeps a refusal inline with
// the sheet open, and closes once the publish succeeds.
import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { PublishProjectError } from '../../model/publishProject.ts';
import type { PublishProjectRequest } from '../../services/subscriptions.ts';
import { PublishProjectSheet } from './PublishProjectSheet.tsx';

function deferred() {
  let resolve!: (value: unknown) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<unknown>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function show(currentBranch: string | null = 'main') {
  const pending: ReturnType<typeof deferred>[] = [];
  const requests: PublishProjectRequest[] = [];
  const publish = vi.fn((request: PublishProjectRequest) => {
    requests.push(request);
    const next = deferred();
    pending.push(next);
    return next.promise;
  });
  const onDismiss = vi.fn();
  render(
    <PublishProjectSheet
      projectName="notes"
      projectRoot="/Users/me/notes"
      computer="studio"
      currentBranch={currentBranch}
      publish={publish}
      onDismiss={onDismiss}
    />,
  );
  const url = screen.getByRole('textbox', { name: 'Remote URL' });
  const button = screen.getByRole('button', { name: 'Publish' });
  return { pending, requests, publish, onDismiss, url, button };
}

describe('PublishProjectSheet', () => {
  it('given a branch, should title the sheet and offer to push it', () => {
    show();
    expect(screen.getByRole('dialog', { name: 'Publish notes' })).toBeTruthy();
    expect(
      screen.getByText('Adds a remote to /Users/me/notes on studio and pushes the current branch.'),
    ).toBeTruthy();
    expect(screen.getByRole('checkbox', { name: 'Push main' })).toHaveProperty('checked', true);
  });

  it('given no branch, should not offer a push', () => {
    show(null);
    expect(screen.queryByRole('checkbox')).toBeNull();
    expect(screen.getByText('Adds a remote to /Users/me/notes on studio.')).toBeTruthy();
  });

  it('given a URL, should send the request and close when the publish succeeds', async () => {
    const { url, button, requests, pending, onDismiss } = show();
    expect(button).toHaveProperty('disabled', true);
    fireEvent.change(url, { target: { value: ' git@github.com:me/notes.git ' } });
    expect(button).toHaveProperty('disabled', false);
    fireEvent.click(button);
    expect(requests).toEqual([
      {
        type: 'publish_project',
        project_root: '/Users/me/notes',
        remote_url: 'git@github.com:me/notes.git',
        push: true,
      },
    ]);
    // In flight: no second publish, and it says so.
    expect(screen.getByRole('button', { name: 'Publishing…' })).toHaveProperty('disabled', true);
    expect(onDismiss).not.toHaveBeenCalled();
    await act(async () => {
      pending[0]?.resolve({});
      await pending[0]?.promise;
    });
    expect(onDismiss).toHaveBeenCalledOnce();
  });

  it('given a refusal, should show it inline and stay open to try again', async () => {
    const { url, button, pending, onDismiss, publish } = show();
    fireEvent.change(url, { target: { value: 'git@github.com:me/notes.git' } });
    fireEvent.click(button);
    await act(async () => {
      pending[0]?.reject(new PublishProjectError('REMOTE_EXISTS', 'remote origin already exists'));
      await pending[0]?.promise.catch(() => undefined);
    });
    expect(screen.getByRole('alert').textContent).toBe(
      'This repository already has a remote named origin. Choose another name.',
    );
    expect(onDismiss).not.toHaveBeenCalled();
    fireEvent.change(screen.getByRole('textbox', { name: 'Remote name' }), {
      target: { value: 'github' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Publish' }));
    expect(publish).toHaveBeenCalledTimes(2);
    expect(publish.mock.calls[1]?.[0]).toMatchObject({ remote_name: 'github' });
  });

  it('given Cancel, should close without publishing', () => {
    const { publish, onDismiss } = show();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onDismiss).toHaveBeenCalledOnce();
    expect(publish).not.toHaveBeenCalled();
  });
});
