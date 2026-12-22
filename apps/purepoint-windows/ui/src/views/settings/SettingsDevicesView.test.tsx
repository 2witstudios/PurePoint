// Settings › Devices: this PC, SSH computers and the mesh's computers and devices (C44-C46).
// Phones and tablets are mesh devices only; LANP phone pairing is gone (C47).
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { MachineState } from '../../state/appState.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { MeshInviteSheet } from './MeshDeviceJoin.tsx';
import { approveRequest, localTime } from '../../model/meshDeviceJoin.ts';
import { SettingsDevicesView } from './SettingsDevicesView.tsx';
import { SettingsView } from './SettingsView.tsx';
import {
  type MeshAdminRequest,
  type MeshBackend,
  MeshFollower,
} from '../../services/meshStream.ts';
import { MESH_PRESETS, meshGrantRequests } from '../../model/meshGrants.ts';
import type { Response } from '../../protocol';
import type { MeshStreamMessage } from '../../model/meshDeviceCatalog.ts';
import type { SubscriptionStateEvent } from '../../services/subscriptions.ts';
import { meshSnapshot } from '../../test/meshSnapshot.ts';
import { hostNameStore } from '../../services/hostName.ts';

const palette = vi.hoisted(() => ({ showMachinePalette: vi.fn() }));
vi.mock('../palette/openPalette.ts', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../palette/openPalette.ts')>()),
  ...palette,
}));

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

/** A follower over a fake daemon: `roster` answers `mesh_status`; `send` delivers a frame. */
function meshFollower(
  roster: Response = { type: 'mesh_result', mesh: null },
  reply: (request: MeshAdminRequest) => Promise<Response> = () =>
    Promise.resolve({ type: 'ok' } as Response),
) {
  const request = vi.fn(reply);
  const status = vi.fn(() => Promise.resolve(roster));
  let handler: ((message: MeshStreamMessage) => void) | null = null;
  let stateHandler: ((state: SubscriptionStateEvent['state']) => void) | null = null;
  const backend: MeshBackend = {
    status,
    request,
    start: () => Promise.resolve(true),
    stop: () => Promise.resolve(true),
    onMessage: (listener) => {
      handler = listener;
      return () => {
        handler = null;
      };
    },
    onStreamState: (listener) => {
      stateHandler = listener;
      return () => {
        stateHandler = null;
      };
    },
  };
  return {
    follower: new MeshFollower(backend),
    request,
    status,
    send: (message: MeshStreamMessage) => {
      act(() => {
        handler?.(message);
      });
    },
    streamState: (state: SubscriptionStateEvent['state']) => {
      act(() => {
        stateHandler?.(state);
      });
    },
  };
}

function renderDevices({
  mesh = meshFollower().follower,
  machines,
}: { mesh?: MeshFollower; machines?: MachineState[] } = {}) {
  const app = makeTestApp();
  const box = machine('m-1', 'linux-box', 'jono@box');
  app.store.setState({ machines: machines ?? [box] });
  const removeMachine = vi.spyOn(app, 'removeMachine').mockImplementation(() => undefined);
  render(
    <AppStateContext.Provider value={app}>
      <SettingsDevicesView app={app} mesh={mesh} now={() => 1_000} />
    </AppStateContext.Provider>,
  );
  return { app, removeMachine };
}

afterEach(() => {
  vi.restoreAllMocks();
  hostNameStore.setState({ hostName: null });
});

describe('SettingsDevicesView in a mesh (C44)', () => {
  const ROSTER = {
    type: 'mesh_result',
    mesh: {
      mesh_id: 'x',
      name: 'Home',
      member_id: 'm-this',
      admin: true,
      policy_version: 4,
      cert_expires_at: 1,
      root_fingerprint: 'aa',
    },
    policy: {
      mesh_id: 'x',
      name: 'Home',
      version: 4,
      issued_at: 1,
      admin_epoch: 1,
      hub: null,
      members: [
        { id: 'm-this', kind: 'computer', name: 'laptop', cert_serial: '1', admin: true },
        { id: 'm-studio', kind: 'computer', name: 'studio', cert_serial: '2', admin: false },
        { id: 'm-attic', kind: 'computer', name: 'attic', cert_serial: '3', admin: false },
        { id: 'd-phone', kind: 'device', name: 'phone', cert_serial: '4', admin: false },
      ],
      revoked: [],
      grants: [],
    },
  } as Response;

  function meshMachine(id: string, name: string, memberId: string | null): MachineState {
    const base = machine(id, name, 'jono@' + name);
    return { ...base, machine: { ...base.machine, memberId } };
  }

  it("given a mesh computer's not_granted refusal, an admin should Grant… past it from its row, then Dismiss Error", async () => {
    const mesh = meshFollower(ROSTER);
    let actionError: string | null =
      'Not allowed on studio. inventory needs a grant from an admin.';
    const dismissError = vi.fn(() => {
      actionError = null;
    });
    const studio = {
      ...machine('m-studio', 'studio', ''),
      machine: { id: 'm-studio', name: 'studio', sshHost: '', kind: 'mesh' },
      actionRefusal: {
        code: 'not_granted',
        message: 'not granted',
        detail: { op: 'inventory', member_id: 'm-studio' },
      },
      dismissError,
      snapshot: () => ({ ...machine('m-studio', 'studio', '').snapshot(), actionError }),
    } as unknown as MachineState;
    renderDevices({ mesh: mesh.follower, machines: [studio] });
    const error = await screen.findByTestId('devices-machine-error-m-studio');
    expect(error).toHaveTextContent('inventory needs a grant from an admin.');
    fireEvent.click(within(error).getByRole('button', { name: 'Grant…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Allow inventory on studio?' });
    expect(mesh.request).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole('button', { name: 'Grant' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({
        type: 'mesh_grant',
        grant: {
          from: 'm-this',
          to: 'm-studio',
          ops: ['inventory'],
          projects: null,
          expires_at: null,
        },
      });
    });
    // Signed: the error clears.
    await waitFor(() => {
      expect(dismissError).toHaveBeenCalledTimes(1);
    });
  });

  it('given the roster and the stream, should list every computer with its state, once', async () => {
    const mesh = meshFollower(ROSTER);
    renderDevices({
      mesh: mesh.follower,
      machines: [
        // The same computer over SSH: shown once, as the mesh computer (R14).
        meshMachine('ssh-studio', 'studio-ssh', 'm-studio'),
        meshMachine('ssh-other', 'other-box', null),
      ],
    });
    await waitFor(() => {
      expect(screen.getByTestId('devices-mesh-computer-m-studio')).toBeVisible();
    });
    const attic = screen.getByTestId('devices-mesh-computer-m-attic');
    expect(attic).toHaveTextContent('Checking…');
    expect(attic).toHaveTextContent('attic:m-attic');

    mesh.send(
      meshSnapshot({
        members: [
          {
            member_id: 'm-studio',
            state: 'ok',
            route: 'direct',
            address: '10.0.0.5:7443',
            rtt_ms: 12,
            since: 1,
            daemon_version: '0.9.1',
            policy_version: 4,
          },
          {
            member_id: 'm-attic',
            state: 'revoked',
            since: 1,
            error: { code: 'REVOKED', message: 'revoked' },
            last_seen: 700,
          },
        ],
      }),
    );
    const studio = screen.getByTestId('devices-mesh-computer-m-studio');
    expect(studio).toHaveTextContent('Connected');
    expect(studio).toHaveTextContent('Direct · 10.0.0.5:7443 · 12 ms · PurePoint 0.9.1 · Policy 4');
    expect(screen.getByTestId('devices-mesh-computer-m-attic')).toHaveTextContent(
      'Removed from the mesh',
    );
    expect(screen.getByTestId('devices-mesh-computer-m-attic')).toHaveTextContent(
      'Last seen 5 min ago',
    );
    expect(screen.queryByTestId('devices-computer-ssh-studio')).toBeNull();
    expect(screen.getByTestId('devices-computer-ssh-other')).toHaveTextContent('other-box');
    expect(screen.getByTestId('devices-mesh-device-d-phone')).toHaveTextContent('phone:d-phone');
  });

  it('given an admin and an SSH machine not in the mesh, should enrol it and show the progress, then success (MESH-SSH)', async () => {
    let finish: (response: Response) => void = () => {};
    const mesh = meshFollower(ROSTER, (request) =>
      request.type === 'mesh_join_ssh'
        ? new Promise<Response>((resolve) => {
            finish = resolve;
          })
        : Promise.resolve({ type: 'ok' } as Response),
    );
    const { app } = renderDevices({
      mesh: mesh.follower,
      machines: [meshMachine('ssh-other', 'other-box', null)],
    });
    const reload = vi.spyOn(app, 'reloadMachines').mockResolvedValue(undefined);
    const enrol = await screen.findByTestId('devices-enrol-ssh-other');
    fireEvent.click(enrol);
    expect(mesh.request).toHaveBeenCalledWith({ type: 'mesh_join_ssh', machine: 'other-box' });
    expect(screen.getByTestId('devices-enrol-progress-ssh-other')).toHaveTextContent(
      'Enrolling other-box into the mesh over SSH…',
    );
    expect(enrol).toBeDisabled();
    await act(async () => {
      finish({ type: 'mesh_enrolled', machine: 'other-box', member_id: 'm-other', name: 'other' });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId('devices-enrol-done-ssh-other')).toHaveTextContent(
        'other-box joined the mesh.',
      );
    });
    expect(reload).toHaveBeenCalled();
  });

  it('given the enrolment is refused, should show why', async () => {
    const mesh = meshFollower(ROSTER, (request) =>
      Promise.resolve(
        (request.type === 'mesh_join_ssh'
          ? {
              type: 'error',
              code: 'MESH_JOIN_FAILED',
              message: 'machine other-box: already in a mesh',
            }
          : { type: 'ok' }) as Response,
      ),
    );
    renderDevices({
      mesh: mesh.follower,
      machines: [meshMachine('ssh-other', 'other-box', null)],
    });
    fireEvent.click(await screen.findByTestId('devices-enrol-ssh-other'));
    await waitFor(() => {
      expect(screen.getByTestId('devices-enrol-error-ssh-other')).toHaveTextContent(
        'already in a mesh',
      );
    });
    expect(screen.queryByTestId('devices-enrol-done-ssh-other')).toBeNull();
  });

  it('given this computer is not a mesh admin, should not offer Enrol…', async () => {
    // This computer is the roster's studio, not an admin.
    const notAdmin = {
      ...ROSTER,
      mesh: { ...(ROSTER as { mesh: object }).mesh, member_id: 'm-studio', admin: false },
    } as Response;
    const mesh = meshFollower(notAdmin);
    renderDevices({
      mesh: mesh.follower,
      machines: [meshMachine('ssh-other', 'other-box', null)],
    });
    await screen.findByTestId('devices-mesh-not-admin');
    expect(screen.getByTestId('devices-computer-ssh-other')).toBeVisible();
    expect(screen.queryByTestId('devices-enrol-ssh-other')).toBeNull();
  });

  it('given Trusted SSH is switched, should save it for that machine, here and on its mesh computer (D-H5)', async () => {
    const mesh = meshFollower(ROSTER);
    const { app } = renderDevices({
      mesh: mesh.follower,
      machines: [
        meshMachine('ssh-other', 'other-box', null),
        meshMachine('ssh-studio', 'studio-ssh', 'm-studio'),
      ],
    });
    const trust = vi.spyOn(app, 'setMachineTrusted').mockResolvedValue(undefined);
    const other = await screen.findByTestId('devices-trusted-ssh-other');
    expect(other).toHaveTextContent(
      'Reach it by forwarding its daemon over SSH, with full authority (no mesh grants apply).',
    );
    fireEvent.click(within(other).getByRole('switch', { name: 'Trusted SSH' }));
    expect(trust.mock.lastCall?.[0].machine.id).toBe('ssh-other');
    expect(trust.mock.lastCall?.[1]).toBe(true);
    // The merged entry's switch sits on its mesh computer's row.
    const studio = await screen.findByTestId('devices-mesh-computer-m-studio');
    fireEvent.click(within(studio).getByRole('switch', { name: 'Trusted SSH (studio-ssh)' }));
    expect(trust.mock.lastCall?.[0].machine.id).toBe('ssh-studio');
    expect(trust.mock.lastCall?.[1]).toBe(true);
  });

  it('given the mesh stream drops, should clear the states and wait for the daemon', async () => {
    const mesh = meshFollower(ROSTER);
    renderDevices({ mesh: mesh.follower, machines: [] });
    await waitFor(() => {
      expect(screen.getByTestId('devices-mesh-computer-m-studio')).toBeVisible();
    });
    mesh.streamState('subscribed');
    mesh.send(
      meshSnapshot({
        members: [{ member_id: 'm-studio', state: 'ok', route: 'direct', since: 1 }],
      }),
    );
    expect(screen.getByTestId('devices-mesh-computer-m-studio')).toHaveTextContent('Connected');
    expect(screen.queryByTestId('devices-mesh-waiting')).toBeNull();
    mesh.streamState('retrying');
    expect(screen.getByTestId('devices-mesh-waiting')).toHaveTextContent(
      "Waiting for this machine's daemon…",
    );
    expect(screen.getByTestId('devices-mesh-computer-m-studio')).not.toHaveTextContent('Connected');
  });

  it('given an SSH machine merged into a mesh computer, should still offer to remove its SSH entry', async () => {
    const mesh = meshFollower(ROSTER);
    const { removeMachine } = renderDevices({
      mesh: mesh.follower,
      machines: [meshMachine('ssh-studio', 'studio-ssh', 'm-studio')],
    });
    const studio = await screen.findByTestId('devices-mesh-computer-m-studio');
    expect(
      within(screen.getByTestId('devices-mesh-computer-m-attic')).queryByRole('button', {
        name: 'Remove SSH entry…',
      }),
    ).toBeNull();
    fireEvent.click(within(studio).getByRole('button', { name: 'Remove SSH entry…' }));
    const confirm = screen.getByRole('alertdialog');
    expect(confirm).toHaveTextContent('Remove studio-ssh?');
    fireEvent.click(within(confirm).getByRole('button', { name: 'Remove' }));
    expect(removeMachine).toHaveBeenCalledTimes(1);
    expect(removeMachine.mock.calls[0]?.[0].machine.id).toBe('ssh-studio');
  });

  it('given sockets the daemon could not bind, should warn for each by roster name, else member id', async () => {
    const mesh = meshFollower({
      ...ROSTER,
      unbound_machine_sockets: [
        { member_id: 'm-attic', error: 'access denied' },
        { member_id: 'm-ghost', error: 'in use' },
      ],
    } as Response);
    renderDevices({ mesh: mesh.follower, machines: [] });
    expect(await screen.findByTestId('devices-mesh-unbound-m-attic')).toHaveTextContent(
      "Can't open the mesh endpoint for attic: access denied",
    );
    expect(screen.getByTestId('devices-mesh-unbound-m-ghost')).toHaveTextContent(
      "Can't open the mesh endpoint for m-ghost: in use",
    );
  });

  it("given a phone's sessions on this computer, should list them under its row (C45, ruling 33)", async () => {
    const mesh = meshFollower(ROSTER);
    renderDevices({ mesh: mesh.follower, machines: [] });
    const phone = await screen.findByTestId('devices-mesh-device-d-phone');
    act(() => {
      mesh.send(
        meshSnapshot({
          members: [],
          device_sessions: [
            {
              session: 's-1',
              member_id: 'd-phone',
              since: 1_900_000_000,
              address: '192.168.1.20:5',
              via_hub: false,
            },
            {
              session: 's-2',
              member_id: 'd-phone',
              since: 1_900_000_600,
              address: 'h',
              via_hub: true,
            },
            {
              session: 's-9',
              member_id: 'd-other',
              since: 1_900_000_000,
              address: 'x',
              via_hub: false,
            },
          ],
        }),
      );
    });
    expect(within(phone).getByTestId('devices-mesh-session-s-1')).toHaveTextContent(
      `Connected here since ${localTime(1_900_000_000)} from 192.168.1.20:5`,
    );
    expect(within(phone).getByTestId('devices-mesh-session-s-2')).toHaveTextContent(
      `Connected here since ${localTime(1_900_000_600)} through the hub`,
    );
    expect(within(phone).queryByTestId('devices-mesh-session-s-9')).toBeNull();
    // Revoked: the next full list has none of its sessions.
    act(() => {
      mesh.send({ type: 'device_sessions', sessions: [] } as unknown as MeshStreamMessage);
    });
    expect(within(phone).queryByTestId('devices-mesh-session-s-1')).toBeNull();
  });

  it('given this computer does not take phones, should say why (C45, ruling 26)', async () => {
    const mesh = meshFollower({
      ...ROSTER,
      devices: { offered: false, reason: 'port 7420 is in use', sessions: 0 },
    } as unknown as Response);
    renderDevices({ mesh: mesh.follower, machines: [] });
    expect(await screen.findByTestId('devices-mesh-device-access')).toHaveTextContent(
      "Phones and tablets can't connect to this machine: port 7420 is in use",
    );
  });

  it('given this computer takes phones, should say nothing about it', async () => {
    const mesh = meshFollower({
      ...ROSTER,
      devices: { offered: true, sessions: 1 },
    } as unknown as Response);
    renderDevices({ mesh: mesh.follower, machines: [] });
    await screen.findByTestId('devices-mesh-devices');
    expect(screen.queryByTestId('devices-mesh-device-access')).toBeNull();
  });

  it('given no mesh, should list SSH computers as before and no mesh devices', () => {
    renderDevices();
    expect(screen.getByTestId('devices-computer-m-1')).toBeVisible();
    expect(screen.queryByTestId('devices-mesh-devices')).toBeNull();
  });
});

describe('SettingsDevicesView admin actions (C44, ruling 16)', () => {
  const MEMBERS = [
    { id: 'm-this', kind: 'computer', name: 'laptop', cert_serial: '1', admin: true },
    { id: 'm-studio', kind: 'computer', name: 'studio', cert_serial: '2', admin: false },
    { id: 'm-attic', kind: 'computer', name: 'attic', cert_serial: '3', admin: false },
    { id: 'd-phone', kind: 'device', name: 'phone', cert_serial: '4', admin: false },
  ];
  function rosterReply(thisIsAdmin: boolean, grants: unknown[] = []): Response {
    return {
      type: 'mesh_result',
      mesh: {
        mesh_id: 'x',
        name: 'Home',
        member_id: 'm-this',
        admin: thisIsAdmin,
        policy_version: 4,
        cert_expires_at: 1,
        root_fingerprint: 'aa',
      },
      policy: {
        mesh_id: 'x',
        name: 'Home',
        version: 4,
        issued_at: 1,
        admin_epoch: 1,
        hub: null,
        members: MEMBERS.map((member) =>
          member.id === 'm-this' ? { ...member, admin: thisIsAdmin } : member,
        ),
        revoked: [],
        grants,
      },
    } as Response;
  }

  async function studioRow(mesh: ReturnType<typeof meshFollower>) {
    renderDevices({ mesh: mesh.follower, machines: [] });
    return screen.findByTestId('devices-mesh-computer-m-studio');
  }

  it('given an admin, should offer Grant… and Remove from Mesh… on each other member', async () => {
    const mesh = meshFollower(rosterReply(true));
    const studio = await studioRow(mesh);
    expect(within(studio).getByRole('button', { name: 'Grant…' })).toBeVisible();
    expect(within(studio).getByRole('button', { name: 'Remove from Mesh…' })).toBeVisible();
    expect(
      within(screen.getByTestId('devices-mesh-device-d-phone')).getByRole('button', {
        name: 'Grant…',
      }),
    ).toBeVisible();
    expect(screen.queryByTestId('devices-mesh-not-admin')).toBeNull();
  });

  it('given a computer that is not an admin, should say so and offer no admin action', async () => {
    const mesh = meshFollower(rosterReply(false));
    await studioRow(mesh);
    expect(screen.getByTestId('devices-mesh-not-admin')).toHaveTextContent(
      'Only an admin can change grants or remove members. Ask an admin.',
    );
    expect(screen.queryByRole('button', { name: 'Grant…' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Remove from Mesh…' })).toBeNull();
  });

  it('given Grant…, should send the preset on the chosen computer and read the roster again', async () => {
    const mesh = meshFollower(rosterReply(true));
    const studio = await studioRow(mesh);
    const reads = mesh.status.mock.calls.length;
    fireEvent.click(within(studio).getByRole('button', { name: 'Grant…' }));
    const sheet = screen.getByRole('dialog', { name: 'Grant studio access' });
    expect(within(sheet).getByRole('radio', { name: /^View:/ })).toBeChecked();
    // Every machine, then each computer but the member itself.
    expect(
      Array.from(
        within(sheet).getByRole('combobox', { name: 'On' }).querySelectorAll('option'),
        (o) => o.textContent,
      ),
    ).toEqual(['Every machine', 'laptop', 'attic']);
    fireEvent.click(within(sheet).getByRole('radio', { name: /^Control:/ }));
    fireEvent.change(within(sheet).getByRole('combobox', { name: 'On' }), {
      target: { value: 'm-attic' },
    });
    fireEvent.click(within(sheet).getByRole('button', { name: 'Grant' }));
    await waitFor(() => {
      expect(mesh.status.mock.calls.length).toBeGreaterThan(reads);
    });
    expect(mesh.request.mock.calls.map(([sent]) => sent)).toEqual(
      meshGrantRequests('control', 'm-studio', 'm-attic', null),
    );
    expect(screen.queryByTestId('devices-mesh-admin-error')).toBeNull();
  });

  it('given Rename… on a computer, should check the name as typed and send mesh_rename', async () => {
    const mesh = meshFollower(rosterReply(true));
    const studio = await studioRow(mesh);
    // Phones and tablets have no Rename….
    expect(
      within(screen.getByTestId('devices-mesh-device-d-phone')).queryByRole('button', {
        name: 'Rename…',
      }),
    ).toBeNull();
    fireEvent.click(within(studio).getByRole('button', { name: 'Rename…' }));
    const dialog = screen.getByRole('dialog', { name: 'Rename studio' });
    const field = within(dialog).getByRole('textbox', { name: 'Name' });
    const rename = within(dialog).getByRole('button', { name: 'Rename' });
    expect(rename).toBeDisabled();
    fireEvent.change(field, { target: { value: 'Laptop' } });
    expect(within(dialog).getByRole('alert')).toHaveTextContent('laptop already has this name.');
    expect(rename).toBeDisabled();
    fireEvent.change(field, { target: { value: 'big pc' } });
    expect(within(dialog).getByRole('alert')).toHaveTextContent('no spaces');
    fireEvent.change(field, { target: { value: ' studio-pc ' } });
    expect(within(dialog).queryByRole('alert')).toBeNull();
    fireEvent.click(rename);
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({
        type: 'mesh_rename',
        member: 'm-studio',
        name: 'studio-pc',
      });
    });
  });

  it("given the daemon's refusal, Rename… should stay open and show it under the field", async () => {
    const mesh = meshFollower(rosterReply(true), (request) =>
      Promise.resolve(
        (request.type === 'mesh_rename'
          ? { type: 'error', code: 'MESH', message: 'the name "attic2" is taken by attic2 (m-new)' }
          : { type: 'ok' }) as Response,
      ),
    );
    const studio = await studioRow(mesh);
    fireEvent.click(within(studio).getByRole('button', { name: 'Rename…' }));
    const dialog = screen.getByRole('dialog', { name: 'Rename studio' });
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Name' }), {
      target: { value: 'attic2' },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Rename' }));
    expect(await within(dialog).findByTestId('devices-mesh-rename-refusal')).toHaveTextContent(
      'is taken by attic2',
    );
    expect(screen.getByRole('dialog', { name: 'Rename studio' })).toBeVisible();
    expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('attic2');
  });

  it('given an admin, should offer Rename… on this PC by its roster name', async () => {
    const mesh = meshFollower(rosterReply(true));
    await studioRow(mesh);
    const thisPc = screen.getByTestId('devices-this-pc');
    expect(thisPc).toHaveTextContent('laptop');
    fireEvent.click(within(thisPc).getByRole('button', { name: 'Rename…' }));
    expect(screen.getByRole('dialog', { name: 'Rename laptop' })).toBeVisible();
  });

  it('given a computer that is not an admin, should offer no Rename…', async () => {
    const mesh = meshFollower(rosterReply(false));
    await studioRow(mesh);
    expect(screen.queryByRole('button', { name: 'Rename…' })).toBeNull();
  });

  it('given Remove from Mesh…, should ask first and send mesh_revoke only on confirm', async () => {
    const mesh = meshFollower(rosterReply(true));
    const studio = await studioRow(mesh);
    fireEvent.click(within(studio).getByRole('button', { name: 'Remove from Mesh…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Remove studio from the mesh?' });
    expect(asked).toHaveTextContent('studio is revoked at once');
    fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
    expect(mesh.request).not.toHaveBeenCalled();

    fireEvent.click(within(studio).getByRole('button', { name: 'Remove from Mesh…' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }),
    );
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({ type: 'mesh_revoke', member: 'm-studio' });
    });
  });

  it('given an admin member, Remove from Mesh… should ask for the paper key and send it', async () => {
    const mesh = meshFollower(rosterReply(true), (request) =>
      Promise.resolve(
        (request.type === 'mesh_revoke' && request.recovery_key == null
          ? {
              type: 'error',
              code: 'RECOVERY_KEY_NEEDED',
              message: 'Revoking an admin takes the paper key.',
            }
          : { type: 'ok' }) as Response,
      ),
    );
    const studio = await studioRow(mesh);
    fireEvent.click(within(studio).getByRole('button', { name: 'Remove from Mesh…' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }),
    );
    const asked = await screen.findByRole('dialog', {
      name: 'Enter the paper key to remove studio',
    });
    expect(asked).toHaveTextContent(
      "studio is an admin. Removing an admin takes the mesh's paper key",
    );
    const remove = within(asked).getByRole('button', { name: 'Remove' });
    expect(remove).toBeDisabled();
    fireEvent.change(within(asked).getByLabelText('Paper key'), { target: { value: ' paper ' } });
    fireEvent.click(remove);
    await waitFor(() => {
      expect(mesh.request).toHaveBeenLastCalledWith({
        type: 'mesh_revoke',
        member: 'm-studio',
        recovery_key: 'paper',
      });
    });
    expect(screen.queryByTestId('devices-mesh-recovery-key')).toBeNull();
    expect(screen.queryByTestId('devices-mesh-admin-error')).toBeNull();
  });

  it('given a non-admin granted daemon_restart, should offer Restart Daemon… and nothing else', async () => {
    const mesh = meshFollower(rosterReply(false));
    mesh.follower.store.setState({
      grants: new Map([['m-studio', { all: false, ops: [{ op: 'daemon_restart' }] }]]),
    });
    const studio = await studioRow(mesh);
    expect(within(studio).getByRole('button', { name: 'Restart Daemon…' })).toBeVisible();
    expect(within(studio).queryByRole('button', { name: 'Update…' })).toBeNull();
    expect(within(studio).queryByRole('button', { name: 'Grant…' })).toBeNull();
    expect(within(studio).queryByRole('button', { name: 'Remove from Mesh…' })).toBeNull();
  });

  it('given an online computer, should restart or update its daemon only after asking', async () => {
    const mesh = meshFollower(rosterReply(true));
    const studio = await studioRow(mesh);
    expect(within(studio).queryByRole('button', { name: 'Wake' })).toBeNull();
    fireEvent.click(within(studio).getByRole('button', { name: 'Restart Daemon…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Restart the daemon on studio?' });
    expect(asked).toHaveTextContent('Its agents stop, and can be resumed');
    fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
    expect(mesh.request).not.toHaveBeenCalled();

    fireEvent.click(within(studio).getByRole('button', { name: 'Update…' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog', { name: 'Update PurePoint on studio?' })).getByRole(
        'button',
        { name: 'Update' },
      ),
    );
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({
        type: 'mesh_update',
        member: 'm-studio',
        version: null,
      });
    });
  });

  it('given an offline computer, should offer Wake and send mesh_wake at once', async () => {
    const mesh = meshFollower(rosterReply(true));
    await studioRow(mesh);
    mesh.send(
      meshSnapshot({
        members: [{ member_id: 'm-studio', state: 'unreachable', since: 1, last_seen: 700 }],
      }),
    );
    const studio = screen.getByTestId('devices-mesh-computer-m-studio');
    expect(within(studio).queryByRole('button', { name: 'Restart Daemon…' })).toBeNull();
    fireEvent.click(within(studio).getByRole('button', { name: 'Wake' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({
        type: 'mesh_wake',
        member: 'm-studio',
        via: null,
      });
    });
    expect(
      within(screen.getByTestId('devices-mesh-device-d-phone')).queryByRole('button', {
        name: 'Wake',
      }),
    ).toBeNull();
  });

  it("given a member's grant, should list it and revoke it after asking", async () => {
    const grant = {
      from: 'm-studio',
      to: '*computers',
      ops: [...MESH_PRESETS.view],
      projects: null,
      expires_at: null,
    };
    const mesh = meshFollower(rosterReply(true, [grant]));
    const studio = await studioRow(mesh);
    expect(within(studio).getByRole('list', { name: 'Grants of studio' })).toHaveTextContent(
      'View on Every machine',
    );
    fireEvent.click(within(studio).getByRole('button', { name: 'Revoke… View on Every machine' }));
    const asked = screen.getByRole('alertdialog', { name: 'Revoke View from studio?' });
    expect(asked).toHaveTextContent(
      'studio can no longer do these on Every machine once the new policy is signed.',
    );
    expect(mesh.request).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole('button', { name: 'Revoke' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({
        type: 'mesh_ungrant',
        from: 'm-studio',
        to: '*computers',
        exact: grant,
      });
    });
  });

  it('given View then Control on one computer, revoking Control should remove exactly that grant', async () => {
    const view = { from: 'm-studio', to: 'm-mini', ops: [...MESH_PRESETS.view], projects: null };
    const control = {
      from: 'm-studio',
      to: 'm-mini',
      ops: [...MESH_PRESETS.control],
      projects: null,
      expires_at: null,
    };
    const mesh = meshFollower(rosterReply(true, [view, control]));
    const studio = await studioRow(mesh);
    fireEvent.click(within(studio).getByRole('button', { name: 'Revoke… Control on m-mini' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Revoke' }),
    );
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledTimes(1);
    });
    // Ruling 19: only the Control grant is named; View (which Control contains) is untouched.
    expect(mesh.request).toHaveBeenCalledWith({
      type: 'mesh_ungrant',
      from: 'm-studio',
      to: 'm-mini',
      exact: control,
    });
  });

  it('given the grant had already changed, should read the grants again and say so', async () => {
    const grant = {
      from: 'm-studio',
      to: '*computers',
      ops: [...MESH_PRESETS.view],
      projects: null,
      expires_at: null,
    };
    const mesh = meshFollower(rosterReply(true, [grant]), () =>
      Promise.resolve({
        type: 'error',
        code: 'MESH_GRANT_NOT_FOUND',
        message: 'no grant equal to it',
      } as Response),
    );
    const studio = await studioRow(mesh);
    const reads = mesh.status.mock.calls.length;
    fireEvent.click(within(studio).getByRole('button', { name: 'Revoke… View on Every machine' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Revoke' }),
    );
    expect(await screen.findByTestId('devices-mesh-admin-error')).toHaveTextContent(
      'This grant already changed. The grant is no longer in the policy. Showing the current grants.',
    );
    expect(mesh.status.mock.calls.length).toBeGreaterThan(reads);
  });

  it('given the daemon refuses, should show why', async () => {
    const mesh = meshFollower(rosterReply(true), () =>
      Promise.resolve({
        type: 'error',
        code: 'POLICY',
        message: 'the policy is locked',
      } as Response),
    );
    const studio = await studioRow(mesh);
    fireEvent.click(within(studio).getByRole('button', { name: 'Remove from Mesh…' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }),
    );
    expect(await screen.findByTestId('devices-mesh-admin-error')).toHaveTextContent(
      'the policy is locked',
    );
  });

  describe('device joins (C46, rulings 17, 28 and 31)', () => {
    const USED = 1_900_000_000;
    const EXPIRES = 1_900_000_300;
    const INVITE = '{"type":"pu-mesh-invite","v":1}';
    const join = (member: string, name: string, via: string) => ({
      member_id: member,
      name,
      at: USED,
      expires_at: USED + 86_400,
      via,
      fingerprint: member.slice(0, 8),
    });
    // The joins come only from the stream (ruling 31): a snapshot's `pending`.
    const snapshotWith = (...pending: ReturnType<typeof join>[]) => meshSnapshot({ pending });
    const PHONE = join('d-abcdefgh23456712', "Jo's iPhone", 'm-this');
    const TABLET = join('d-q7k2m4p9zzzzzzzz', 'iPad', 'm-studio');

    function joinsFollower(
      admin: boolean,
      reply?: (request: MeshAdminRequest) => Promise<Response>,
    ) {
      return meshFollower(
        rosterReply(admin),
        reply ??
          ((request) =>
            Promise.resolve(
              (request.type === 'mesh_device_invite'
                ? { type: 'mesh_device_invite_result', payload: INVITE, expires_at: EXPIRES }
                : { type: 'ok' }) as Response,
            )),
      );
    }

    async function withJoins(mesh: ReturnType<typeof meshFollower>) {
      await studioRow(mesh);
      mesh.send(snapshotWith(PHONE, TABLET));
      return screen.findByTestId('devices-mesh-joins');
    }

    it('given Add a phone or tablet…, should show the invite QR and when it expires', async () => {
      const mesh = joinsFollower(true);
      await studioRow(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Add a phone or tablet…' }));
      const sheet = await screen.findByTestId('devices-mesh-invite');
      expect(await within(sheet).findByRole('img', { name: 'Invite QR code' })).toBeVisible();
      expect(within(sheet).getByTestId('devices-mesh-invite-expires')).toHaveTextContent(
        `Expires at ${localTime(EXPIRES)}`,
      );
      expect(mesh.request.mock.calls.map(([sent]) => sent)).toEqual([
        { type: 'mesh_device_invite' },
      ]);
    });

    it('given New code, should ask for another invite', async () => {
      const mesh = joinsFollower(true);
      await studioRow(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Add a phone or tablet…' }));
      const sheet = await screen.findByTestId('devices-mesh-invite');
      await within(sheet).findByRole('img', { name: 'Invite QR code' });
      fireEvent.click(within(sheet).getByRole('button', { name: 'New code' }));
      await waitFor(() => {
        expect(mesh.request).toHaveBeenCalledTimes(2);
      });
      expect(mesh.request.mock.calls.map(([sent]) => sent)).toEqual([
        { type: 'mesh_device_invite' },
        { type: 'mesh_device_invite' },
      ]);
    });

    it('given an invite past its expiry, should say so until New code', async () => {
      let expiresAt = EXPIRES;
      const invite = vi.fn(() => Promise.resolve({ payload: INVITE, expiresAt }));
      render(<MeshInviteSheet invite={invite} onDone={() => undefined} now={() => EXPIRES + 1} />);
      expect(await screen.findByTestId('devices-mesh-invite-expired')).toHaveTextContent(
        'This code has expired. Choose New code.',
      );
      expect(screen.queryByRole('img', { name: 'Invite QR code' })).toBeNull();
      expiresAt = EXPIRES + 600;
      fireEvent.click(screen.getByRole('button', { name: 'New code' }));
      expect(await screen.findByRole('img', { name: 'Invite QR code' })).toBeVisible();
      expect(screen.queryByTestId('devices-mesh-invite-expired')).toBeNull();
    });

    it('given New code before the last answer lands, should show only the latest invite', async () => {
      // Each invite replaces the daemon's last one: an older answer landing late is a dead code.
      const answers: ((invite: { payload: string; expiresAt: number }) => void)[] = [];
      const invite = vi.fn(
        () =>
          new Promise<{ payload: string; expiresAt: number }>((resolve) => {
            answers.push(resolve);
          }),
      );
      render(<MeshInviteSheet invite={invite} onDone={() => undefined} now={() => USED} />);
      await waitFor(() => {
        expect(answers).toHaveLength(1);
      });
      fireEvent.click(screen.getByRole('button', { name: 'New code' }));
      await waitFor(() => {
        expect(answers).toHaveLength(2);
      });
      await act(async () => {
        answers[1]?.({ payload: 'B', expiresAt: EXPIRES + 600 });
        await Promise.resolve();
      });
      await act(async () => {
        answers[0]?.({ payload: 'A', expiresAt: EXPIRES });
        await Promise.resolve();
      });
      expect(screen.getByTestId('devices-mesh-invite-expires')).toHaveTextContent(
        `Expires at ${localTime(EXPIRES + 600)}`,
      );
    });

    it('given waiting joins, should list each with its fingerprint, when its invite was used and via', async () => {
      const mesh = joinsFollower(true);
      await withJoins(mesh);
      const phone = screen.getByTestId(`devices-mesh-pending-${PHONE.member_id}`);
      expect(phone).toHaveTextContent("Jo's iPhone");
      expect(phone).toHaveTextContent('d-abcdef');
      expect(phone).toHaveTextContent(`Invite used at ${localTime(USED)}`);
      // Held by this computer: no "via".
      expect(phone).not.toHaveTextContent('via');
      const tablet = screen.getByTestId(`devices-mesh-pending-${TABLET.member_id}`);
      expect(tablet).toHaveTextContent('d-q7k2m4');
      expect(tablet).toHaveTextContent('via studio');
    });

    it('given Approve…, should show the compare text and send Manage on every computer by default', async () => {
      const mesh = joinsFollower(true);
      await withJoins(mesh);
      fireEvent.click(screen.getByRole('button', { name: "Approve… Jo's iPhone" }));
      const sheet = screen.getByRole('dialog', { name: "Add Jo's iPhone to the mesh?" });
      expect(sheet).toHaveTextContent(
        `Check that the phone shows d-abcdef before you approve. Invite used at ${localTime(USED)}.`,
      );
      expect(within(sheet).getByRole('radio', { name: /^Manage:/ })).toBeChecked();
      expect(within(sheet).getByRole('combobox', { name: 'On' })).toHaveValue('*computers');
      fireEvent.click(within(sheet).getByRole('button', { name: 'Approve' }));
      await waitFor(() => {
        expect(mesh.request).toHaveBeenCalled();
      });
      expect(mesh.request.mock.calls.map(([sent]) => sent)).toEqual([
        approveRequest(PHONE.member_id, 'manage', '*computers'),
      ]);
      expect(screen.queryByRole('dialog', { name: "Add Jo's iPhone to the mesh?" })).toBeNull();
    });

    it('given Approve… with Control on one computer, should send exactly that', async () => {
      const mesh = joinsFollower(true);
      await withJoins(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Approve… iPad' }));
      const sheet = screen.getByRole('dialog', { name: 'Add iPad to the mesh?' });
      expect(
        Array.from(
          within(sheet).getByRole('combobox', { name: 'On' }).querySelectorAll('option'),
          (o) => o.textContent,
        ),
      ).toEqual(['Every machine', 'laptop', 'studio', 'attic']);
      fireEvent.click(within(sheet).getByRole('radio', { name: /^Control:/ }));
      fireEvent.change(within(sheet).getByRole('combobox', { name: 'On' }), {
        target: { value: 'm-studio' },
      });
      fireEvent.click(within(sheet).getByRole('button', { name: 'Approve' }));
      await waitFor(() => {
        expect(mesh.request).toHaveBeenCalled();
      });
      expect(mesh.request.mock.calls.map(([sent]) => sent)).toEqual([
        approveRequest(TABLET.member_id, 'control', 'm-studio'),
      ]);
    });

    it('given Refuse…, should ask first and send mesh_device_refuse only on confirm', async () => {
      const mesh = joinsFollower(true);
      await withJoins(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Refuse… iPad' }));
      const asked = screen.getByRole('alertdialog', { name: 'Refuse iPad?' });
      expect(asked).toHaveTextContent(
        "iPad won't join the mesh, and the phone is told its request was refused.",
      );
      fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
      expect(mesh.request).not.toHaveBeenCalled();

      fireEvent.click(screen.getByRole('button', { name: 'Refuse… iPad' }));
      fireEvent.click(
        within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Refuse' }),
      );
      await waitFor(() => {
        expect(mesh.request).toHaveBeenCalledWith({
          type: 'mesh_device_refuse',
          member: TABLET.member_id,
        });
      });
    });

    it('given the daemon refuses an approval, should show why on the admin error line', async () => {
      const mesh = joinsFollower(true, () =>
        Promise.resolve({ type: 'error', code: 'X', message: 'the invite expired' } as Response),
      );
      await withJoins(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Approve… iPad' }));
      fireEvent.click(
        within(screen.getByRole('dialog', { name: 'Add iPad to the mesh?' })).getByRole('button', {
          name: 'Approve',
        }),
      );
      expect(await screen.findByTestId('devices-mesh-admin-error')).toHaveTextContent(
        'the invite expired',
      );
    });

    it('given the computer holding a join is unreachable, should name that computer, not the device', async () => {
      // A holder that can't be reached answers with no detail (PeerError::into_response).
      const mesh = joinsFollower(true, () =>
        Promise.resolve({
          type: 'error',
          code: 'PEER_UNREACHABLE',
          message: 'no route',
        } as Response),
      );
      await withJoins(mesh);
      fireEvent.click(screen.getByRole('button', { name: 'Approve… iPad' }));
      fireEvent.click(
        within(screen.getByRole('dialog', { name: 'Add iPad to the mesh?' })).getByRole('button', {
          name: 'Approve',
        }),
      );
      const error = await screen.findByTestId('devices-mesh-admin-error');
      expect(error).toHaveTextContent("Can't reach studio");
      expect(error).not.toHaveTextContent('iPad');
    });

    it('given a computer that is not an admin, should list the joins with no buttons and say who approves', async () => {
      const mesh = joinsFollower(false);
      const joins = await withJoins(mesh);
      expect(within(joins).getByTestId(`devices-mesh-pending-${PHONE.member_id}`)).toBeVisible();
      expect(within(joins).queryAllByRole('button')).toEqual([]);
      expect(screen.getByTestId('devices-mesh-pending-not-admin')).toHaveTextContent(
        'An admin approves it in Settings › Devices on their machine.',
      );
    });
  });
});

describe('SettingsDevicesView', () => {
  it('given no mesh, this PC should go by its host name, with This PC as its caption', () => {
    hostNameStore.setState({ hostName: 'STUDIO-PC' });
    renderDevices();
    const thisPc = screen.getByTestId('devices-this-pc');
    expect(thisPc).toHaveTextContent('STUDIO-PC');
    expect(thisPc).toHaveTextContent('This PC');
    expect(within(thisPc).queryByRole('button', { name: 'Rename…' })).toBeNull();
  });

  it('given this PC and an SSH computer, should list this PC and SSH computers', () => {
    const { removeMachine } = renderDevices();
    const computers = screen.getByTestId('devices-computers');
    const thisPc = within(computers).getByTestId('devices-this-pc');
    // Outside a mesh its name says it already, so there is no caption.
    expect(within(thisPc).getAllByText('This PC')).toHaveLength(1);
    expect(within(thisPc).queryByRole('img', { name: /^Reached over/ })).toBeNull();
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
  });

  it('given C47, should offer no LANP pairing, phone rows or phone-network setting', () => {
    renderDevices();
    expect(screen.queryByTestId('devices-phones')).toBeNull();
    expect(screen.queryByTestId('devices-add')).toBeNull();
    expect(screen.queryByRole('switch', { name: 'Allow phones on this network' })).toBeNull();
    expect(screen.queryByText('Retry pending pairing revocations')).toBeNull();
  });

  it("given a computer row, Home… should close Settings and open that computer's Home launcher (MESH-ONE)", () => {
    const box = machine('m-1', 'linux-box', 'jono@box');
    const stopped = {
      ...machine('m-2', 'attic', 'jono@attic'),
      discoverHome: vi.fn(),
    } as unknown as MachineState;
    const reachable = {
      ...box,
      discoverHome: vi.fn(),
    } as unknown as MachineState;
    Object.assign(stopped, {
      snapshot: () => ({
        ...machine('m-2', 'attic', 'jono@attic').snapshot(),
        state: { kind: 'connected', daemon: { kind: 'stopped' } },
      }),
    });
    const { app } = renderDevices({ machines: [reachable, stopped] });
    const hide = vi.spyOn(app, 'setShowSettings');

    fireEvent.click(
      within(screen.getByTestId('devices-this-pc')).getByRole('button', { name: 'Home…' }),
    );
    expect(hide).toHaveBeenCalledWith(false);
    expect(palette.showMachinePalette).toHaveBeenLastCalledWith(app, 'local');

    fireEvent.click(
      within(screen.getByTestId('devices-computer-m-1')).getByRole('button', { name: 'Home…' }),
    );
    expect(palette.showMachinePalette).toHaveBeenLastCalledWith(app, 'm-1');
    // A computer whose daemon is not running has no Home to open.
    expect(
      within(screen.getByTestId('devices-computer-m-2')).getByRole('button', { name: 'Home…' }),
    ).toBeDisabled();
  });

  it("given an SSH computer, should offer the sidebar's computer controls on its row (MESH-ONE)", () => {
    const base = machine('m-1', 'linux-box', 'jono@box');
    let state: { kind: string; daemon?: { kind: string } } = {
      kind: 'connected',
      daemon: { kind: 'stopped' },
    };
    let actionError: string | null = 'ssh failed';
    const calls = {
      connect: vi.fn(),
      disconnect: vi.fn(),
      startDaemon: vi.fn(),
      showHiddenProjects: vi.fn(),
      dismissError: vi.fn(),
    };
    const box = {
      ...base,
      ...calls,
      connectionLog: [],
      snapshot: () => ({ ...base.snapshot(), state, actionError, hiddenProjectCount: 2 }),
    } as unknown as MachineState;
    const { app } = renderDevices({ machines: [box] });
    const rerender = () => {
      act(() => {
        app.store.setState((current) => ({ projectRevision: current.projectRevision + 1 }));
      });
    };
    const actions = screen.getByTestId('devices-machine-actions-m-1');
    fireEvent.click(within(actions).getByRole('button', { name: 'Start Daemon' }));
    expect(calls.startDaemon).toHaveBeenCalledTimes(1);
    fireEvent.click(within(actions).getByRole('button', { name: 'Show Hidden Projects (2)' }));
    expect(calls.showHiddenProjects).toHaveBeenCalledTimes(1);
    fireEvent.click(within(actions).getByRole('button', { name: 'Disconnect' }));
    expect(calls.disconnect).toHaveBeenCalledWith({ remember: true });
    fireEvent.click(within(actions).getByRole('button', { name: 'Connection Log…' }));
    expect(screen.getByRole('dialog', { name: /Connection Log/ })).toBeInTheDocument();

    // Its failed action shows on the row; no refusal to grant past, so only Dismiss Error.
    const error = screen.getByTestId('devices-machine-error-m-1');
    expect(error).toHaveTextContent('ssh failed');
    expect(within(error).queryByRole('button', { name: 'Grant…' })).toBeNull();
    fireEvent.click(within(error).getByRole('button', { name: 'Dismiss Error' }));
    expect(calls.dismissError).toHaveBeenCalledTimes(1);

    state = { kind: 'disconnected' };
    actionError = null;
    rerender();
    const after = screen.getByTestId('devices-machine-actions-m-1');
    expect(within(after).queryByRole('button', { name: 'Start Daemon' })).toBeNull();
    fireEvent.click(within(after).getByRole('button', { name: 'Connect' }));
    expect(calls.connect).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('devices-machine-error-m-1')).toBeNull();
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
