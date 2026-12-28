// Settings › Machines & devices (V5): the list, each detail pane, joins and first run.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { MachineState } from '../../state/appState.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { MeshInviteSheet } from './MeshJoinSheets.tsx';
import { localTime } from '../../model/meshDeviceJoin.ts';
import { meshDay } from '../../model/meshDeviceText.ts';
import { MachinesView } from './MachinesView.tsx';
import { SettingsView } from './SettingsView.tsx';
import type { MeshAdminRequest, MeshFollower } from '../../services/meshStream.ts';
import { MESH_PRESETS, type MeshPolicyGrant, type MeshPreset } from '../../model/meshGrants.ts';
import { PRESETS } from '../../model/machinesPage.ts';
import type { Response, UpdateState } from '../../protocol';
import { MEMBERS, type RosterOptions, meshFollower, rosterReply } from '../../test/meshDaemon.ts';
import { meshSnapshot } from '../../test/meshSnapshot.ts';
import { hostNameStore } from '../../services/hostName.ts';

function machine(id: string, name: string): MachineState {
  return {
    machine: { id, name },
    projects: [],
    unsavedFileNames: [],
    snapshot: () => ({
      id,
      name,
      state: { kind: 'connected', daemon: { kind: 'running' } },
      statusText: 'Connected',
      actionError: null,
      hiddenProjectCount: 0,
    }),
    disconnect: vi.fn(),
  } as unknown as MachineState;
}

const NOW = 1_000;

function renderPage({
  mesh = meshFollower().follower,
  machines = [],
}: { mesh?: MeshFollower; machines?: MachineState[] } = {}) {
  const app = makeTestApp();
  app.store.setState({ machines });
  render(
    <AppStateContext.Provider value={app}>
      <MachinesView app={app} mesh={mesh} version="0.18.0" now={() => NOW} />
    </AppStateContext.Provider>,
  );
  return { app };
}

afterEach(() => {
  vi.restoreAllMocks();
  hostNameStore.setState({ hostName: null });
});

/**
 * A daemon that keeps the phone's grants as pu_core does: a grant is added, an exact ungrant takes
 * away one equal grant or is refused, and each signature rewrites the old ones it carries over.
 */
function grantingDaemon(
  held: readonly MeshPolicyGrant[],
  carry: (grant: MeshPolicyGrant) => MeshPolicyGrant = (grant) => grant,
) {
  let grants = [...held];
  const mesh = meshFollower(rosterReply({ grants }), (request) => {
    if (request.type === 'mesh_grant') {
      grants = [...grants.map(carry), request.grant];
    } else if (request.type === 'mesh_ungrant') {
      const exact = JSON.stringify(request.exact);
      const at = grants.findIndex((grant) => JSON.stringify(grant) === exact);
      if (at < 0) {
        return Promise.resolve({
          type: 'error',
          code: 'MESH_GRANT_NOT_FOUND',
          message: 'that grant is not in the policy',
        } as Response);
      }
      grants = grants.filter((_, index) => index !== at).map(carry);
    }
    return Promise.resolve({ type: 'ok' } as Response);
  });
  mesh.status.mockImplementation(() => Promise.resolve(rosterReply({ grants })));
  return { ...mesh, grants: () => grants };
}

/** A preset as v0.17 signed it (`v017` in crates/pu-core/src/mesh/policy.rs). */
function v017Preset(preset: MeshPreset): string[] {
  const since = ['machine_stats', 'subscribe_machine_stats'];
  return [...MESH_PRESETS[preset].filter((op) => !since.includes(op)), 'point_guard'];
}

/** What a signature does to each grant it carries over (`upgrade_v017_grants`). */
function upgradeV017(held: MeshPolicyGrant): MeshPolicyGrant {
  const same = (ops: readonly string[]) =>
    ops.length === held.ops.length && ops.every((op) => held.ops.includes(op));
  const preset = PRESETS.find((candidate) => same(v017Preset(candidate)));
  return preset === undefined ? held : { ...held, ops: [...MESH_PRESETS[preset]] };
}

const ONLINE = {
  member_id: 'm-studio',
  state: 'ok',
  route: 'direct',
  address: '10.0.0.5:7443',
  rtt_ms: 12,
  since: 1,
  daemon_version: '0.17.2',
  policy_version: 4,
};
const OFFLINE = {
  member_id: 'm-studio',
  state: 'unreachable',
  since: 1,
  last_seen: 700,
  tried: [
    { candidate: '10.0.0.5:7443', skipped: 'timeout', route: 'direct' },
    { candidate: '100.65.0.2:7443', skipped: 'unreachable', route: 'hub' },
  ],
};

const row = (id: string) => screen.getByTestId(`machines-row-${id}`);

/** Opens `id`'s detail, once the list has it. */
async function openDetail(id: string): Promise<HTMLElement> {
  fireEvent.click(await screen.findByTestId(`machines-row-${id}`));
  return screen.getByTestId(`machines-detail-${id}`);
}

function choose(detail: HTMLElement, title: string) {
  fireEvent.click(within(detail).getByRole('button', { name: /^More actions/ }));
  fireEvent.click(within(detail).getByRole('menuitem', { name: title }));
}

function menuTitles(detail: HTMLElement): (string | null)[] {
  const more = within(detail).queryByRole('button', { name: /^More actions/ });
  if (more === null) return [];
  fireEvent.click(more);
  const titles = within(detail)
    .getAllByRole('menuitem')
    .map((item) => item.textContent);
  fireEvent.click(more);
  return titles;
}

const sent = (mesh: ReturnType<typeof meshFollower>) =>
  mesh.request.mock.calls.map(([request]) => request);

describe('the list', () => {
  it('should list this PC first, then each machine and device in one line', async () => {
    const mesh = meshFollower(
      rosterReply({
        grants: [{ from: 'd-phone', to: '*computers', ops: [...MESH_PRESETS.control] }],
      }),
    );
    renderPage({ mesh: mesh.follower });
    await screen.findByTestId('machines-row-m-this');
    mesh.send(
      meshSnapshot({
        members: [ONLINE],
        device_sessions: [
          { session: 's-1', member_id: 'd-phone', since: 1, address: 'x', via_hub: false },
        ],
      }),
    );
    expect(screen.getAllByTestId(/^machines-row-/).map((item) => item.textContent)).toEqual([
      'laptopThis PCAdminYou',
      'atticChecking…',
      'studioConnected · 12 ms',
      'phoneCan control · active now',
    ]);
    expect(screen.getByText('3 machines · 1 phone or tablet')).toBeVisible();
    // This PC's detail shows until another is chosen.
    expect(screen.getByTestId('machines-this-pc')).toBeVisible();

    mesh.send(meshSnapshot({ members: [OFFLINE] }));
    expect(row('m-studio')).toHaveTextContent("Can't reach · last seen 5 min ago");
  });

  it('should never mention SSH, Home or operation names', async () => {
    const mesh = meshFollower(
      rosterReply({ grants: [{ from: 'd-phone', to: 'm-studio', ops: ['fs_read'] }] }),
    );
    renderPage({ mesh: mesh.follower });
    for (const id of ['m-studio', 'd-phone']) {
      await openDetail(id);
      expect(screen.getByTestId('settings-machines')).not.toHaveTextContent(/SSH|Home…|fs_read/);
    }
  });

  it('given the mesh stream drops, should clear the states and wait for the daemon', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    await screen.findByTestId('machines-row-m-studio');
    mesh.streamState('subscribed');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    expect(screen.queryByTestId('machines-waiting')).toBeNull();
    mesh.streamState('retrying');
    expect(screen.getByTestId('machines-waiting')).toHaveTextContent(
      "PurePoint's daemon on this PC",
    );
    expect(row('m-studio')).toHaveTextContent('Checking…');
  });

  describe('given a policy conflict (V9)', () => {
    const conflicted = (recovery: boolean, admin = true) =>
      meshFollower(
        rosterReply({
          admin,
          status: {
            policy_conflict: {
              signer: 'm-studio',
              version: 5,
              recovery,
              message: 'studio signed a mesh policy that conflicts.',
            },
          },
        }),
      );

    it("should show the daemon's words, and sign again on an admin", async () => {
      const mesh = conflicted(false);
      renderPage({ mesh: mesh.follower });
      const notice = await screen.findByTestId('machines-conflict');
      expect(notice).toHaveTextContent('studio signed a mesh policy that conflicts.');
      fireEvent.click(within(notice).getByRole('button', { name: 'Sign again' }));
      await waitFor(() => {
        // Its own name: a new signature that changes nothing else.
        expect(sent(mesh)).toEqual([{ type: 'mesh_rename', member: 'm-this', name: 'laptop' }]);
      });
    });

    it('should send anyone else to an admin', async () => {
      renderPage({ mesh: conflicted(false, false).follower });
      const notice = await screen.findByTestId('machines-conflict');
      expect(notice).toHaveTextContent('Ask an admin to sign again.');
      expect(within(notice).queryByRole('button')).toBeNull();
    });

    it('given this PC is no admin, should settle it all the same, and say it becomes one', async () => {
      renderPage({ mesh: conflicted(true, false).follower });
      const notice = await screen.findByTestId('machines-conflict');
      fireEvent.click(within(notice).getByRole('button', { name: 'Use the recovery key…' }));
      const dialog = screen.getByRole('dialog', { name: 'Settle with the recovery key' });
      expect(dialog).toHaveAccessibleDescription(
        /what this PC has now\. This PC becomes an admin\.$/,
      );
      expect(within(dialog).getByRole('button', { name: 'Settle' })).toBeVisible();
    });

    it('should ask for the recovery key when only that settles it', async () => {
      const mesh = conflicted(true);
      renderPage({ mesh: mesh.follower });
      const notice = await screen.findByTestId('machines-conflict');
      expect(within(notice).queryByRole('button', { name: 'Sign again' })).toBeNull();
      fireEvent.click(within(notice).getByRole('button', { name: 'Use the recovery key…' }));
      const dialog = screen.getByRole('dialog');
      expect(within(dialog).getByRole('button', { name: 'Settle' })).toBeDisabled();
      expect(dialog).not.toHaveAccessibleDescription(/becomes an admin/);
      const field = within(dialog).getByLabelText('Recovery key');
      fireEvent.change(field, { target: { value: 'paper' } });
      fireEvent.keyDown(field, { key: 'Enter' });
      await waitFor(() => {
        expect(sent(mesh)).toEqual([{ type: 'mesh_recover', recovery_key: 'paper' }]);
      });
    });
  });
});

describe('a machine', () => {
  it('given it is connected, should show its route and that it is a full member, with no presets', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    expect(detail).toHaveTextContent('Direct, 12 ms');
    expect(detail).toHaveTextContent('PurePoint 0.17.2 · update available');
    expect(detail).toHaveTextContent('Version 4 · up to date');
    expect(within(detail).getByTestId('machines-member')).toHaveTextContent(
      'studio can see and run agents on every machine in the mesh',
    );
    expect(within(detail).queryByRole('radio')).toBeNull();
    expect(within(detail).queryByRole('button', { name: 'Customize…' })).toBeNull();
    expect(menuTitles(detail)).toEqual([
      'Rename…',
      'Restart PurePoint…',
      'Update…',
      'Remove from mesh…',
    ]);
  });

  it('given it is offline, should say what to do, fold what was tried, and offer Wake', async () => {
    const connect = vi.fn();
    const studio = { ...machine('m-studio', 'studio'), connect } as unknown as MachineState;
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower, machines: [studio] });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OFFLINE] }));
    expect(detail).toHaveTextContent("PurePoint couldn't reach studio.");
    const tried = within(detail).getByTestId('machines-tried');
    expect(tried).not.toHaveAttribute('open');
    expect(tried).toHaveTextContent('What PurePoint tried (2 addresses)');
    expect(within(tried).getAllByRole('listitem', { hidden: true })).toHaveLength(2);
    expect(tried).toHaveTextContent('100.65.0.2:7443through the hub · unreachable');

    fireEvent.click(within(detail).getByRole('button', { name: 'Try Again' }));
    expect(connect).toHaveBeenCalledTimes(1);
    fireEvent.click(within(detail).getByRole('button', { name: 'Wake' }));
    expect(await screen.findByText(/Asked studio to wake/)).toBeVisible();
    expect(sent(mesh)).toEqual([{ type: 'mesh_wake', member: 'm-studio', via: null }]);
  });

  it('given it runs an older PurePoint, should not offer Wake but say to update it there', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [{ ...OFFLINE, state: 'version', tried: [] }] }));
    expect(detail).toHaveTextContent('Update PurePoint on that machine.');
    expect(within(detail).queryByRole('button', { name: 'Wake' })).toBeNull();
    expect(menuTitles(detail)).toEqual(['Rename…', 'Remove from mesh…']);
  });

  it('should restart only after asking', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    choose(detail, 'Restart PurePoint…');
    const asked = screen.getByRole('alertdialog', { name: 'Restart PurePoint on studio?' });
    expect(asked).toHaveTextContent('Its agents stop, and can be resumed');
    fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
    expect(mesh.request).not.toHaveBeenCalled();
  });

  /** studio's record of an update, `phase` and all. */
  const updateReply = (update: Partial<UpdateState>): Response => ({
    type: 'update_status',
    member: 'm-studio',
    update: {
      id: 'up-1',
      phase: 'downloading',
      from_version: '0.17.2',
      to_version: null,
      message: null,
      started_at: NOW,
      updated_at: NOW,
      ...update,
    },
  });

  it('should say what an update stops, then ask, and show it until it is done', async () => {
    const mesh = meshFollower(rosterReply(), () => Promise.resolve(updateReply({})));
    const studio = machine('m-studio', 'studio');
    const send = vi.fn(() =>
      Promise.resolve({
        type: 'machine_stats',
        agents_resumable: 2,
        agents_ending: 1,
      } as Response),
    );
    renderPage({
      mesh: mesh.follower,
      machines: [Object.assign(studio, { client: { send } })],
    });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    vi.useFakeTimers();
    try {
      // An older machine has Update… in its header too.
      fireEvent.click(within(detail).getByRole('button', { name: 'Update…' }));
      await act(() => vi.advanceTimersByTimeAsync(0));
      const asked = screen.getByRole('alertdialog', { name: 'Update PurePoint on studio?' });
      expect(send).toHaveBeenCalledWith({ type: 'machine_stats' });
      expect(asked).toHaveTextContent(
        '2 agents will stop. You can resume them afterwards. 1 terminal will close.',
      );
      expect(mesh.request).not.toHaveBeenCalled();
      fireEvent.click(within(asked).getByRole('button', { name: 'Update' }));
      await act(() => vi.advanceTimersByTimeAsync(0));
      expect(sent(mesh)).toEqual([{ type: 'mesh_update', member: 'm-studio', version: null }]);
      const line = within(detail).getByTestId('machines-update');
      expect(line).toHaveTextContent('Downloading…');
      expect(within(detail).queryByRole('button', { name: 'Update…' })).toBeNull();

      // It restarts: no answer for a while is part of that.
      mesh.updateStatus.mockResolvedValue(updateReply({ phase: 'restarting' }));
      await act(() => vi.advanceTimersByTimeAsync(2_000));
      mesh.updateStatus.mockResolvedValue({ type: 'error', code: 'PEER_UNREACHABLE', message: '' });
      mesh.send(meshSnapshot({ members: [OFFLINE] }));
      await act(() => vi.advanceTimersByTimeAsync(60_000));
      expect(line).toHaveTextContent('Restarting…');

      mesh.updateStatus.mockResolvedValue(updateReply({ phase: 'done', to_version: '0.18.0' }));
      await act(() => vi.advanceTimersByTimeAsync(2_000));
      expect(line).toHaveTextContent('Updated to 0.18.0');
      const reads = mesh.updateStatus.mock.calls.length;
      await act(() => vi.advanceTimersByTimeAsync(60_000));
      expect(mesh.updateStatus).toHaveBeenCalledTimes(reads);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ['another dialog opened', 'Rename'],
    ['another machine was selected', null],
  ])('given %s while the machine is asked what stops, should not ask', async (_, dialog) => {
    let answer: (stats: Response) => void = () => undefined;
    const send = vi.fn(
      () =>
        new Promise<Response>((resolve) => {
          answer = resolve;
        }),
    );
    const mesh = meshFollower(rosterReply(), () => Promise.resolve(updateReply({})));
    const studio = Object.assign(machine('m-studio', 'studio'), { client: { send } });
    renderPage({ mesh: mesh.follower, machines: [studio] });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    choose(detail, 'Update…');
    if (dialog === null) await openDetail('m-attic');
    else choose(detail, `${dialog}…`);
    await act(async () => {
      answer({ type: 'machine_stats', agents_resumable: 1, agents_ending: 0 } as Response);
      await Promise.resolve();
    });
    expect(send).toHaveBeenCalledOnce();
    expect(screen.queryByRole('alertdialog', { name: /^Update PurePoint/ })).toBeNull();
    if (dialog !== null) expect(screen.getByRole('dialog')).toHaveTextContent(dialog);
  });

  it('given a refused update, should say why on its page and offer Try Again', async () => {
    const mesh = meshFollower(rosterReply(), () =>
      Promise.resolve({
        type: 'error',
        code: 'UPDATE_UNSUPPORTED',
        message: 'Open PurePoint on studio and try again.',
      } as Response),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    choose(detail, 'Update…');
    // This PC has no connection to ask what runs there.
    const asked = await screen.findByRole('alertdialog');
    expect(asked).toHaveTextContent('Agents and terminals running there will stop.');
    fireEvent.click(within(asked).getByRole('button', { name: 'Update' }));
    const line = await within(detail).findByRole('alert');
    expect(line).toHaveTextContent("Couldn't update. Open PurePoint on studio and try again.");
    fireEvent.click(within(line).getByRole('button', { name: 'Try Again' }));
    expect(await screen.findByRole('alertdialog')).toHaveTextContent('Update PurePoint on studio?');
  });

  it('given an update asked for elsewhere that failed, should show it when the page opens', async () => {
    const mesh = meshFollower(rosterReply());
    mesh.updateStatus.mockResolvedValue(
      updateReply({ phase: 'failed', message: 'The download from GitHub stopped.' }),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    expect(await within(detail).findByTestId('machines-update')).toHaveTextContent(
      "Couldn't update. The download from GitHub stopped.",
    );
  });

  it('given Rename…, should check the name as typed and keep the refusal under the field', async () => {
    const mesh = meshFollower(rosterReply(), (request) =>
      Promise.resolve(
        (request.type === 'mesh_rename' && request.name === 'attic2'
          ? { type: 'error', code: 'MESH', message: 'the name is taken by attic2' }
          : { type: 'ok' }) as Response,
      ),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    choose(detail, 'Rename…');
    const dialog = screen.getByRole('dialog', { name: 'Rename studio' });
    const field = within(dialog).getByRole('textbox', { name: 'Name' });
    const rename = within(dialog).getByRole('button', { name: 'Rename' });
    expect(rename).toBeDisabled();
    fireEvent.change(field, { target: { value: 'Laptop' } });
    expect(within(dialog).getByRole('alert')).toHaveTextContent('laptop already has this name.');
    expect(rename).toBeDisabled();
    fireEvent.change(field, { target: { value: 'attic2' } });
    fireEvent.click(rename);
    expect(await within(dialog).findByTestId('machines-rename-refusal')).toHaveTextContent(
      'taken by attic2',
    );
    fireEvent.change(field, { target: { value: ' studio-pc ' } });
    fireEvent.click(rename);
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Rename studio' })).toBeNull();
    });
    expect(sent(mesh).at(-1)).toEqual({
      type: 'mesh_rename',
      member: 'm-studio',
      name: 'studio-pc',
    });
  });

  it('given Remove from mesh… on an admin, should ask, then ask for the recovery key', async () => {
    const mesh = meshFollower(rosterReply(), (request) =>
      Promise.resolve(
        (request.type === 'mesh_revoke' && request.recovery_key == null
          ? { type: 'error', code: 'RECOVERY_KEY_NEEDED', message: 'needs the recovery key' }
          : request.type === 'mesh_revoke' && request.recovery_key !== 'paper'
            ? { type: 'error', code: 'RECOVERY_KEY_INVALID', message: 'no' }
            : { type: 'ok' }) as Response,
      ),
    );
    renderPage({ mesh: mesh.follower });
    choose(await openDetail('m-studio'), 'Remove from mesh…');
    const asked = screen.getByRole('alertdialog', { name: 'Remove studio from the mesh?' });
    expect(mesh.request).not.toHaveBeenCalled();
    fireEvent.click(within(asked).getByRole('button', { name: 'Remove' }));
    const paper = await screen.findByRole('dialog', {
      name: 'Enter the recovery key to remove studio',
    });
    fireEvent.change(within(paper).getByLabelText('Recovery key'), {
      target: { value: 'papre' },
    });
    fireEvent.click(within(paper).getByRole('button', { name: 'Remove' }));
    // Wrong: said there, with the dialog still open for another.
    expect(await within(paper).findByRole('alert')).toHaveTextContent("That isn't a recovery key");
    const field = within(paper).getByLabelText('Recovery key');
    fireEvent.change(field, { target: { value: ' paper ' } });
    fireEvent.keyDown(field, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(sent(mesh).at(-1)).toEqual({
      type: 'mesh_revoke',
      member: 'm-studio',
      recovery_key: 'paper',
    });
  });

  it('given a PC that is not an admin, should offer only what its grants allow', async () => {
    const mesh = meshFollower(rosterReply({ admin: false }));
    mesh.follower.store.setState({
      grants: new Map([['m-studio', { all: false, ops: [{ op: 'daemon_restart' }] }]]),
    });
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    act(() => {
      mesh.follower.store.setState({
        grants: new Map([['m-studio', { all: false, ops: [{ op: 'daemon_restart' }] }]]),
      });
    });
    expect(menuTitles(detail)).toEqual(['Restart PurePoint…']);
    // It runs an older version, so its page says why Update… is missing.
    const said = "This PC isn't allowed to update studio.";
    expect(detail).toHaveTextContent(said);
    mesh.send(meshSnapshot({ members: [{ ...ONLINE, daemon_version: '0.18.0' }] }));
    expect(detail).not.toHaveTextContent(said);
    mesh.send(meshSnapshot({ members: [OFFLINE] }));
    expect(detail).not.toHaveTextContent(said);
  });

  it('should keep its connection controls in the menu, and show its failed action', async () => {
    const base = machine('m-studio', 'studio');
    let state: object = { kind: 'connected', daemon: { kind: 'running' } };
    let actionError: string | null = 'Could not list projects';
    const calls = {
      connect: vi.fn(),
      disconnect: vi.fn(),
      showHiddenProjects: vi.fn(),
      dismissError: vi.fn(),
    };
    const studio = {
      ...base,
      ...calls,
      connectionLog: [],
      snapshot: () => ({ ...base.snapshot(), state, actionError, hiddenProjectCount: 2 }),
    } as unknown as MachineState;
    const mesh = meshFollower(rosterReply());
    const { app } = renderPage({ mesh: mesh.follower, machines: [studio] });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [ONLINE] }));
    choose(detail, 'Show Hidden Projects (2)');
    expect(calls.showHiddenProjects).toHaveBeenCalledTimes(1);
    choose(detail, 'Disconnect');
    expect(calls.disconnect).toHaveBeenCalledWith({ remember: true });
    const error = within(detail).getByTestId('machines-action-error');
    expect(error).toHaveTextContent('Could not list projects');
    fireEvent.click(within(error).getByRole('button', { name: 'Dismiss' }));
    expect(calls.dismissError).toHaveBeenCalledTimes(1);

    state = { kind: 'disconnected' };
    actionError = null;
    act(() => {
      app.store.setState((current) => ({ projectRevision: current.projectRevision + 1 }));
    });
    expect(row('m-studio')).toHaveTextContent('Disconnected');
    expect(menuTitles(detail)).not.toContain('Disconnect');
    fireEvent.click(within(detail).getByRole('button', { name: 'Connect' }));
    expect(calls.connect).toHaveBeenCalledTimes(1);
    choose(detail, 'Connection Log…');
    expect(screen.getByRole('dialog', { name: /Connection Log/ })).toBeInTheDocument();
  });

  it('given the daemon refuses, should show why above the page', async () => {
    const mesh = meshFollower(rosterReply(), () =>
      Promise.resolve({ type: 'error', code: 'MESH', message: 'the policy is locked' } as Response),
    );
    renderPage({ mesh: mesh.follower });
    choose(await openDetail('m-studio'), 'Remove from mesh…');
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }),
    );
    expect(await screen.findByTestId('machines-error')).toHaveTextContent('the policy is locked');
  });
});

describe('a phone or tablet', () => {
  const grant = (ops: readonly string[], to = '*computers') => ({
    from: 'd-phone',
    to,
    ops: [...ops],
    projects: null,
    expires_at: null,
  });

  it('given a preset, should grant it before taking the old access away', async () => {
    const control = grant(MESH_PRESETS.control);
    const mesh = grantingDaemon([control]);
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    expect(within(detail).getByRole('radio', { name: 'Control' })).toBeChecked();
    expect(within(detail).getByText('Create or delete worktrees').parentElement).toHaveTextContent(
      'not allowed',
    );
    expect(detail).toHaveTextContent('Every machine');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledTimes(2);
    });
    expect(sent(mesh)).toEqual([
      { type: 'mesh_grant', grant: grant(MESH_PRESETS.view) },
      { type: 'mesh_ungrant', from: 'd-phone', to: '*computers', exact: control },
    ]);
  });

  it.each(['control', 'manage'] as const)(
    'given two equal v0.17 %s grants, which the first signature rewrites, should end with only View',
    async (preset) => {
      const old = grant(v017Preset(preset));
      const mesh = grantingDaemon([old, old], upgradeV017);
      renderPage({ mesh: mesh.follower });
      const detail = await openDetail('d-phone');
      fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
      // Until it is rewritten it is none of today's presets.
      fireEvent.click(
        within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Replace' }),
      );
      await waitFor(() => {
        expect(mesh.grants()).toEqual([grant(MESH_PRESETS.view)]);
      });
      expect(screen.queryByTestId('machines-error')).toBeNull();
      // The new access came first, and the old was removed as today's preset, one grant at a time.
      expect(sent(mesh).map((request) => request.type)).toEqual([
        'mesh_grant',
        'mesh_ungrant',
        'mesh_ungrant',
      ]);
      expect(sent(mesh)[1]).toMatchObject({ exact: { ops: MESH_PRESETS[preset] } });
    },
  );

  it('given custom access, should ask before a preset replaces it', async () => {
    const custom = [grant(MESH_PRESETS.view, 'm-studio'), grant(['read', 'input'], 'm-attic')];
    const mesh = grantingDaemon(custom);
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'Control' }));
    const asked = screen.getByRole('alertdialog', { name: 'Replace custom access?' });
    expect(asked).toHaveTextContent(
      'It gets the same access on each of its machines. Any project or date limits are lost.',
    );
    fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
    expect(mesh.request).not.toHaveBeenCalled();

    fireEvent.click(within(detail).getByRole('radio', { name: 'Control' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Replace' }),
    );
    await waitFor(() => {
      expect(mesh.grants()).toEqual([
        grant(MESH_PRESETS.control, 'm-studio'),
        grant(MESH_PRESETS.control, 'm-attic'),
      ]);
    });
  });

  it('given Rename…, should rename it as a machine is', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    expect(menuTitles(detail)).toEqual(['Rename…', 'Remove from mesh…']);
    choose(detail, 'Rename…');
    const dialog = screen.getByRole('dialog', { name: 'Rename phone' });
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Name' }), {
      target: { value: 'pixel' },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Rename' }));
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_rename', member: 'd-phone', name: 'pixel' }]);
    });
  });

  it("given the new access can't be read back, should take nothing away and say so", async () => {
    const mesh = meshFollower(rosterReply({ grants: [grant(MESH_PRESETS.control)] }));
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    expect(await screen.findByTestId('machines-error')).toHaveTextContent(
      'phone still has Control access on every machine. The access changed on another machine at the same time. Try again.',
    );
    expect(sent(mesh).map((request) => request.type)).toEqual(['mesh_grant']);
  });

  it('given the old, wider access is not removed, should say it is still in force', async () => {
    const mesh = grantingDaemon([grant(MESH_PRESETS.manage)]);
    const answer = mesh.request.getMockImplementation();
    mesh.request.mockImplementation((request) =>
      request.type === 'mesh_ungrant'
        ? Promise.resolve({ type: 'error', code: 'MESH', message: 'the disk is full' } as Response)
        : (answer?.(request) ?? Promise.resolve({ type: 'ok' } as Response)),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    expect(await screen.findByTestId('machines-error')).toHaveTextContent(
      'phone still has Full access on every machine. the disk is full',
    );
    expect(within(detail).getByRole('radio', { name: 'Full access' })).toBeChecked();
  });

  it('given the daemon answers nothing after a removal, should say only what may be in force', async () => {
    const mesh = grantingDaemon([grant(MESH_PRESETS.manage)]);
    const answer = mesh.request.getMockImplementation();
    mesh.request.mockImplementation((request) => {
      if (request.type === 'mesh_ungrant') mesh.status.mockRejectedValue(new Error('gone'));
      return answer?.(request) ?? Promise.resolve({ type: 'ok' } as Response);
    });
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    expect(await screen.findByTestId('machines-error')).toHaveTextContent(
      "phone may still have Full access on every machine. This machine's PurePoint daemon didn't answer.",
    );
  });

  it('given a removal that changes nothing, should stop and say so', async () => {
    const mesh = grantingDaemon([grant(MESH_PRESETS.manage)]);
    const answer = mesh.request.getMockImplementation();
    mesh.request.mockImplementation((request) =>
      request.type === 'mesh_ungrant'
        ? Promise.resolve({ type: 'ok' } as Response)
        : (answer?.(request) ?? Promise.resolve({ type: 'ok' } as Response)),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    expect(await screen.findByTestId('machines-error')).toHaveTextContent(
      'phone still has Full access on every machine. The old access could not be removed.',
    );
  });

  it('given another admin changed its access meanwhile, should remove what is there now', async () => {
    const mesh = grantingDaemon([grant(MESH_PRESETS.manage)]);
    const answer = mesh.request.getMockImplementation();
    const send = (request: MeshAdminRequest) =>
      answer?.(request) ?? Promise.resolve({ type: 'ok' } as Response);
    let changed = false;
    mesh.request.mockImplementation(async (request) => {
      if (request.type === 'mesh_ungrant' && !changed) {
        // The other admin's policy lands first: the grant asked about is gone, another is there.
        changed = true;
        await send(request);
        await send({ type: 'mesh_grant', grant: grant(MESH_PRESETS.control) });
      }
      return send(request);
    });
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('radio', { name: 'View' }));
    await waitFor(() => {
      expect(mesh.grants()).toEqual([grant(MESH_PRESETS.view)]);
    });
    expect(screen.queryByTestId('machines-error')).toBeNull();
  });

  it('given access every device has, should say it stays', async () => {
    const mesh = meshFollower(
      rosterReply({ grants: [{ ...grant(MESH_PRESETS.view), from: '*devices' }] }),
    );
    renderPage({ mesh: mesh.follower });
    expect(await openDetail('d-phone')).toHaveTextContent('given to every phone and tablet');
  });

  it('given Customize…, should save exactly the operations ticked', async () => {
    const mesh = grantingDaemon([grant(['status', 'read'])]);
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    expect(detail).toHaveTextContent(
      'It may be different on each machine, or limited to a project or a date.',
    );
    fireEvent.click(within(detail).getByRole('button', { name: 'Customize…' }));
    const dialog = screen.getByRole('dialog', { name: 'What phone can do' });
    fireEvent.click(within(dialog).getByRole('checkbox', { name: 'read' }));
    fireEvent.click(within(dialog).getByRole('checkbox', { name: 'input' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledTimes(2);
    });
    expect(sent(mesh)[0]).toEqual({ type: 'mesh_grant', grant: grant(['status', 'input']) });
  });

  it('given Change…, should move its access to the machines ticked', async () => {
    const mesh = grantingDaemon([grant(MESH_PRESETS.view)]);
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    fireEvent.click(within(detail).getByRole('button', { name: 'Change…' }));
    const dialog = screen.getByRole('dialog', { name: 'Which machines phone can use' });
    fireEvent.click(within(dialog).getByRole('radio', { name: 'Only these' }));
    fireEvent.click(within(dialog).getByRole('checkbox', { name: 'laptop' }));
    fireEvent.click(within(dialog).getByRole('checkbox', { name: 'attic' }));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledTimes(2);
    });
    expect(sent(mesh)[0]).toEqual({
      type: 'mesh_grant',
      grant: grant(MESH_PRESETS.view, 'm-studio'),
    });
  });

  it('given a PC that is not an admin, should show its access without changing it', async () => {
    const mesh = meshFollower(rosterReply({ admin: false, grants: [grant(MESH_PRESETS.manage)] }));
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    expect(within(detail).getByRole('radio', { name: 'Full access' })).toBeDisabled();
    expect(within(detail).queryByRole('button', { name: /Customize…|Change…|^More/ })).toBeNull();
    expect(detail).toHaveTextContent('Only an admin can change access');
  });

  it('should list its sessions on this PC (C45, ruling 33)', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await openDetail('d-phone');
    expect(within(detail).queryByTestId('machines-sessions')).toBeNull();
    const session = { member_id: 'd-phone', since: 1_900_000_000 };
    mesh.send(
      meshSnapshot({
        device_sessions: [
          { ...session, session: 's-1', address: '192.168.1.20:5', via_hub: false },
          { ...session, session: 's-9', member_id: 'd-other', address: 'x', via_hub: true },
        ],
      }),
    );
    expect(within(detail).getByTestId('machines-sessions')).toHaveTextContent(
      `Connected here since ${localTime(1_900_000_000)} from 192.168.1.20:5`,
    );
    expect(detail).toHaveTextContent('Active now');
    expect(detail).not.toHaveTextContent('through the hub');
  });
});

describe('this PC', () => {
  it('should show its addresses, hub and mesh, and why phones cannot connect', async () => {
    const mesh = meshFollower(
      rosterReply({
        status: {
          listening: ['100.70.12.4:47950', '192.168.1.20:47950'],
          hub: { member_id: 'm-studio', is_hub: false, linked: true },
          devices: { offered: false, reason: 'port 7420 is in use', sessions: 0 },
          unbound_machine_sockets: [
            { member_id: 'm-attic', error: 'access denied' },
            { member_id: 'm-ghost', error: 'in use' },
          ],
        },
      }),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await screen.findByTestId('machines-this-pc');
    expect(detail).toHaveTextContent('PurePoint 0.18.0 · hub: studio');
    expect(detail).toHaveTextContent('Tailscale100.70.12.4:47950');
    expect(detail).toHaveTextContent('Local network192.168.1.20:47950');
    expect(detail).toHaveTextContent('port 7420 is in use');
    expect(detail).toHaveTextContent("Can't open the connection for m-ghost: in use");
    expect(await openDetail('m-attic')).toHaveTextContent('access denied');
  });

  it('given Leave…, should warn the only admin and tell the daemon to forget the root', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const detail = await screen.findByTestId('machines-this-pc');
    fireEvent.click(within(detail).getByRole('button', { name: 'Leave…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Leave the mesh on this PC?' });
    expect(asked).toHaveTextContent("It is the mesh's only admin");
    fireEvent.click(within(asked).getByRole('button', { name: 'Leave' }));
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_leave', forget_root: true }]);
    });
  });

  it('given Leave… where it is no longer an admin, should still forget a root it may hold', async () => {
    const mesh = meshFollower(rosterReply({ admin: false }));
    renderPage({ mesh: mesh.follower });
    const detail = await screen.findByTestId('machines-this-pc');
    fireEvent.click(within(detail).getByRole('button', { name: 'Leave…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Leave the mesh on this PC?' });
    expect(asked).not.toHaveTextContent('only admin');
    fireEvent.click(within(asked).getByRole('button', { name: 'Leave' }));
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_leave', forget_root: true }]);
    });
  });

  it('given no phone or tablet yet, should keep the group and say what one is for', async () => {
    renderPage({ mesh: meshFollower(rosterReply({ members: MEMBERS.slice(0, 2) })).follower });
    const group = await screen.findByRole('region', { name: 'Phones & tablets' });
    expect(group).toHaveTextContent("Add your phone to watch and steer agents when you're away.");
  });

  it('given another hub, should name the one it replaces; the hub itself can stop', async () => {
    const hub = (member_id: string, is_hub: boolean) =>
      meshFollower(rosterReply({ status: { hub: { member_id, is_hub } } })).follower;
    renderPage({ mesh: hub('m-studio', false) });
    fireEvent.click(
      within(await screen.findByTestId('machines-hub')).getByText('Make It the Hub…'),
    );
    expect(screen.getByRole('alertdialog', { name: 'Make this PC the hub?' })).toHaveTextContent(
      'It replaces studio.',
    );
    cleanup();
    renderPage({ mesh: hub('m-this', true) });
    fireEvent.click(
      within(await screen.findByTestId('machines-hub')).getByText('Stop Being the Hub…'),
    );
    expect(
      screen.getByRole('alertdialog', { name: 'Stop using this PC as the hub?' }),
    ).toHaveTextContent('your phones lose it');
  });

  it.each([true, false])('given Leave… with hub %s, should warn only the hub', async (isHub) => {
    const mesh = meshFollower(
      rosterReply({ status: { hub: { member_id: isHub ? 'm-this' : 'm-studio', is_hub: isHub } } }),
    );
    renderPage({ mesh: mesh.follower });
    const detail = await screen.findByTestId('machines-this-pc');
    fireEvent.click(within(detail).getByRole('button', { name: 'Leave…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Leave the mesh on this PC?' });
    expect(asked.textContent.includes("It is the mesh's hub")).toBe(isHub);
  });

  it('given Make It the Hub…, should make it the hub after asking', async () => {
    const mesh = meshFollower(rosterReply());
    renderPage({ mesh: mesh.follower });
    const hub = within(await screen.findByTestId('machines-hub'));
    fireEvent.click(hub.getByText('Make It the Hub…'));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Make It the Hub' }),
    );
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_hub_set', member: 'm-this', addresses: [] }]);
    });
  });

  it('given it is not an admin, should say what it has and what an admin can do besides', async () => {
    const everyone = (ops: readonly string[]): MeshPolicyGrant[] => [
      { from: '*computers', to: '*computers', ops, projects: null, expires_at: null },
    ];
    const full = 'This PC already has full access.';
    for (const [admin, ops, shown] of [
      [false, MESH_PRESETS.manage, true],
      [false, MESH_PRESETS.view, false],
      [true, MESH_PRESETS.manage, false],
    ] as const) {
      const mesh = meshFollower(rosterReply({ admin, grants: everyone(ops) }));
      renderPage({ mesh: mesh.follower });
      const detail = await screen.findByTestId('machines-this-pc');
      if (shown) expect(detail).toHaveTextContent(full);
      else expect(detail).not.toHaveTextContent(full);
      cleanup();
    }
  });

  describe('given it is not an admin, the recovery key', () => {
    /** Enters a key in the dialog; the daemon answers each `mesh_recover` with the next of `replies`. */
    async function enterKey(...replies: Promise<Response>[]) {
      let admin = false;
      const mesh = meshFollower(rosterReply({ admin }), async () => {
        const reply = await (replies.shift() as Promise<Response>);
        admin = reply.type !== 'error';
        return reply;
      });
      mesh.status.mockImplementation(() => Promise.resolve(rosterReply({ admin })));
      renderPage({ mesh: mesh.follower });
      const detail = await screen.findByTestId('machines-this-pc');
      expect(within(detail).queryByRole('button', { name: 'Rename…' })).toBeNull();
      fireEvent.click(within(detail).getByRole('button', { name: 'Use the recovery key…' }));
      const dialog = screen.getByRole('dialog', {
        name: 'Make this PC an admin with the recovery key',
      });
      fireEvent.change(within(dialog).getByLabelText('Recovery key'), {
        target: { value: 'paper' },
      });
      fireEvent.click(within(dialog).getByRole('button', { name: 'Make Admin' }));
      return { mesh, dialog, detail };
    }
    const reply = (response: object) => Promise.resolve(response as Response);

    it('should keep the dialog until the answer, then say it is an admin', async () => {
      let answer: (response: Response) => void = () => undefined;
      const { mesh, dialog, detail } = await enterKey(
        new Promise<Response>((resolve) => {
          answer = resolve;
        }),
      );
      expect(sent(mesh)).toEqual([{ type: 'mesh_recover', recovery_key: 'paper' }]);
      expect(dialog).toBeVisible();
      expect(within(dialog).getByRole('button', { name: 'Checking…' })).toHaveAttribute(
        'aria-disabled',
        'true',
      );
      act(() => {
        answer({ type: 'mesh_result', mesh: null });
      });
      expect(
        await screen.findByText(
          'This PC is now an admin. Machines that are off find out when they are back on.',
        ),
      ).toBeVisible();
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(within(detail).queryByRole('button', { name: 'Use the recovery key…' })).toBeNull();
    });

    it('given Enter, should send it once, and keep the field while waiting', async () => {
      const mesh = meshFollower(rosterReply({ admin: false }), () => new Promise(() => undefined));
      renderPage({ mesh: mesh.follower });
      const detail = await screen.findByTestId('machines-this-pc');
      fireEvent.click(within(detail).getByRole('button', { name: 'Use the recovery key…' }));
      const field = screen.getByLabelText('Recovery key');
      fireEvent.keyDown(field, { key: 'Enter' });
      expect(sent(mesh)).toEqual([]);
      fireEvent.change(field, { target: { value: 'paper' } });
      fireEvent.keyDown(field, { key: 'Enter' });
      fireEvent.keyDown(field, { key: 'Enter' });
      expect(sent(mesh)).toEqual([{ type: 'mesh_recover', recovery_key: 'paper' }]);
      // Disabled, it would lose the focus, and Escape would then close Settings with the answer.
      expect(field).toBeEnabled();
      expect(field).toHaveAttribute('readonly');
    });

    it.each([
      ['RECOVERY_KEY_INVALID', "That isn't a recovery key. Check it for a typo."],
      ['RECOVERY_KEY_OTHER_MESH', "That is another mesh's recovery key."],
    ])('given %s, should say so in the dialog, and take another', async (code, words) => {
      const { mesh, dialog } = await enterKey(
        reply({ type: 'error', code, message: 'no' }),
        reply({ type: 'mesh_result', mesh: null }),
      );
      expect(await within(dialog).findByRole('alert')).toHaveTextContent(words);
      expect(screen.queryByTestId('machines-error')).toBeNull();
      fireEvent.change(within(dialog).getByLabelText('Recovery key'), {
        target: { value: 'right' },
      });
      expect(within(dialog).queryByRole('alert')).toBeNull();
      fireEvent.click(within(dialog).getByRole('button', { name: 'Make Admin' }));
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).toBeNull();
      });
      expect(sent(mesh).at(-1)).toEqual({ type: 'mesh_recover', recovery_key: 'right' });
    });
  });

  it('should say what the recovery key is for, not who has it', async () => {
    renderPage({ mesh: meshFollower(rosterReply({ admin: false })).follower });
    const detail = await screen.findByTestId('machines-this-pc');
    expect(detail).toHaveTextContent(
      'Only needed if a machine that can make admins is lost or stolen.',
    );
    expect(detail).not.toHaveTextContent('you saved');
  });

  it('given Leave… with no other machine, should say the mesh and its recovery key end', async () => {
    const alone = MEMBERS.filter(({ id }) => id !== 'm-studio' && id !== 'm-attic');
    renderPage({ mesh: meshFollower(rosterReply({ members: alone })).follower });
    const detail = await screen.findByTestId('machines-this-pc');
    fireEvent.click(within(detail).getByRole('button', { name: 'Leave…' }));
    const asked = screen.getByRole('alertdialog', { name: 'Leave the mesh on this PC?' });
    expect(asked).toHaveTextContent('its recovery key no longer works');
    expect(asked).not.toHaveTextContent('only admin');
    expect(asked).not.toHaveTextContent('Coming back');
  });
});

describe('adding and approving (C46, V8)', () => {
  const EXPIRES = 1_900_000_300;
  const join = (member: string, name: string, via: string) => ({
    member_id: member,
    name,
    at: 700,
    expires_at: EXPIRES,
    via,
    kind: member.startsWith('m-') ? ('computer' as const) : ('device' as const),
    fingerprint: member.slice(0, 8),
  });
  const PHONE = join('d-abcdefgh23456712', "Jo's iPhone", 'm-this');
  const TABLET = join('d-q7k2m4p9zzzzzzzz', 'iPad', 'm-studio');
  const SERVER = join('m-q7k2m4p9zzzzzzzz', 'server', 'm-this');
  const answers = (request: MeshAdminRequest) =>
    Promise.resolve(
      (request.type === 'mesh_invite'
        ? { type: 'mesh_invite_result', payload: `CODE-${request.for}`, expires_at: EXPIRES }
        : { type: 'ok' }) as Response,
    );

  async function withJoins(
    pending: ReturnType<typeof join>[],
    options: RosterOptions = {},
    reply = answers,
  ) {
    const mesh = meshFollower(rosterReply(options), reply);
    renderPage({ mesh: mesh.follower });
    await screen.findByTestId('machines-row-m-studio');
    mesh.send(meshSnapshot({ pending }));
    return mesh;
  }

  it('given Add a phone or tablet…, should show the QR and when it expires', async () => {
    const mesh = await withJoins([]);
    fireEvent.click(screen.getByRole('button', { name: 'Add a phone or tablet…' }));
    const sheet = await screen.findByTestId('machines-invite');
    expect(await within(sheet).findByRole('img', { name: 'Invite QR code' })).toBeVisible();
    expect(within(sheet).getByTestId('machines-invite-expires')).toHaveTextContent(
      `Expires at ${localTime(EXPIRES)}`,
    );
    expect(sent(mesh)).toEqual([{ type: 'mesh_invite', for: 'device' }]);
  });

  it('given Add a machine…, should show the code and its command, never a QR', async () => {
    const writeText = vi.fn(() => Promise.resolve());
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const mesh = await withJoins([]);
    fireEvent.click(screen.getByRole('button', { name: 'Add a machine…' }));
    const sheet = await screen.findByTestId('machines-invite');
    expect(await within(sheet).findByTestId('machines-invite-code')).toHaveTextContent(
      'CODE-computer',
    );
    expect(within(sheet).queryByRole('img', { name: 'Invite QR code' })).toBeNull();
    fireEvent.click(within(sheet).getByRole('button', { name: 'Copy Command' }));
    expect(writeText).toHaveBeenCalledWith('pu mesh join CODE-computer');
    expect(await within(sheet).findByRole('button', { name: 'Copied' })).toBeVisible();
    expect(sent(mesh)).toEqual([{ type: 'mesh_invite', for: 'computer' }]);
    vi.unstubAllGlobals();
  });

  it.each([
    ['Add a machine…', 'CODE-computer'],
    ['Add a phone or tablet…', null],
  ])('given %s with others already waiting, should keep its code in reach', async (title, code) => {
    const mesh = await withJoins([SERVER, PHONE]);
    fireEvent.click(screen.getByRole('button', { name: title }));
    const sheet = await screen.findByTestId('machines-invite');
    const shown = () =>
      code === null
        ? within(sheet).findByRole('img', { name: 'Invite QR code' })
        : within(sheet).findByText(code);
    expect(await shown()).toBeVisible();
    // One more asks to join: the code stays until Done.
    mesh.send(meshSnapshot({ pending: [SERVER, PHONE, TABLET] }));
    expect(await shown()).toBeVisible();
    expect(sent(mesh)).toHaveLength(1);
  });

  it('given a machine asks to join while its code is up, should let it be approved there', async () => {
    const mesh = await withJoins([PHONE]);
    fireEvent.click(screen.getByRole('button', { name: 'Add a machine…' }));
    const sheet = await screen.findByTestId('machines-invite');
    expect(await within(sheet).findByText('CODE-computer')).toBeVisible();
    expect(sheet).toHaveTextContent('Approve it here when it asks to join.');
    // A phone's request is not what this sheet is for.
    expect(within(sheet).queryByRole('button', { name: /^Approve/ })).toBeNull();
    mesh.send(meshSnapshot({ pending: [PHONE, SERVER] }));
    expect(sheet).toHaveTextContent(
      'server wants to join. Compare the characters it shows, then approve it.',
    );
    expect(within(sheet).getByText('CODE-computer')).toBeVisible();
    fireEvent.click(await within(sheet).findByRole('button', { name: 'Approve… server' }));
    expect(screen.getByRole('dialog', { name: 'Add server to the mesh?' })).toBeVisible();
  });

  it('given an invite past its expiry, should say so until New code', async () => {
    let expiresAt = EXPIRES;
    const invite = vi.fn(() => Promise.resolve({ payload: 'A', expiresAt }));
    render(
      <MeshInviteSheet
        kind="device"
        approveStep=""
        invite={invite}
        onDone={() => undefined}
        now={() => EXPIRES + 1}
      />,
    );
    expect(await screen.findByTestId('machines-invite-expired')).toHaveTextContent(
      'This code has expired. Choose New code.',
    );
    expect(screen.queryByRole('img', { name: 'Invite QR code' })).toBeNull();
    expiresAt = EXPIRES + 600;
    fireEvent.click(screen.getByRole('button', { name: 'New code' }));
    expect(await screen.findByRole('img', { name: 'Invite QR code' })).toBeVisible();
  });

  it('given New code before the last answer lands, should show only the latest invite', async () => {
    // Each invite replaces the daemon's last one: an older answer landing late is a dead code.
    const landing: ((invite: { payload: string; expiresAt: number }) => void)[] = [];
    const invite = vi.fn(
      () =>
        new Promise<{ payload: string; expiresAt: number }>((resolve) => {
          landing.push(resolve);
        }),
    );
    render(
      <MeshInviteSheet
        kind="computer"
        approveStep=""
        invite={invite}
        onDone={() => undefined}
        now={() => NOW}
      />,
    );
    await waitFor(() => {
      expect(landing).toHaveLength(1);
    });
    fireEvent.click(screen.getByRole('button', { name: 'New code' }));
    await waitFor(() => {
      expect(landing).toHaveLength(2);
    });
    await act(async () => {
      landing[1]?.({ payload: 'B', expiresAt: EXPIRES });
      await Promise.resolve();
    });
    await act(async () => {
      landing[0]?.({ payload: 'A', expiresAt: EXPIRES });
      await Promise.resolve();
    });
    expect(screen.getByTestId('machines-invite-code')).toHaveTextContent('B');
  });

  it('given waiting joins, should head the list with each, what it shows and via', async () => {
    await withJoins([PHONE, TABLET]);
    const phone = screen.getByTestId(`machines-pending-${PHONE.member_id}`);
    expect(phone).toHaveTextContent("Jo's iPhone wants to join");
    expect(phone).toHaveTextContent(`It shows d-abcdef · Invite used at ${localTime(PHONE.at)}`);
    expect(phone).not.toHaveTextContent('via');
    expect(screen.getByTestId(`machines-pending-${TABLET.member_id}`)).toHaveTextContent(
      'via studio',
    );
  });

  it('given Approve… on a tablet, should send the access and machine chosen', async () => {
    const mesh = await withJoins([TABLET]);
    fireEvent.click(screen.getByRole('button', { name: 'Approve… iPad' }));
    const sheet = screen.getByRole('dialog', { name: 'Add iPad to the mesh?' });
    expect(sheet).toHaveTextContent('Check that the phone shows d-q7k2m4 before you approve.');
    expect(within(sheet).getByRole('radio', { name: /^Full access/ })).toBeChecked();
    fireEvent.click(within(sheet).getByRole('radio', { name: /^Control/ }));
    fireEvent.change(within(sheet).getByRole('combobox', { name: 'Which machines' }), {
      target: { value: 'm-studio' },
    });
    fireEvent.click(within(sheet).getByRole('button', { name: 'Approve' }));
    await waitFor(() => {
      expect(sent(mesh)).toEqual([
        { type: 'mesh_approve', member: TABLET.member_id, preset: 'control', to: 'm-studio' },
      ]);
    });
  });

  it('given Approve… on a machine, should offer no access and warn of a returning admin', async () => {
    const mesh = await withJoins([{ ...SERVER, ...{ returning: 'admin' } }]);
    fireEvent.click(screen.getByRole('button', { name: 'Approve… server' }));
    const sheet = screen.getByRole('dialog', { name: 'Add server to the mesh?' });
    expect(sheet).toHaveTextContent('Check that the new machine shows m-q7k2m4');
    expect(sheet).toHaveTextContent('It was an admin in this mesh. Approving makes it one again.');
    expect(within(sheet).queryByRole('radio')).toBeNull();
    expect(within(sheet).queryByRole('combobox')).toBeNull();
    fireEvent.click(within(sheet).getByRole('button', { name: 'Approve' }));
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_approve', member: SERVER.member_id }]);
    });
  });

  it('given Refuse…, should ask first, in words that fit a phone or a machine', async () => {
    const mesh = await withJoins([TABLET, SERVER]);
    fireEvent.click(screen.getByRole('button', { name: 'Refuse… server' }));
    const asked = screen.getByRole('alertdialog', { name: 'Refuse server?' });
    expect(asked).not.toHaveTextContent('phone');
    fireEvent.click(within(asked).getByRole('button', { name: 'Cancel' }));
    expect(mesh.request).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Refuse… iPad' }));
    fireEvent.click(
      within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Refuse' }),
    );
    await waitFor(() => {
      expect(sent(mesh)).toEqual([{ type: 'mesh_refuse', member: TABLET.member_id }]);
    });
  });

  it('given the machine holding a join is unreachable, should name it, not the device', async () => {
    // A holder that can't be reached answers with no detail (PeerError::into_response).
    await withJoins([TABLET], {}, () =>
      Promise.resolve({ type: 'error', code: 'PEER_UNREACHABLE', message: 'no route' } as Response),
    );
    fireEvent.click(screen.getByRole('button', { name: 'Approve… iPad' }));
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Approve' }));
    // Nobody joined: said in the sheet, which stays open to try again.
    const error = await within(screen.getByRole('dialog')).findByRole('alert');
    expect(error).toHaveTextContent("Can't reach studio");
    expect(error).not.toHaveTextContent('iPad');
  });

  it('given a PC that is not an admin, should say who approves', async () => {
    await withJoins([PHONE], { admin: false });
    const banner = screen.getByTestId(`machines-pending-${PHONE.member_id}`);
    expect(within(banner).queryByRole('button')).toBeNull();
    expect(banner).toHaveTextContent('An admin approves it in Settings › Machines & devices');
  });
});

describe('first run', () => {
  const NO_MESH = { type: 'mesh_result', mesh: null } as Response;

  /** In no mesh, with the daemon's stream up. */
  async function renderFirstRun(mesh = meshFollower(NO_MESH)) {
    renderPage({ mesh: mesh.follower });
    await waitFor(() => {
      expect(mesh.follower.loaded).toBe(true);
    });
    mesh.send(meshSnapshot());
  }

  it('should explain the page and offer the three ways in', async () => {
    await renderFirstRun();
    const page = await screen.findByTestId('machines-first-run');
    expect(
      within(page)
        .getAllByRole('button')
        .map((button) => button.querySelector('b')?.textContent),
    ).toEqual(['Add a machine', 'Add a phone or tablet', 'Join a mesh']);
  });

  it('given Add a machine, should make the mesh, wait for its recovery key to be saved, then show the code', async () => {
    let made = false;
    const mesh = meshFollower(NO_MESH, (request) => {
      if (request.type === 'mesh_create') {
        made = true;
        return Promise.resolve({
          type: 'mesh_result',
          mesh: null,
          recovery_key: 'paper-key',
        } as Response);
      }
      return Promise.resolve({
        type: 'mesh_invite_result',
        payload: 'CODE',
        expires_at: 1_900_000_000,
      } as Response);
    });
    mesh.status.mockImplementation(() =>
      Promise.resolve(made ? rosterReply({ members: [] }) : NO_MESH),
    );
    await renderFirstRun(mesh);
    fireEvent.click(await screen.findByRole('button', { name: /^Add a machine/ }));
    fireEvent.click(
      within(screen.getByTestId('machines-create')).getByRole('button', { name: 'Continue' }),
    );
    // The shell shows the key (ContentView.test.tsx); no invite expires behind it.
    await waitFor(() => {
      expect(mesh.follower.store.getState().recoveryKey).toBe('paper-key');
    });
    expect(screen.queryByTestId('machines-invite')).toBeNull();
    act(() => {
      mesh.follower.recoveryKeySaved();
    });
    expect(await screen.findByTestId('machines-invite-code')).toHaveTextContent('CODE');
    expect(screen.queryByTestId('machines-first-run')).toBeNull();
  });

  it('given a mesh to make, should offer to join the one another machine has', async () => {
    const mesh = meshFollower(NO_MESH);
    await renderFirstRun(mesh);
    fireEvent.click(await screen.findByRole('button', { name: /^Add a phone or tablet/ }));
    const create = screen.getByTestId('machines-create');
    expect(create).toHaveTextContent(
      'If PurePoint is already set up on another machine, join that one instead.',
    );
    fireEvent.click(within(create).getByRole('button', { name: 'Join a mesh' }));
    expect(screen.queryByTestId('machines-create')).toBeNull();
    expect(screen.getByTestId('machines-join')).toHaveTextContent(
      'its recovery key no longer works',
    );
    expect(sent(mesh)).toEqual([]);
  });

  it('given Join a mesh, should take the pasted command and wait for an admin', async () => {
    const joining = {
      member_id: 'm-new',
      fingerprint: 'm-abcdef',
      via: 'm-studio',
      state: 'waiting' as const,
      expires_at: 90_000,
    };
    let refuse = true;
    const mesh = meshFollower(NO_MESH, (request) =>
      Promise.resolve(
        (request.type !== 'mesh_join'
          ? { type: 'ok' }
          : refuse
            ? { type: 'error', code: 'JOIN_EXPIRED', message: 'This code has expired.' }
            : { type: 'mesh_join_result', joining }) as Response,
      ),
    );
    await renderFirstRun(mesh);
    fireEvent.click(await screen.findByRole('button', { name: /^Join a mesh/ }));
    const dialog = screen.getByRole('dialog', { name: 'Join a mesh' });
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Code' }), {
      target: { value: ' pu mesh join ABC\nDEF ' },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Join' }));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent('This code has expired.');
    refuse = false;
    fireEvent.click(within(dialog).getByRole('button', { name: 'Join' }));
    const waiting = await screen.findByTestId('machines-joining');
    expect(sent(mesh).at(-1)).toEqual({ type: 'mesh_join', code: 'ABCDEF' });
    expect(waiting).toHaveTextContent('m-abcdef');
    expect(waiting).toHaveTextContent(
      `The request waits until ${meshDay(joining.expires_at)}, ${localTime(joining.expires_at)}.`,
    );
    // The daemon restarts: this PC is still waiting, not back at the start.
    mesh.streamState('retrying');
    expect(screen.getByTestId('machines-joining')).toBeVisible();
    expect(screen.getByTestId('machines-waiting')).toBeVisible();
    fireEvent.click(within(waiting).getByRole('button', { name: 'Cancel Request' }));
    await waitFor(() => {
      expect(sent(mesh).at(-1)).toEqual({ type: 'mesh_leave' });
    });

    // An admin said no: its words, with the ways in again.
    mesh.send({
      type: 'joining',
      joining: { ...joining, state: 'refused', message: 'An admin refused this machine.' },
    });
    expect(screen.getByTestId('machines-join-ended')).toHaveTextContent(
      'An admin refused this machine.',
    );
    expect(screen.getByTestId('machines-join-ended')).toHaveTextContent("This PC didn't join");
    expect(screen.getByTestId('machines-first-run')).toBeVisible();

    // Nobody answered in time, and the daemon has nothing to add.
    mesh.send({ type: 'joining', joining: { ...joining, state: 'expired' } });
    expect(screen.getByTestId('machines-join-ended')).toHaveTextContent(
      'The request ran out of timeGet a new code from a machine in the mesh, then try again.',
    );
  });
});

describe('SettingsView', () => {
  it('given a policy conflict, should mark Machines & devices', async () => {
    const app = makeTestApp();
    const mesh = meshFollower(
      rosterReply({
        status: {
          policy_conflict: {
            signer: 'm-studio',
            version: 5,
            recovery: false,
            message: 'Conflict.',
          },
        },
      }),
    );
    render(<SettingsView app={app} mesh={mesh.follower} />);
    expect(screen.queryByTestId('settings-machines-attention')).toBeNull();
    await act(() => mesh.follower.refreshRoster());
    expect(screen.getByTestId('settings-machines-attention')).toBeVisible();
  });

  it('given a request for Machines & devices, should show it whether Settings is open or not', () => {
    const app = makeTestApp();
    app.openSettings('machines');
    expect(app.store.getState().showSettings).toBe(true);
    const mesh = meshFollower();
    render(
      <SettingsView app={app} mesh={mesh.follower} loadVersion={() => Promise.resolve('1.0.0')} />,
    );
    expect(screen.getByTestId('settings-machines')).toBeVisible();
    expect(screen.getByTestId('settings-section-machines')).toHaveAttribute('aria-current', 'page');
    expect(app.store.getState().requestedSettingsSection).toBeNull();
    fireEvent.click(screen.getByTestId('settings-section-general'));
    expect(screen.queryByTestId('settings-machines')).toBeNull();
    act(() => {
      app.openSettings('machines');
    });
    expect(screen.getByTestId('settings-machines')).toBeVisible();
  });

  it('given a join waiting, should mark Machines & devices; the close button should close', () => {
    const app = makeTestApp();
    app.openSettings();
    const mesh = meshFollower();
    render(<SettingsView app={app} mesh={mesh.follower} />);
    expect(screen.queryByTestId('settings-machines-attention')).toBeNull();
    act(() => {
      mesh.follower.handle(
        meshSnapshot({
          pending: [
            {
              member_id: 'd-1',
              kind: 'device',
              fingerprint: 'd-1',
              name: 'phone',
              at: 1,
              expires_at: 2,
              via: 'm-this',
            },
          ],
        }),
      );
    });
    expect(screen.getByTestId('settings-machines-attention')).toBeVisible();
    act(() => {
      mesh.follower.handle(meshSnapshot());
    });
    expect(screen.queryByTestId('settings-machines-attention')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Close Settings' }));
    expect(app.store.getState().showSettings).toBe(false);
  });
});

describe('whom an agent let in', () => {
  const at = 1_790_000_000;
  const day = meshDay(at);

  it('should say so in the list and on that page only', async () => {
    const by = { agent: 'ag-1', agent_name: 'Build', at };
    const letIn = [
      { member: 'm-studio', how: 'member' as const, ...by },
      { member: 'm-studio', how: 'admin' as const, agent: 'ag-2', at },
      { member: 'd-phone', how: 'member' as const, ...by },
      { member: 'm-this', how: 'here' as const, ...by },
    ];
    renderPage({ mesh: meshFollower(rosterReply({ letIn })).follower });
    const notes = (detail: HTMLElement) =>
      within(detail)
        .queryAllByTestId('machines-let-in')
        .map((note) => note.textContent);

    expect(notes(await openDetail('m-studio'))).toEqual([
      `By an agent. The agent “Build” let studio in on ${day}, while “Never ask me” was on. If you don't want it there, remove it from the mesh.`,
      `By an agent. An agent made studio an admin on ${day}, while “Never ask me” was on. If you don't want that, end its admin role or remove it from the mesh.`,
    ]);
    expect(notes(await openDetail('d-phone'))).toHaveLength(1);
    fireEvent.click(row('m-this'));
    expect(notes(screen.getByTestId('machines-this-pc'))).toEqual([
      `By an agent. The agent “Build” had this PC join this mesh on ${day}, while “Never ask me” was on. If you don't want that, leave the mesh.`,
    ]);
    expect(notes(await openDetail('m-attic'))).toEqual([]);
    expect(row('m-studio').textContent).toContain('By an agent');
    expect(row('d-phone').textContent).toContain('By an agent');
    expect(row('m-attic').textContent).not.toContain('By an agent');
  });
});

describe('who may answer for the person on this PC', () => {
  const known = (known: string[], letIn: { member: string; how: 'member'; agent: string }[] = []) =>
    rosterReply({ known, letIn: letIn.map((entry) => ({ ...entry, at: 1 })) });
  const boxes = (card: HTMLElement) => within(card).queryAllByRole('checkbox');

  it('should confirm all that are shown but for one left out and one an agent let in', async () => {
    let now = known([], [{ member: 'd-phone', how: 'member', agent: 'ag-1' }]);
    const mesh = meshFollower(now, () => Promise.resolve(now));
    renderPage({ mesh: mesh.follower });
    fireEvent.click(await screen.findByTestId('machines-row-m-this'));
    const card = within(screen.getByTestId('machines-this-pc')).getByTestId('machines-confirm');
    expect(card).toHaveTextContent("Phones and machines that can't answer for you on laptop yet");
    // By ID: anybody can have a name.
    expect(boxes(card).map((box) => box.closest('label')?.textContent)).toEqual([
      'studioMachine · m-studio',
      'atticMachine · m-attic',
    ]);
    expect(card).toHaveTextContent('An agent let phone in on');
    expect(within(card).getByRole('button', { name: 'These Are All Mine' })).toBeEnabled();
    fireEvent.click(within(card).getByRole('checkbox', { name: /attic/ }));
    now = known(['m-studio']);
    mesh.status.mockImplementation(() => Promise.resolve(now));
    fireEvent.click(within(card).getByRole('button', { name: 'The Chosen Ones Are Mine' }));
    await waitFor(() => {
      expect(mesh.request).toHaveBeenCalledWith({ type: 'mesh_confirm', members: ['m-studio'] });
      expect(card).not.toHaveTextContent('m-studio');
    });
    mesh.request.mockResolvedValueOnce({ type: 'error', code: 'X', message: 'The disk is full.' });
    fireEvent.click(
      within(await openDetail('d-phone')).getByRole('button', { name: /^It's Mine/ }),
    );
    expect(await screen.findByText('The disk is full.')).toBeVisible();
    expect(mesh.request).toHaveBeenLastCalledWith({ type: 'mesh_confirm', members: ['d-phone'] });
  });

  it('should say on the page of a confirmed one that it may, and take that back', async () => {
    let now = known(['d-phone']);
    const mesh = meshFollower(now, () => Promise.resolve(now));
    renderPage({ mesh: mesh.follower });
    const phone = await openDetail('d-phone');
    expect(within(phone).queryByTestId('machines-confirm')).toBeNull();
    const card = within(phone).getByTestId('machines-mine');
    expect(card).toHaveTextContent('May answer for you on laptop');
    now = known([]);
    mesh.status.mockImplementation(() => Promise.resolve(now));
    fireEvent.click(within(card).getByRole('button', { name: 'Not Mine Any More' }));
    expect(await within(phone).findByTestId('machines-confirm')).toBeVisible();
    expect(mesh.request).toHaveBeenLastCalledWith({ type: 'mesh_not_mine', member: 'd-phone' });
    expect(within(phone).queryByTestId('machines-mine')).toBeNull();
  });
});
