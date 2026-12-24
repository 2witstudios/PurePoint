import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { CommitCheck, Request, Response } from '../../protocol';
import { makeTestApp } from '../shell/testApp.ts';
import { CommitChecksPane, SettingsCommitChecksView } from './SettingsCommitChecksView.tsx';

type Hooks = Extract<Response, { type: 'commit_checks' }>['hooks'];

const format: CommitCheck = {
  phase: 'before_commit',
  command: 'cargo fmt --check',
  timeout_secs: 300,
  enabled: false,
  error: null,
};
const lint: CommitCheck = {
  phase: 'before_push',
  command: 'cargo clippy',
  timeout_secs: 600,
  enabled: true,
  error: 'timeout: expected a duration',
};

function renderPane(
  initial: CommitCheck[],
  options: { hooks?: Hooks; remote?: boolean; refuseChanges?: string } = {},
) {
  let checks = initial;
  const sent: Request[] = [];
  const client = {
    send: (request: Request): Promise<Response> => {
      sent.push(request);
      if (request.type === 'commit_check_set') {
        if (options.refuseChanges !== undefined) {
          return Promise.resolve({ type: 'error', code: 'X', message: options.refuseChanges });
        }
        checks = checks.map((check) =>
          check.command === request.command ? { ...check, enabled: request.enabled } : check,
        );
      }
      return Promise.resolve({
        type: 'commit_checks',
        hooks: options.hooks ?? 'installed',
        checks,
      });
    },
  };
  render(
    <CommitChecksPane
      client={client}
      projectRoot="/repo"
      projectName="demo"
      remote={options.remote ?? false}
    />,
  );
  return sent;
}

describe('Settings › Commit checks', () => {
  it('should list each check under its phase and switch it on this machine', async () => {
    const sent = renderPane([format, lint]);
    const toggle = await screen.findByRole('switch', { name: 'cargo fmt --check' });
    expect(screen.getByText('Before commit')).toBeInTheDocument();
    expect(screen.getByText('Before push')).toBeInTheDocument();
    expect(toggle).not.toBeChecked();
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(toggle).toBeChecked();
    });
    expect(sent.at(-1)).toEqual({
      type: 'commit_check_set',
      project_root: '/repo',
      phase: 'before_commit',
      command: 'cargo fmt --check',
      enabled: true,
    });
  });

  it('should show how long each check may take', async () => {
    renderPane([format, { ...format, command: 'make lint', timeout_secs: 90 }]);
    expect(await screen.findByText('Up to 5 min')).toBeInTheDocument();
    expect(screen.getByText('Up to 90 sec')).toBeInTheDocument();
  });

  it('given an invalid check, should show its error and only let it be turned off', async () => {
    renderPane([lint]);
    const toggle = await screen.findByRole('switch');
    expect(screen.getByText('timeout: expected a duration')).toBeInTheDocument();
    expect(toggle).toBeEnabled();
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(toggle).toBeDisabled();
    });
    expect(toggle).not.toBeChecked();
  });

  it.each([
    ['custom_hooks_path', 'Not installed: this project has its own Git hooks folder.'],
    ['not_installed', 'Not installed: Git won’t run these.'],
  ] as const)('given hooks %s, should say so only while a check is on', async (hooks, text) => {
    renderPane([format], { hooks });
    fireEvent.click(await screen.findByRole('switch'));
    expect(screen.queryByText(text)).toBeNull();
    expect(await screen.findByText(text)).toBeInTheDocument();
  });

  it('given an entry with no command, should show its error and no switch', async () => {
    renderPane([{ ...format, command: '', error: 'run: missing' }]);
    expect(await screen.findByText('run: missing')).toBeInTheDocument();
    expect(screen.queryByRole('switch')).toBeNull();
  });

  it('given a refused change, should say why and leave the switch', async () => {
    renderPane([format], { refuseChanges: 'config.yaml changed' });
    const toggle = await screen.findByRole('switch');
    fireEvent.click(toggle);
    expect(await screen.findByRole('alert')).toHaveTextContent('config.yaml changed');
    expect(toggle).not.toBeChecked();
  });

  it('given another machine’s project, should show the switches read-only', async () => {
    renderPane([format], { remote: true });
    expect(await screen.findByRole('switch')).toBeDisabled();
    expect(screen.getByText('Switch them in Settings on that computer.')).toBeInTheDocument();
  });

  it('given none, should say where to add them', async () => {
    renderPane([]);
    expect(await screen.findByText('None. Add them to .pu/config.yaml.')).toBeInTheDocument();
  });

  it('should list every project on this machine', () => {
    const app = makeTestApp();
    app.openProject('C:\\repos\\one');
    app.openProject('C:\\repos\\two');
    render(<SettingsCommitChecksView app={app} />);
    expect(screen.getByRole('region', { name: 'one' })).toBeInTheDocument();
    expect(screen.getByRole('region', { name: 'two' })).toBeInTheDocument();
  });

  it('given no project, should ask for one', () => {
    render(<SettingsCommitChecksView app={makeTestApp()} />);
    expect(screen.getByText('Open a project to see its commit checks.')).toBeInTheDocument();
  });
});
