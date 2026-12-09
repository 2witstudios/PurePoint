// Settings › Devices and Add device (LANP-12/13, LANP-15): this PC with its routes, SSH computers,
// phones and tablets with their access, "Allow phones on this network", and Add device (a one-time
// QR and copyable code, or Add Machine over SSH).
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  JsonObject,
  JsonValue,
  PointGuardBackend,
  PointGuardSnapshot,
} from '../../services/pointguard.ts';
import { memoryRecoveryStore } from '../../services/pointGuardChat.ts';
import type { MachineState } from '../../state/appState.ts';
import { PiChatModel, memorySecretStore } from '../../state/piChat.ts';
import { PointGuardServiceState } from '../../state/pointGuardService.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { AddDeviceSheet } from './AddDeviceSheet.tsx';
import { FIREWALL_CAPTION, SettingsDevicesView } from './SettingsDevicesView.tsx';
import { SettingsView } from './SettingsView.tsx';

const STOPPED: PointGuardSnapshot = {
  phase: 'Stopped',
  error: null,
  ready: false,
  running: false,
  instanceId: null,
  remoteEndpoint: null,
  layout: null,
  restarts: 0,
  allowsLan: true,
  launchedAllowsLan: null,
};

const READY: PointGuardSnapshot = {
  ...STOPPED,
  phase: 'Point Guard ready',
  ready: true,
  running: true,
  instanceId: 'run-1',
  layout: 'bundled',
  launchedAllowsLan: true,
};

const ENDPOINTS = ['wss://studio.local:8787/v1', 'wss://100.100.1.2:8787/v1'];
const PAYLOAD = '{"type":"pi-mobile-pairing","version":2}';

function fake({ devices = [] as JsonValue[] } = {}) {
  const sent: { operation: string; fields: JsonObject }[] = [];
  let saved = STOPPED.allowsLan;
  const setAllowsLAN = vi.fn((allowed: boolean) => {
    saved = allowed;
    return Promise.resolve();
  });
  // Like the backend: a restart publishes a child that launched with the saved LAN setting.
  const restart = vi.fn(() => {
    service.apply({ ...READY, instanceId: 'run-2', allowsLan: saved, launchedAllowsLan: saved });
    return Promise.resolve();
  });
  const start = vi.fn(() => Promise.resolve());
  const backend: PointGuardBackend = {
    status: () => Promise.resolve(STOPPED),
    start,
    stop: () => Promise.resolve(),
    restart,
    request: (operation, fields = {}) => {
      sent.push({ operation, fields });
      switch (operation) {
        case 'status':
          return Promise.resolve({ cwd: 'C:\\work', endpoints: ENDPOINTS, hostLabel: 'STUDIO-PC' });
        case 'providers':
          return Promise.resolve({ providers: [] });
        case 'devices.list':
          return Promise.resolve({ devices });
        case 'pairing.create':
          return Promise.resolve({
            enrollmentId: `e${String(sent.filter((r) => r.operation === operation).length)}`,
            payload: PAYLOAD,
            expiresAt: Date.now() + 60_000,
          });
        case 'pairing.status':
          return Promise.resolve({ status: 'pending' });
        default:
          return Promise.resolve({});
      }
    },
    chatConnection: () => Promise.reject(new Error('unused')),
    validateFolder: (path) => Promise.resolve(path),
    setAllowsLAN,
    onState: () => Promise.resolve(() => undefined),
  };
  const service = new PointGuardServiceState({ backend, sleep: () => Promise.resolve() });
  const chat = new PiChatModel({
    recovery: memoryRecoveryStore(),
    secrets: memorySecretStore(),
    preferences: null,
  });
  return { service, chat, sent, setAllowsLAN, restart, start };
}

function machine(id: string, name: string, sshHost: string): MachineState {
  return {
    machine: { id, name, sshHost },
    projects: [],
    unsavedFileNames: [],
    snapshot: () => ({
      id,
      name,
      sshHost,
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: 'Connected',
      actionError: null,
      isStartingDaemon: false,
      hiddenProjectCount: 0,
    }),
    disconnect: vi.fn(),
  } as unknown as MachineState;
}

async function renderDevices(snapshot: PointGuardSnapshot = READY, devices: JsonValue[] = []) {
  const app = makeTestApp();
  const box = machine('m-1', 'linux-box', 'jono@box');
  app.store.setState({ machines: [box] });
  const removeMachine = vi.spyOn(app, 'removeMachine').mockImplementation(() => undefined);
  const backend = fake({ devices });
  act(() => {
    backend.service.apply(snapshot);
  });
  render(
    <AppStateContext.Provider value={app}>
      <SettingsDevicesView app={app} service={backend.service} chat={backend.chat} />
    </AppStateContext.Provider>,
  );
  if (snapshot.ready)
    await waitFor(() => {
      expect(backend.service.store.getState().endpoints).toEqual(ENDPOINTS);
    });
  return { app, removeMachine, ...backend };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe('SettingsDevicesView', () => {
  it('given a ready Point Guard, should list this PC with its routes and SSH computers', async () => {
    const { removeMachine } = await renderDevices();
    const computers = screen.getByTestId('devices-computers');
    const thisPc = within(computers).getByTestId('devices-this-pc');
    expect(thisPc).toHaveTextContent('STUDIO-PC');
    expect(thisPc).toHaveTextContent('This PC · runs Point Guard');
    expect(
      within(thisPc).getByRole('img', { name: 'Reached over Wi-Fi and Tailscale' }),
    ).toBeVisible();
    const box = within(computers).getByTestId('devices-computer-m-1');
    expect(box).toHaveTextContent('linux-box');
    expect(box).toHaveTextContent('jono@box');
    expect(box).toHaveTextContent('Connected');
    expect(within(box).getByRole('img', { name: 'Reached over SSH' })).toBeVisible();

    fireEvent.click(within(box).getByRole('button', { name: 'Remove…' }));
    const confirm = screen.getByRole('alertdialog');
    expect(confirm).toHaveTextContent('Remove linux-box?');
    fireEvent.click(within(confirm).getByRole('button', { name: 'Remove' }));
    expect(removeMachine).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('devices-phones')).toHaveTextContent(
      'Phones and tablets reach this PC over Wi-Fi · Tailscale.',
    );
  });

  it('given paired devices, should show their access, home toggles and revoke', async () => {
    const { sent } = await renderDevices(READY, [
      { deviceId: 'p1', name: 'Jono’s iPhone', terminals: 'view', workspaceManagement: false },
      { deviceId: 't1', name: 'Jono’s iPad', terminals: 'control', workspaceManagement: true },
    ]);
    const phone = await screen.findByTestId('devices-controller-p1');
    expect(within(phone).getByLabelText('Access for Jono’s iPhone')).toHaveValue('view');
    expect(screen.getByLabelText('Access for Jono’s iPad')).toHaveValue('full');
    fireEvent.change(within(phone).getByLabelText('Access for Jono’s iPhone'), {
      target: { value: 'terminals' },
    });
    await waitFor(() => {
      expect(sent.some((r) => r.operation === 'devices.terminals')).toBe(true);
    });
    fireEvent.click(within(phone).getByRole('switch', { name: 'Home on this PC' }));
    await waitFor(() => {
      expect(sent.find((r) => r.operation === 'devices.machineHome')?.fields).toEqual({
        deviceId: 'p1',
        machineId: 'local',
        enabled: true,
      });
    });
    // The Windows SSH relay has no per-computer daemon socket for Home yet (plan F7).
    expect(within(phone).queryByRole('switch', { name: 'Home on linux-box' })).toBeNull();
    fireEvent.click(within(phone).getByRole('button', { name: 'Revoke' }));
    await waitFor(() => {
      expect(sent.find((r) => r.operation === 'devices.revoke')?.fields).toEqual({
        deviceId: 'p1',
      });
    });
  });

  it('given Allow phones on this network turned off, should save it and restart the idle bridge', async () => {
    const { setAllowsLAN, restart } = await renderDevices();
    const phones = screen.getByTestId('devices-phones');
    expect(phones).toHaveTextContent(FIREWALL_CAPTION);
    const toggle = within(phones).getByRole('switch', { name: 'Allow phones on this network' });
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(setAllowsLAN).toHaveBeenCalledWith(false);
    });
    expect(restart).toHaveBeenCalledTimes(1);
    expect(phones).toHaveTextContent(
      'Only phones and tablets on your Tailscale network can reach this PC.',
    );
    expect(phones).not.toHaveTextContent(FIREWALL_CAPTION);
  });

  it('given a LAN change the bridge has not applied, should say LAN access continues until restart', async () => {
    const { restart } = await renderDevices();
    restart.mockRejectedValueOnce(new Error('Point Guard could not start.'));
    const phones = screen.getByTestId('devices-phones');
    fireEvent.click(within(phones).getByRole('switch', { name: 'Allow phones on this network' }));
    expect(
      await within(phones).findByText(
        'Saved. Phones and tablets on this network can still reach this PC until Point Guard restarts.',
      ),
    ).toBeVisible();
    expect(within(phones).getByRole('button', { name: 'Apply and restart' })).toBeVisible();
  });

  it('given a stopped Point Guard, should offer Start / Retry instead of starting it', async () => {
    const { start } = await renderDevices(STOPPED);
    expect(start).not.toHaveBeenCalled();
    expect(screen.getByTestId('devices-phones')).toHaveTextContent(
      'Start Point Guard to see and add phones and tablets.',
    );
    fireEvent.click(
      within(screen.getByTestId('devices-this-pc')).getByRole('button', { name: 'Start / Retry' }),
    );
    expect(start).toHaveBeenCalledTimes(1);
  });

  it('given Add device, should show a one-time QR and copy its paste form, then revoke it on close', async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const { sent } = await renderDevices();
    fireEvent.click(screen.getByTestId('devices-add'));
    const sheet = screen.getByTestId('add-device-sheet');
    expect(within(sheet).getByRole('radio', { name: 'Phone or tablet' })).toBeChecked();
    expect(await within(sheet).findByRole('img', { name: 'Pairing QR code' })).toBeVisible();
    expect(sent.find((r) => r.operation === 'pairing.create')?.fields).toEqual({});
    expect(sheet).toHaveTextContent('same Wi-Fi or Tailscale network');
    expect(sheet).toHaveTextContent('Reachable over Wi-Fi · Tailscale');
    fireEvent.click(within(sheet).getByRole('button', { name: 'Copy code' }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith('purepoint-pair:' + PAYLOAD);
    });
    expect(await within(sheet).findByRole('button', { name: 'Copied' })).toBeVisible();
    expect(within(sheet).getByRole('textbox', { name: 'Pairing code text' })).toHaveValue(
      'purepoint-pair:' + PAYLOAD,
    );

    fireEvent.click(within(sheet).getByRole('radio', { name: 'Computer over SSH' }));
    expect(within(sheet).getByTestId('add-machine-sheet')).toBeVisible();
    await waitFor(() => {
      expect(sent.find((r) => r.operation === 'pairing.revoke')?.fields).toEqual({
        enrollmentId: 'e1',
      });
    });
    fireEvent.click(within(sheet).getByRole('button', { name: 'Done' }));
    expect(screen.queryByTestId('add-device-sheet')).toBeNull();
  });
});

describe('AddDeviceSheet', () => {
  it('given a stopped Point Guard, should not create a code and offer Start / Retry', () => {
    const { service, sent, start } = fake();
    render(
      <AppStateContext.Provider value={makeTestApp()}>
        <AddDeviceSheet service={service} onDismiss={() => undefined} />
      </AppStateContext.Provider>,
    );
    const sheet = screen.getByTestId('add-device-sheet');
    expect(sheet).toHaveTextContent('Start Point Guard to add phones and tablets.');
    expect(sent).toEqual([]);
    fireEvent.click(within(sheet).getByRole('button', { name: 'Start / Retry' }));
    expect(start).toHaveBeenCalledTimes(1);
    expect(within(sheet).getByRole('button', { name: 'New code' })).toBeDisabled();
  });

  it('given the SSH method, should open on the Add Machine form', () => {
    const { service } = fake();
    render(
      <AppStateContext.Provider value={makeTestApp()}>
        <AddDeviceSheet
          service={service}
          method="ssh"
          onDismiss={() => undefined}
          machineForm={{ loadAliases: () => Promise.resolve([]) }}
        />
      </AppStateContext.Provider>,
    );
    expect(screen.getByRole('radio', { name: 'Computer over SSH' })).toBeChecked();
    expect(screen.getByPlaceholderText('alias or user@host[:port]')).toBeVisible();
  });
});

describe('SettingsView', () => {
  it('given a request for Devices, should show it whether Settings is open or not', () => {
    const app = makeTestApp();
    app.openSettings('devices');
    expect(app.store.getState().showSettings).toBe(true);
    render(<SettingsView app={app} loadVersion={() => Promise.resolve('1.0.0')} />);
    expect(screen.getByTestId('settings-devices')).toBeVisible();
    expect(screen.getByTestId('settings-section-devices')).toHaveAttribute('aria-current', 'page');
    expect(app.store.getState().requestedSettingsSection).toBeNull();
    fireEvent.click(screen.getByTestId('settings-section-general'));
    expect(screen.queryByTestId('settings-devices')).toBeNull();
    act(() => {
      app.openSettings('devices');
    });
    expect(screen.getByTestId('settings-devices')).toBeVisible();
  });
});
