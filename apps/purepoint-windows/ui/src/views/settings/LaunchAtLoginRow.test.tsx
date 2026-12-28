import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { memoryStorage } from '../shell/testApp.ts';

const windows = { on: false, disabled: false, refuses: false };
const invoke = vi.fn((command: string, args?: { on: boolean }): Promise<unknown> => {
  if (command === 'launch_at_login_set' && windows.refuses)
    return Promise.reject(new Error('Access denied'));
  if (command === 'launch_at_login_set') windows.on = args?.on === true;
  return Promise.resolve({ on: windows.on, disabled: windows.on && windows.disabled });
});
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: { on: boolean }) => invoke(command, args),
}));

const { launchAtLoginStore, takeOverLaunchAtLogin } =
  await import('../../services/launchAtLogin.ts');
const { LaunchAtLoginRow } = await import('./LaunchAtLoginRow.tsx');

const toggle = () => screen.getByRole('switch', { name: 'Launch at login' });
const chosen = () => invoke.mock.calls.filter(([command]) => command === 'launch_at_login_set');

beforeEach(() => {
  Object.assign(windows, { on: false, disabled: false, refuses: false });
  invoke.mockClear();
  launchAtLoginStore.setState({ state: null, failure: null });
});

describe('Launch at login', () => {
  it('should show what Windows has, also when it is changed there', async () => {
    render(<LaunchAtLoginRow />);
    expect(toggle()).toBeDisabled();
    await waitFor(() => {
      expect(toggle()).toBeEnabled();
    });
    expect(toggle()).not.toBeChecked();
    expect(screen.getByText(/you have to log in before you can reach its agents/)).toBeVisible();
    windows.on = true;
    fireEvent.focus(window);
    await waitFor(() => {
      expect(toggle()).toBeChecked();
    });
    fireEvent.click(toggle());
    await waitFor(() => {
      expect(toggle()).not.toBeChecked();
    });
    expect(chosen()).toEqual([['launch_at_login_set', { on: false }]]);
  });

  it('should say when Windows has it turned off, and open the settings for it', async () => {
    windows.disabled = true;
    render(<LaunchAtLoginRow />);
    await waitFor(() => {
      expect(toggle()).toBeEnabled();
    });
    expect(screen.queryByRole('status')).toBeNull();
    fireEvent.click(toggle());
    expect(await screen.findByRole('status')).toHaveTextContent(
      'Windows doesn’t open PurePoint at login until you allow it.',
    );
    expect(toggle()).toBeChecked();
    fireEvent.click(screen.getByRole('button', { name: 'Open Startup Apps…' }));
    expect(invoke).toHaveBeenLastCalledWith('launch_at_login_open_settings', undefined);
  });

  it('should say why Windows refused, and stay off', async () => {
    windows.refuses = true;
    render(<LaunchAtLoginRow />);
    await waitFor(() => {
      expect(toggle()).toBeEnabled();
    });
    fireEvent.click(toggle());
    expect(await screen.findByRole('alert')).toHaveTextContent('That didn’t work: Access denied');
    expect(toggle()).not.toBeChecked();
  });

  it('should do once what was chosen while the switch did nothing', () => {
    for (const [old, times] of [
      ['true', 1],
      ['false', 0],
      [null, 0],
    ] as const) {
      invoke.mockClear();
      const storage = memoryStorage();
      if (old !== null) storage.setItem('PP_launchAtLogin', old);
      takeOverLaunchAtLogin(storage);
      takeOverLaunchAtLogin(storage);
      expect(chosen()).toHaveLength(times);
      expect(storage.getItem('PP_launchAtLogin')).toBeNull();
    }
  });
});
