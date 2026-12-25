// Admins in Settings › Machines & devices: making one from its page or as it joins, stopping one,
// who is one and who added it, and who stays one when the recovery key is used.
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { MeshAdmin, Response } from '../../protocol';
import { PAGE_WORDS, pageWords } from '../../model/machinesPage.ts';
import { stillHere } from '../../model/meshAdmins.ts';
import { meshRosterFrom } from '../../model/meshMachines.ts';
import type { MeshAdminRequest } from '../../services/meshStream.ts';
import { MEMBERS, type RosterOptions, meshFollower, rosterReply } from '../../test/meshDaemon.ts';
import { meshSnapshot } from '../../test/meshSnapshot.ts';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { MachinesView } from './MachinesView.tsx';

type Reply = object | Promise<object>;
/** What the daemon answers, by request type, in turn (the last one again); `ok` for any other. */
type Replies = Readonly<Record<string, Reply | readonly Reply[]>>;

const NONE = { type: 'mesh_admin_check_result', needs_update: [], unreachable: [] };
const DONE = { type: 'mesh_policy_result' };
const refused = (code: string, detail?: object) => ({
  type: 'error',
  code,
  message: `daemon says ${code}`,
  ...(detail === undefined ? {} : { detail }),
});
const founding = (member_id: string): MeshAdmin => ({ member_id, founding: true });
const added = (member_id: string, added_by: string): MeshAdmin => ({
  member_id,
  founding: false,
  added_by,
});
const never = () => new Promise<object>(() => undefined);

function daemon(options: RosterOptions = {}, replies: Replies = {}) {
  const turns = new Map<string, number>();
  const mesh = meshFollower(rosterReply(options), (request: MeshAdminRequest) => {
    const answer = replies[request.type];
    const turn = turns.get(request.type) ?? 0;
    turns.set(request.type, turn + 1);
    const next = Array.isArray(answer)
      ? (answer[Math.min(turn, answer.length - 1)] as Reply)
      : answer;
    const fallback = request.type === 'mesh_admin_check' ? NONE : { type: 'ok' };
    return Promise.resolve(next ?? fallback) as Promise<Response>;
  });
  const app = makeTestApp();
  render(
    <AppStateContext.Provider value={app}>
      <MachinesView app={app} mesh={mesh.follower} version="0.19.0" now={() => 1_000} />
    </AppStateContext.Provider>,
  );
  /** What was sent, the checks aside. */
  const sent = () =>
    mesh.request.mock.calls
      .map(([request]) => request)
      .filter((request) => request.type !== 'mesh_admin_check');
  const checks = () =>
    mesh.request.mock.calls.filter(([request]) => request.type === 'mesh_admin_check').length;
  return { ...mesh, sent, checks };
}

async function openDetail(id: string): Promise<HTMLElement> {
  fireEvent.click(await screen.findByTestId(`machines-row-${id}`));
  return screen.getByTestId(`machines-detail-${id}`);
}
const thisPc = () => screen.findByTestId('machines-this-pc');
const button = (within_: HTMLElement, name: string | RegExp) =>
  within(within_).getByRole('button', { name });
const noButton = (within_: HTMLElement, name: string | RegExp) => {
  expect(within(within_).queryByRole('button', { name })).toBeNull();
};
/** Its button is on: the check is done, and what the button does has not just changed. */
const pressable = (within_: HTMLElement, name: string | RegExp) =>
  waitFor(
    () => {
      expect(button(within_, name)).toBeEnabled();
    },
    { timeout: 2_000 },
  );
const gone = () =>
  waitFor(() => {
    expect(screen.queryByRole('dialog')).toBeNull();
  });

describe('making a machine an admin from its page', () => {
  async function openDialog(replies: Replies = {}, options: RosterOptions = {}) {
    const mesh = daemon(options, replies);
    const detail = await openDetail('m-studio');
    const opener = button(detail, 'Make Admin…');
    opener.focus();
    fireEvent.click(opener);
    return { mesh, opener, dialog: screen.getByRole('dialog', { name: 'Make studio an admin?' }) };
  }

  it('should say what it gives, check first, then make it one and say so', async () => {
    const { mesh, dialog } = await openDialog({ mesh_add_admin: DONE });
    expect(dialog).toHaveAccessibleDescription(
      'studio can then approve, change and remove machines and devices, but not make another admin. Another admin can undo this later.',
    );
    expect(dialog).toHaveTextContent('Update PurePoint on your phones and tablets too');
    expect(within(dialog).getByRole('status')).toHaveTextContent('Checking your other machines…');
    expect(button(dialog, 'Make Admin')).toBeDisabled();
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    expect(within(dialog).getByRole('status')).toBeEmptyDOMElement();
    fireEvent.click(button(dialog, 'Make Admin'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_add_admin', member: 'm-studio' }]);
    expect(screen.getByText(/^studio is now an admin\./)).toBeVisible();
  });

  it('given no phone or tablet, should not mention them', async () => {
    const { dialog } = await openDialog(
      {},
      { members: MEMBERS.filter(({ kind }) => kind === 'computer') },
    );
    expect(dialog).not.toHaveTextContent('phones');
  });

  it('given a machine that is too old, should name it, offer no way past, and check again', async () => {
    const { mesh, dialog } = await openDialog({
      mesh_admin_check: [
        { ...NONE, needs_update: ['m-attic', 'm-studio'], unreachable: ['m-gone'] },
        NONE,
      ],
    });
    const alert = await within(dialog).findByRole('alert');
    expect(alert).toHaveTextContent('Update PurePoint on attic and studio first.');
    // One that left the roster since goes by its ID.
    expect(alert).toHaveTextContent("m-gone can't be reached.");
    expect(button(dialog, 'Make Admin')).toBeDisabled();
    noButton(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Check Again'));
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    expect(mesh.checks()).toBe(2);
    expect(mesh.sent()).toEqual([]);
  });

  it("given a machine that can't be reached, should name it and go ahead only when told to", async () => {
    const { mesh, dialog } = await openDialog({
      mesh_admin_check: { ...NONE, unreachable: ['m-attic'] },
      mesh_add_admin: DONE,
    });
    await pressable(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Make Admin Anyway'));
    expect(within(dialog).getByRole('alert')).toHaveTextContent(
      "attic can't be reached. If PurePoint there is out of date, it will miss later changes, including removals, until you update it.",
    );
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_add_admin', member: 'm-studio', anyway: true }]);
  });

  it.each([
    [
      'MACHINES_NEED_UPDATE',
      { needs_update: ['m-attic'] },
      'Update PurePoint on attic first.',
      null,
    ],
    ['MACHINES_UNREACHABLE', { unreachable: ['m-attic'] }, "attic can't be reached.", 'anyway'],
  ] as const)(
    'given %s after a clean check, should show it as the check does',
    async (code, detail, words, next) => {
      const { mesh, dialog } = await openDialog({ mesh_add_admin: [refused(code, detail), DONE] });
      await waitFor(() => {
        expect(button(dialog, 'Make Admin')).toBeEnabled();
      });
      fireEvent.click(button(dialog, 'Make Admin'));
      expect(await within(dialog).findByRole('alert')).toHaveTextContent(words);
      if (next === null) {
        expect(button(dialog, 'Make Admin')).toBeDisabled();
        return;
      }
      await pressable(dialog, 'Make Admin Anyway');
      fireEvent.click(button(dialog, 'Make Admin Anyway'));
      await gone();
      expect(mesh.sent().at(-1)).toEqual({
        type: 'mesh_add_admin',
        member: 'm-studio',
        anyway: true,
      });
    },
  );

  it("given the new admin itself can't be reached, should offer no way past, and check again", async () => {
    const { mesh, dialog } = await openDialog({
      mesh_admin_check: [{ ...NONE, unreachable: ['m-attic', 'm-studio'] }, NONE],
    });
    const alert = await within(dialog).findByRole('alert');
    expect(alert).toHaveTextContent(
      "studio can't be reached. It has to be on and connected to become an admin.",
    );
    expect(alert).toHaveTextContent("attic can't be reached. If PurePoint there is out of date");
    expect(button(dialog, 'Make Admin')).toBeDisabled();
    noButton(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Check Again'));
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    expect(mesh.sent()).toEqual([]);
  });

  it('given the new admin stops answering after the check, should no longer offer to go ahead', async () => {
    const { dialog } = await openDialog({
      mesh_admin_check: { ...NONE, unreachable: ['m-attic'] },
      mesh_add_admin: refused('MACHINES_UNREACHABLE', { unreachable: ['m-studio'] }),
    });
    await pressable(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Make Admin Anyway'));
    await waitFor(() => {
      expect(within(dialog).getByRole('alert')).toHaveTextContent(
        "studio can't be reached. It has to be on and connected to become an admin.",
      );
    });
    expect(button(dialog, 'Make Admin')).toBeDisabled();
    noButton(dialog, 'Make Admin Anyway');
    expect(button(dialog, 'Check Again')).toBeEnabled();
  });

  it("given the hub's newer changes don't arrive, should name the hub and let the person try again", async () => {
    const { mesh, dialog } = await openDialog({
      mesh_add_admin: [refused('HUB_AHEAD', { member_id: 'm-attic' }), DONE],
    });
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    fireEvent.click(button(dialog, 'Make Admin'));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent(
      "attic has newer changes to the mesh. They haven't reached this machine yet. Try again.",
    );
    fireEvent.click(button(dialog, 'Make Admin'));
    await gone();
    expect(mesh.sent()).toHaveLength(2);
  });

  it('given another change came first, should say which, ask again, and pass over nobody unnamed', async () => {
    const joined = {
      ...refused('OP_CONFLICT'),
      message: 'den joined the mesh meanwhile. Try again.',
    };
    const { mesh, dialog } = await openDialog({
      mesh_admin_check: [
        { ...NONE, unreachable: ['m-attic'] },
        { ...NONE, unreachable: ['m-attic', 'm-den'] },
      ],
      mesh_add_admin: [joined, DONE],
    });
    await pressable(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Make Admin Anyway'));
    expect(await within(dialog).findByText(joined.message)).toBeVisible();
    // Off until the person can have read who can't be reached now.
    expect(await within(dialog).findByText(/^attic and m-den can't be reached\./)).toBeVisible();
    expect(button(dialog, 'Make Admin Anyway')).toBeDisabled();
    expect(dialog).toHaveFocus();
    expect(mesh.checks()).toBe(2);
    await pressable(dialog, 'Make Admin Anyway');
    fireEvent.click(button(dialog, 'Make Admin Anyway'));
    await gone();
    expect(mesh.sent()).toHaveLength(2);
  });

  it('given Make Admin turns into Make Admin Anyway, should not take a second press for it', async () => {
    const { mesh, dialog } = await openDialog({
      mesh_add_admin: refused('MACHINES_UNREACHABLE', { unreachable: ['m-attic'] }),
    });
    await pressable(dialog, 'Make Admin');
    const make = button(dialog, 'Make Admin');
    // A held Enter presses it once.
    expect(fireEvent.keyDown(make, { key: 'Enter' })).toBe(true);
    expect(fireEvent.keyDown(make, { key: 'Enter', repeat: true })).toBe(false);
    fireEvent.click(make);
    const anyway = await within(dialog).findByRole('button', { name: 'Make Admin Anyway' });
    fireEvent.click(anyway);
    expect(mesh.sent()).toHaveLength(1);
    await pressable(dialog, 'Make Admin Anyway');
    fireEvent.click(anyway);
    await waitFor(() => {
      expect(mesh.sent()).toHaveLength(2);
    });
  });

  it.each([
    [
      'FOUNDING_ADMIN_NEEDED',
      { admins: [founding('m-attic')] },
      "This machine can't make an admin. Only attic can. Open the page of the new admin there.",
    ],
    [
      'ADMIN_LIMIT',
      undefined,
      "The mesh can't take another admin now. Machines were made admins 64 times",
    ],
    [
      'POLICY_TOO_LARGE',
      { admins: [founding('m-attic')] },
      "This machine can't sign that change. The mesh has too many entries for it. Make the change on attic.",
    ],
    ['INVALID_ARGUMENT', undefined, 'daemon says INVALID_ARGUMENT'],
  ] as const)(
    'given %s, should say so in the dialog and leave it open',
    async (code, detail, words) => {
      const { dialog } = await openDialog({ mesh_add_admin: refused(code, detail) });
      await waitFor(() => {
        expect(button(dialog, 'Make Admin')).toBeEnabled();
      });
      fireEvent.click(button(dialog, 'Make Admin'));
      expect(await within(dialog).findByRole('alert')).toHaveTextContent(words);
      expect(button(dialog, 'Cancel')).toBeEnabled();
      expect(screen.queryByTestId('machines-error')).toBeNull();
    },
  );

  it('given the check itself fails, should let the daemon check as it makes the admin', async () => {
    const { dialog } = await openDialog({ mesh_admin_check: refused('BUSY') });
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    expect(within(dialog).queryByRole('alert')).toBeNull();
  });

  it('should keep the keyboard inside, close on Escape, and give the focus back', async () => {
    const { dialog, opener } = await openDialog();
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    expect(dialog).toHaveFocus();
    fireEvent.keyDown(dialog, { key: 'Tab', shiftKey: true });
    expect(button(dialog, 'Make Admin')).toHaveFocus();
    fireEvent.keyDown(button(dialog, 'Make Admin'), { key: 'Tab' });
    expect(button(dialog, 'Cancel')).toHaveFocus();
    fireEvent.keyDown(button(dialog, 'Cancel'), { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(opener).toHaveFocus();
  });

  it('given its answer is awaited, should send once, keep the focus, and not close', async () => {
    const { mesh, dialog } = await openDialog({ mesh_add_admin: never() });
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    const make = button(dialog, 'Make Admin');
    make.focus();
    fireEvent.click(make);
    fireEvent.click(make);
    expect(make).toHaveTextContent('Making It an Admin…');
    expect(make).toHaveFocus();
    expect(make).toHaveAttribute('aria-disabled', 'true');
    fireEvent.keyDown(make, { key: 'Escape' });
    expect(dialog).toBeVisible();
    expect(mesh.sent()).toHaveLength(1);
  });

  it('given a blocked dialog, should take the focus from the button that turned off', async () => {
    const { dialog } = await openDialog({
      mesh_add_admin: refused('MACHINES_NEED_UPDATE', { needs_update: ['m-attic'] }),
    });
    await waitFor(() => {
      expect(button(dialog, 'Make Admin')).toBeEnabled();
    });
    button(dialog, 'Make Admin').focus();
    fireEvent.click(button(dialog, 'Make Admin'));
    await within(dialog).findByRole('alert');
    expect(dialog).toHaveFocus();
  });
});

describe('who may make or stop one', () => {
  it('given an added admin here, should say which machine can make one, and stop only added ones', async () => {
    daemon({
      addedBy: 'm-attic',
      admins: [added('m-studio', 'm-attic'), founding('m-attic')],
      members: [
        ...MEMBERS,
        { id: 'm-den', kind: 'computer', name: 'den', cert_serial: '5', admin: false },
      ],
    });
    const den = await openDetail('m-den');
    expect(den).toHaveTextContent('Not an admin');
    expect(den).toHaveTextContent(
      'Only attic can make another machine an admin. Open this page there.',
    );
    noButton(den, 'Make Admin…');
    const attic = await openDetail('m-attic');
    expect(attic).toHaveTextContent('Admin, can only be removed with the recovery key');
    noButton(attic, /Admin…$/);
    const studio = await openDetail('m-studio');
    expect(studio).toHaveTextContent('Admin, added by attic');
    expect(button(studio, 'Remove as Admin…')).toBeEnabled();
  });

  it('given no admin here, should offer neither, and send the person to one that can', async () => {
    daemon({ admin: false, admins: [founding('m-attic'), added('m-studio', 'm-attic')] });
    const here = await thisPc();
    expect(here).toHaveTextContent(
      'To make this PC an admin, open its page on attic and choose Make Admin.',
    );
    noButton(here, 'Stop Being an Admin…');
    noButton(await openDetail('m-studio'), /Admin…$/);
  });

  it('should mark each admin in the list, and list them here with who added them', async () => {
    daemon({
      admins: [added('m-studio', 'm-this'), added('m-attic', 'm-left')],
    });
    expect(await screen.findByTestId('machines-row-m-studio')).toHaveTextContent('Admin');
    expect(screen.getByTestId('machines-row-m-this')).toHaveTextContent('Admin');
    expect(screen.getByTestId('machines-row-d-phone')).not.toHaveTextContent('Admin');
    expect(await thisPc()).toHaveTextContent(
      'This PC, studio (added by this PC), attic (added by m-left)',
    );
  });

  it('given a role that ended beside the policy, should trust the list, not the policy’s marks', async () => {
    daemon({
      members: MEMBERS.map((member) => ({ ...member, admin: member.id === 'm-studio' })),
    });
    const studio = await openDetail('m-studio');
    expect(studio).toHaveTextContent('Not an admin');
    expect(button(studio, 'Make Admin…')).toBeEnabled();
  });

  it('given the admins change, should show it without asking', async () => {
    const mesh = daemon();
    const studio = await openDetail('m-studio');
    mesh.status.mockResolvedValue(rosterReply({ admins: [added('m-studio', 'm-this')] }));
    mesh.send({ type: 'admins', admins: [], founding: true, root_key: true, added_admins: true });
    await waitFor(() => {
      expect(studio).toHaveTextContent('Admin, added by this PC');
    });
  });
});

describe('stopping an admin', () => {
  it('should ask, stop it, and say it stays in the mesh', async () => {
    const mesh = daemon({ admins: [added('m-studio', 'm-this')] }, { mesh_stop_admin: DONE });
    fireEvent.click(button(await openDetail('m-studio'), 'Remove as Admin…'));
    const asked = screen.getByRole('alertdialog', { name: 'Remove studio as an admin?' });
    expect(asked).toHaveAccessibleDescription(
      /It stays in the mesh and keeps its access.* It can be made an admin again on this PC\./,
    );
    expect(mesh.sent()).toEqual([]);
    fireEvent.click(button(asked, 'Remove as Admin'));
    expect(
      await screen.findByText('studio is no longer an admin. It is still in the mesh.'),
    ).toBeVisible();
    expect(mesh.sent()).toEqual([{ type: 'mesh_stop_admin', member: 'm-studio' }]);
  });

  it('given this PC was added, should let it stop itself', async () => {
    const mesh = daemon({ addedBy: 'm-attic', admins: [founding('m-attic')] });
    const here = await thisPc();
    expect(here).toHaveTextContent('Admin, added by attic');
    fireEvent.click(button(here, 'Stop Being an Admin…'));
    const asked = screen.getByRole('alertdialog', { name: 'Stop this PC being an admin?' });
    fireEvent.click(button(asked, 'Stop Being an Admin'));
    expect(await screen.findByText(/^This PC is no longer an admin\./)).toBeVisible();
    expect(mesh.sent()).toEqual([{ type: 'mesh_stop_admin', member: 'm-this' }]);
  });

  it('given it became a founding admin meanwhile, should say it takes the recovery key', async () => {
    daemon(
      { admins: [added('m-studio', 'm-this')] },
      { mesh_stop_admin: refused('RECOVERY_KEY_NEEDED') },
    );
    fireEvent.click(button(await openDetail('m-studio'), 'Remove as Admin…'));
    fireEvent.click(button(screen.getByRole('alertdialog'), 'Remove as Admin'));
    expect(await screen.findByTestId('machines-error')).toHaveTextContent(
      'That takes the recovery key. studio became an admin with it, so only the key can end that.',
    );
  });
});

describe('approving a join', () => {
  const join = (member_id: string, name: string, more: object = {}) => ({
    member_id,
    name,
    kind: member_id.startsWith('m-') ? ('computer' as const) : ('device' as const),
    at: 700,
    expires_at: 1_900_000_000,
    via: 'm-this',
    fingerprint: member_id.slice(0, 8),
    ...more,
  });
  const SERVER = join('m-server', 'server');
  const PHONE = join('d-tablet', 'iPad');
  const box = (sheet: HTMLElement) =>
    within(sheet).getByRole('checkbox', { name: /^Also make server an admin/ });

  async function withJoin(
    pending: ReturnType<typeof join>,
    { options = {}, replies = {} }: { options?: RosterOptions; replies?: Replies } = {},
  ) {
    const mesh = daemon(options, replies);
    await screen.findByTestId('machines-row-m-studio');
    mesh.send(meshSnapshot({ pending: [pending] }));
    return { mesh, banner: screen.getByTestId(`machines-pending-${pending.member_id}`) };
  }
  async function openSheet(
    pending: ReturnType<typeof join>,
    more: { options?: RosterOptions; replies?: Replies } = {},
  ) {
    const { mesh, banner } = await withJoin(pending, more);
    fireEvent.click(button(banner, /^Approve…/));
    return { mesh, sheet: screen.getByRole('dialog', { name: /to the mesh\?$/ }) };
  }

  it('given a machine, should offer to make it an admin, off by default', async () => {
    const { mesh, sheet } = await openSheet(SERVER);
    expect(box(sheet)).not.toBeChecked();
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_approve', member: 'm-server' }]);
  });

  it('given the box ticked, should approve it as an admin', async () => {
    const { mesh, sheet } = await openSheet(SERVER, { replies: { mesh_approve: DONE } });
    fireEvent.click(box(sheet));
    await waitFor(() => {
      expect(button(sheet, 'Approve')).toBeEnabled();
    });
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_approve', member: 'm-server', admin: true }]);
  });

  it('given a phone or tablet, should never offer it, nor check for it', async () => {
    const { mesh, sheet } = await openSheet(PHONE);
    expect(within(sheet).queryByRole('checkbox')).toBeNull();
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.checks()).toBe(0);
    expect(mesh.sent()).toEqual([
      { type: 'mesh_approve', member: 'd-tablet', preset: 'manage', to: '*computers' },
    ]);
  });

  it('given a machine that is too old in the mesh, should turn the box off and name it, but approve', async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      replies: { mesh_admin_check: { ...NONE, needs_update: ['m-attic'] } },
    });
    expect(await within(sheet).findByRole('alert')).toHaveTextContent(
      'Update PurePoint on attic first.',
    );
    expect(box(sheet)).toBeDisabled();
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_approve', member: 'm-server' }]);
  });

  it("given one that can't be reached, should warn only with the box ticked, and say anyway", async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      replies: { mesh_admin_check: { ...NONE, unreachable: ['m-attic'] } },
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(within(sheet).queryByRole('alert')).toBeNull();
    fireEvent.click(box(sheet));
    expect(await within(sheet).findByRole('alert')).toHaveTextContent("attic can't be reached.");
    await pressable(sheet, 'Approve and Make Admin Anyway');
    fireEvent.click(button(sheet, 'Approve and Make Admin Anyway'));
    await gone();
    expect(mesh.sent()).toEqual([
      { type: 'mesh_approve', member: 'm-server', admin: true, anyway: true },
    ]);
  });

  it('given a machine went off since the check, should say so with nobody joined yet', async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      replies: {
        mesh_approve: [refused('MACHINES_UNREACHABLE', { unreachable: ['m-attic'] }), DONE],
      },
    });
    fireEvent.click(box(sheet));
    await waitFor(() => {
      expect(button(sheet, 'Approve')).toBeEnabled();
    });
    fireEvent.click(button(sheet, 'Approve'));
    await pressable(sheet, 'Approve and Make Admin Anyway');
    fireEvent.click(button(sheet, 'Approve and Make Admin Anyway'));
    await gone();
    expect(mesh.sent()).toHaveLength(2);
  });

  it.each([
    ['OP_CONFLICT', 'daemon says why.'],
    // The sentence says that itself, and more exactly.
    ['OP_CONFLICT', 'daemon says why.', undefined, 'daemon says why. Try again.'],
    // The daemon's sentence names the machines; the table's says "every machine".
    ['MACHINES_UNREACHABLE', 'daemon says why.', { unreachable: ['m-attic'] }],
    ['MACHINES_NEED_UPDATE', 'daemon says why.', { needs_update: ['m-attic'] }],
    [
      'FOUNDING_ADMIN_NEEDED',
      "This machine can't make an admin. Only attic can. Open the page of the new admin there.",
      { admins: [founding('m-attic')] },
    ],
  ])('given it joined but %s stopped the admin step, should say why', async (...step) => {
    const [code, reason, detail, message = 'daemon says why'] = step;
    const { sheet } = await openSheet(SERVER, {
      replies: {
        mesh_approve: { ...DONE, admin_error: { code, message, detail } },
      },
    });
    fireEvent.click(box(sheet));
    await waitFor(() => {
      expect(button(sheet, 'Approve')).toBeEnabled();
    });
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(screen.getByTestId('machines-error')).toHaveTextContent(
      `server joined, but isn't an admin yet: ${reason} Try again from its page.`,
    );
  });

  it('given the hub is ahead, should say so in the sheet, as nobody joined', async () => {
    const { sheet } = await openSheet(SERVER, {
      replies: { mesh_approve: refused('HUB_AHEAD', { member_id: 'm-attic' }) },
    });
    fireEvent.click(box(sheet));
    await waitFor(() => {
      expect(button(sheet, 'Approve')).toBeEnabled();
    });
    fireEvent.click(button(sheet, 'Approve'));
    expect(await within(sheet).findByText(/^attic has newer changes to the mesh\./)).toBeVisible();
    expect(button(sheet, 'Approve')).toBeEnabled();
  });

  it('given this PC can no longer make admins while the box is ticked, should not ask for one', async () => {
    const { mesh, sheet } = await openSheet(SERVER, { replies: { mesh_approve: DONE } });
    fireEvent.click(box(sheet));
    mesh.status.mockResolvedValue(
      rosterReply({ addedBy: 'm-attic', admins: [founding('m-attic')] }),
    );
    mesh.send({ type: 'admins', admins: [], founding: false, root_key: true, added_admins: true });
    await waitFor(() => {
      expect(within(sheet).queryByRole('checkbox')).toBeNull();
    });
    // What the button does changed, so not at once.
    expect(button(sheet, 'Approve')).toBeDisabled();
    await pressable(sheet, 'Approve');
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_approve', member: 'm-server' }]);
  });

  it('given a refusal while passing machines over, should ask them again first', async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      replies: {
        mesh_admin_check: [
          { ...NONE, unreachable: ['m-attic'] },
          { ...NONE, unreachable: ['m-attic', 'm-den'] },
        ],
        mesh_approve: [refused('OP_CONFLICT'), DONE],
      },
    });
    fireEvent.click(box(sheet));
    await pressable(sheet, 'Approve and Make Admin Anyway');
    fireEvent.click(button(sheet, 'Approve and Make Admin Anyway'));
    expect(await within(sheet).findByText(/^attic and m-den can't be reached\./)).toBeVisible();
    expect(button(sheet, 'Approve and Make Admin Anyway')).toBeDisabled();
    expect(mesh.sent()).toHaveLength(1);
  });

  it('given a machine turns out too old to go on, should not take a second press as Approve alone', async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      replies: { mesh_approve: refused('MACHINES_NEED_UPDATE', { needs_update: ['m-attic'] }) },
    });
    fireEvent.click(box(sheet));
    await pressable(sheet, 'Approve');
    fireEvent.click(button(sheet, 'Approve'));
    await within(sheet).findByText('Update PurePoint on attic first.');
    fireEvent.click(button(sheet, 'Approve'));
    expect(mesh.sent()).toHaveLength(1);
  });

  it('given the approval itself is refused for a conflict, should keep the daemon’s words', async () => {
    const { sheet } = await openSheet(SERVER, {
      replies: { mesh_approve: refused('OP_CONFLICT') },
    });
    fireEvent.click(button(sheet, 'Approve'));
    expect(await within(sheet).findByText('daemon says OP_CONFLICT')).toBeVisible();
  });

  it('given it joined but was not made an admin, should say so and open its page', async () => {
    const mesh = await openSheet(SERVER, {
      replies: {
        mesh_approve: {
          ...DONE,
          admin_error: { code: 'ADMIN_LIMIT', message: 'full' },
        },
      },
    }).then(({ mesh: opened, sheet }) => {
      opened.status.mockResolvedValue(
        rosterReply({
          members: [
            ...MEMBERS,
            { id: 'm-server', kind: 'computer', name: 'server', cert_serial: '9', admin: false },
          ],
        }),
      );
      fireEvent.click(box(sheet));
      return opened;
    });
    await waitFor(() => {
      expect(button(screen.getByRole('dialog'), 'Approve')).toBeEnabled();
    });
    fireEvent.click(button(screen.getByRole('dialog'), 'Approve'));
    await gone();
    expect(screen.getByTestId('machines-error')).toHaveTextContent(
      /^server joined, but isn't an admin yet: The mesh can't take another admin now\..* Try again from its page\./,
    );
    expect(button(screen.getByTestId('machines-detail-m-server'), 'Make Admin…')).toBeEnabled();
    expect(mesh.sent()).toHaveLength(1);
  });

  it.each([
    [
      'JOINER_NEEDS_UPDATE',
      undefined,
      'It runs an older PurePoint. Update PurePoint on it, then use a new code.',
    ],
    ['NO_ROOT_KEY', { admins: [founding('m-attic')] }, 'Until it has it, approve on attic.'],
    ['POLICY_TOO_LARGE', { admins: [founding('m-attic')] }, 'Make the change on attic.'],
  ] as const)('given %s, should say so in the sheet', async (code, detail, words) => {
    const { sheet } = await openSheet(SERVER, { replies: { mesh_approve: refused(code, detail) } });
    fireEvent.click(button(sheet, 'Approve'));
    expect(await within(sheet).findByRole('alert')).toHaveTextContent(words);
  });

  it('given an added admin here, should say where to make it an admin instead', async () => {
    const { mesh, sheet } = await openSheet(SERVER, {
      options: { addedBy: 'm-attic', admins: [founding('m-attic')] },
    });
    expect(within(sheet).queryByRole('checkbox')).toBeNull();
    expect(sheet).toHaveTextContent(
      'To make it an admin too, open its page on attic once it has joined.',
    );
    expect(mesh.checks()).toBe(0);
  });

  it('given a machine that was an admin, should keep its notice and offer no box', async () => {
    const { sheet } = await openSheet({ ...SERVER, ...{ returning: 'admin' } });
    expect(sheet).toHaveTextContent('Approving makes it one again.');
    expect(within(sheet).queryByRole('checkbox')).toBeNull();
  });

  it('given it is too old to be an admin, should let it join and say what to do for the rest', async () => {
    const { mesh, sheet } = await openSheet({ ...SERVER, ...{ needs_update: true } });
    expect(sheet).toHaveTextContent('To make it an admin, first update PurePoint on it');
    fireEvent.click(button(sheet, 'Approve'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_approve', member: 'm-server' }]);
  });

  it.each([
    ['a machine', SERVER],
    ['a tablet', PHONE],
  ])(
    'given %s too old for a mesh with added admins, should offer only to refuse it',
    async (_, who) => {
      const { banner } = await withJoin(
        { ...who, ...{ needs_update: true } },
        { options: { admins: [added('m-studio', 'm-this')] } },
      );
      expect(banner).toHaveTextContent('Update PurePoint on it, then use a new code.');
      noButton(banner, /^Approve…/);
      expect(button(banner, /^Refuse…/)).toBeEnabled();
    },
  );

  it('given an admin still waiting for the key, should say so instead of offering Approve', async () => {
    const { banner } = await withJoin(SERVER, {
      options: { addedBy: 'm-attic', admins: [founding('m-attic')], rootKey: false },
    });
    expect(banner).toHaveTextContent('Approve it on attic. This PC is still waiting for its key.');
    noButton(banner, /^Approve…/);
    expect(button(banner, /^Refuse…/)).toBeEnabled();
    // In full only once, in Role.
    expect(banner).not.toHaveTextContent('gets it by itself');
    expect(await thisPc()).toHaveTextContent(
      "can't approve joins yet. It is waiting for a key from attic, and gets it by itself.",
    );
    // Adding a machine says it from the start, and beside a join that arrives.
    fireEvent.click(screen.getByRole('button', { name: 'Add a machine…' }));
    const sheet = await screen.findByTestId('machines-invite');
    expect(sheet).toHaveTextContent('Approve it on attic when it asks to join.');
    expect(sheet).toHaveTextContent('Approve it on attic. This PC is still waiting for its key.');
    noButton(sheet, /^Approve…/);
  });
});

describe('a machine that needs an update', () => {
  const OLD = { member_id: 'm-studio', state: 'ok', since: 1, needs_update: true };

  it('should say what it misses, and offer Update where that is allowed', async () => {
    const mesh = daemon({ admins: [added('m-attic', 'm-this')] });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    expect(within(detail).getByTestId('machines-needs-update')).toHaveTextContent(
      'studio runs an older PurePoint. It misses changes to the mesh, including removals, until you update it.',
    );
    expect(screen.getByTestId('machines-row-m-studio')).toHaveTextContent('Needs an update');
    // On its page that is said once, by the notice.
    expect(detail.textContent).not.toMatch(/Needs an update|update available/);
    expect(detail).toHaveTextContent('Connected');
    fireEvent.click(button(detail, 'Update…'));
    expect(
      await screen.findByRole('alertdialog', { name: 'Update PurePoint on studio?' }),
    ).toBeVisible();
  });

  it('given every added admin was stopped since, should still warn', async () => {
    const mesh = daemon({ addedAdmins: true });
    await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    expect(screen.getByTestId('machines-row-m-studio')).toHaveTextContent('Needs an update');
    expect(screen.getByTestId('machines-needs-update')).toHaveTextContent('It misses changes');
  });

  it('given the daemon says none is missed, should not go by the list of admins', async () => {
    const mesh = daemon({ admins: [added('m-attic', 'm-this')], addedAdmins: false });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    expect(screen.getByTestId('machines-row-m-studio')).toHaveTextContent('Connected');
    expect(within(detail).getByTestId('machines-needs-update')).not.toHaveTextContent('misses');
  });

  it('given only that changes, should start to warn', async () => {
    const mesh = daemon();
    await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    mesh.status.mockResolvedValue(rosterReply({ addedAdmins: true }));
    mesh.send({ type: 'admins', admins: [], founding: true, root_key: true, added_admins: true });
    await waitFor(() => {
      expect(screen.getByTestId('machines-row-m-studio')).toHaveTextContent('Needs an update');
    });
  });

  it('given no admin was ever added, should only say on its page what it stands in the way of', async () => {
    const mesh = daemon();
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    expect(screen.getByTestId('machines-row-m-studio')).toHaveTextContent('Connected');
    const note = within(detail).getByTestId('machines-needs-update');
    expect(note).toHaveTextContent(/^Needs an update before you can add an admin\.$/);
    expect(note).not.toHaveAttribute('data-tone');
    expect(button(detail, 'Update…')).toBeEnabled();
  });

  it('given no right to update it, should still say so', async () => {
    const mesh = daemon({ admin: false, admins: [founding('m-attic')] });
    const detail = await openDetail('m-studio');
    mesh.send(meshSnapshot({ members: [OLD] }));
    expect(within(detail).getByTestId('machines-needs-update')).toBeVisible();
    noButton(detail, 'Update…');
  });
});

describe('the recovery key and who stays an admin', () => {
  const enter = (dialog: HTMLElement, key = 'paper') => {
    fireEvent.change(within(dialog).getByLabelText('Recovery key'), { target: { value: key } });
  };
  const stays = (dialog: HTMLElement) =>
    within(dialog).getByRole('group', { name: 'Who stays an admin' });

  async function openRecover(replies: Replies = {}) {
    const mesh = daemon(
      { admin: false, admins: [founding('m-attic'), added('m-studio', 'm-attic')] },
      replies,
    );
    fireEvent.click(button(await thisPc(), 'Use the recovery key…'));
    const dialog = screen.getByRole('dialog', {
      name: 'Make this PC an admin with the recovery key',
    });
    return { mesh, dialog };
  }

  it('should say when it is needed, list every admin, and send who stays and who goes', async () => {
    const { mesh, dialog } = await openRecover();
    expect(dialog).toHaveAccessibleDescription(/^You need this only when you can't use attic\./);
    const group = stays(dialog);
    expect(within(group).getByRole('checkbox', { name: /^This PC/ })).toBeDisabled();
    expect(within(group).getByRole('checkbox', { name: /^attic/ })).toBeChecked();
    const studio = within(group).getByRole('checkbox', { name: /^studio.*Added by attic/ });
    fireEvent.click(studio);
    enter(dialog);
    fireEvent.click(button(dialog, 'Make Admin'));
    await gone();
    expect(mesh.sent()).toEqual([
      { type: 'mesh_recover', recovery_key: 'paper', keep: ['m-attic'], drop: ['m-studio'] },
    ]);
  });

  it('given no other admin, should list none and leave both out', async () => {
    const mesh = daemon({ admin: false });
    fireEvent.click(button(await thisPc(), 'Use the recovery key…'));
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).queryByRole('group')).toBeNull();
    enter(dialog);
    fireEvent.click(button(dialog, 'Make Admin'));
    await gone();
    expect(mesh.sent()).toEqual([{ type: 'mesh_recover', recovery_key: 'paper' }]);
  });

  it('given CONFIRM_ADMINS, should show the new list, keep the key and the choices, and ask again', async () => {
    const { mesh, dialog } = await openRecover({
      mesh_recover: [
        refused('CONFIRM_ADMINS', {
          admins: [founding('m-attic'), added('m-studio', 'm-attic'), added('m-new', 'm-attic')],
        }),
        DONE,
      ],
    });
    fireEvent.click(within(stays(dialog)).getByRole('checkbox', { name: /^studio/ }));
    enter(dialog);
    fireEvent.click(button(dialog, 'Make Admin'));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent(
      'The admins have changed. Check who stays an admin, then try again.',
    );
    expect(within(dialog).getByLabelText('Recovery key')).toHaveValue('paper');
    expect(within(stays(dialog)).getByRole('checkbox', { name: /^studio/ })).not.toBeChecked();
    expect(
      within(stays(dialog)).getByRole('checkbox', {
        name: /^m-new.*wasn't in the list before/,
      }),
    ).toBeChecked();
    await pressable(dialog, 'Make Admin');
    fireEvent.click(button(dialog, 'Make Admin'));
    await gone();
    expect(mesh.sent().at(-1)).toEqual({
      type: 'mesh_recover',
      recovery_key: 'paper',
      keep: ['m-attic', 'm-new'],
      drop: ['m-studio'],
    });
  });

  it.each(['RECOVERY_KEY_INVALID', 'RECOVERY_KEY_OTHER_MESH'])(
    'given %s, should keep the choices for another key',
    async (code) => {
      const { dialog } = await openRecover({ mesh_recover: refused(code) });
      fireEvent.click(within(stays(dialog)).getByRole('checkbox', { name: /^studio/ }));
      enter(dialog, 'typo');
      fireEvent.keyDown(within(dialog).getByLabelText('Recovery key'), { key: 'Enter' });
      expect(await within(dialog).findByRole('alert')).toHaveTextContent('recovery key');
      expect(within(stays(dialog)).getByRole('checkbox', { name: /^studio/ })).not.toBeChecked();
    },
  );

  it('given a founding admin to remove, should list the others but not it', async () => {
    const mesh = daemon(
      { admins: [founding('m-studio'), added('m-attic', 'm-studio')] },
      { mesh_revoke: [refused('RECOVERY_KEY_NEEDED'), DONE] },
    );
    const detail = await openDetail('m-studio');
    fireEvent.click(button(detail, /^More actions/));
    fireEvent.click(within(detail).getByRole('menuitem', { name: 'Remove from mesh…' }));
    fireEvent.click(button(screen.getByRole('alertdialog'), 'Remove'));
    const dialog = await screen.findByRole('dialog', {
      name: 'Enter the recovery key to remove studio',
    });
    expect(within(stays(dialog)).queryByRole('checkbox', { name: /^studio/ })).toBeNull();
    fireEvent.click(within(stays(dialog)).getByRole('checkbox', { name: /^attic/ }));
    enter(dialog);
    fireEvent.click(button(dialog, 'Remove'));
    await gone();
    expect(mesh.sent().at(-1)).toEqual({
      type: 'mesh_revoke',
      member: 'm-studio',
      recovery_key: 'paper',
      keep: [],
      drop: ['m-attic'],
    });
  });

  it('given a list nobody read, should take neither a held Enter nor a second press for it', async () => {
    const { mesh, dialog } = await openRecover({
      mesh_recover: refused('CONFIRM_ADMINS', { admins: [founding('m-attic')] }),
    });
    enter(dialog);
    const field = within(dialog).getByLabelText('Recovery key');
    fireEvent.keyDown(field, { key: 'Enter', repeat: true });
    expect(mesh.sent()).toEqual([]);
    fireEvent.keyDown(field, { key: 'Enter' });
    await within(dialog).findByRole('alert');
    // The list to read has the focus, not the field or the button.
    expect(stays(dialog)).toHaveFocus();
    expect(button(dialog, 'Make Admin')).toBeDisabled();
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(mesh.sent()).toHaveLength(1);
    await pressable(dialog, 'Make Admin');
    fireEvent.click(button(dialog, 'Make Admin'));
    await waitFor(() => {
      expect(mesh.sent()).toHaveLength(2);
    });
  });

  it('given an added admin here, should say what the key adds, not that it becomes an admin', async () => {
    const mesh = daemon({ addedBy: 'm-attic', admins: [founding('m-attic')] });
    fireEvent.click(button(await thisPc(), 'Use the recovery key…'));
    const dialog = screen.getByRole('dialog', { name: 'Use the recovery key on this PC' });
    expect(dialog).toHaveAccessibleDescription(/^This PC is already an admin\./);
    enter(dialog);
    fireEvent.click(button(dialog, 'Use the Key'));
    expect(await screen.findByText(/^This PC can now make other machines admins\./)).toBeVisible();
    expect(mesh.sent().at(-1)).toMatchObject({ type: 'mesh_recover', keep: ['m-attic'] });
  });

  describe('given a conflict the key settles, with admins only the other side has', () => {
    const rival = (entry: MeshAdmin, rival_name: string) => ({ ...entry, rival_name });
    const conflict = (...admins: MeshAdmin[]) => ({
      policy_conflict: {
        signer: 'm-far',
        version: 5,
        recovery: true,
        message: 'Two admins changed the mesh.',
        admins,
      },
    });
    const FAR = rival(founding('m-far'), 'far');
    const NEAR_FAR = rival(added('m-shed', 'm-far'), 'shed');

    it('should list them by their name there from the start, and name them all', async () => {
      const mesh = daemon({ admins: [founding('m-attic')], status: conflict(FAR, NEAR_FAR) });
      fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
      const dialog = screen.getByRole('dialog');
      const group = stays(dialog);
      expect(within(group).getByRole('checkbox', { name: /^far/ })).toBeChecked();
      fireEvent.click(
        within(group).getByRole('checkbox', {
          name: /^shed.*Added by far · this PC doesn't know it: if you untick it, it leaves the mesh$/,
        }),
      );
      enter(dialog);
      fireEvent.click(button(dialog, 'Settle'));
      await gone();
      expect(mesh.sent()).toEqual([
        {
          type: 'mesh_recover',
          recovery_key: 'paper',
          keep: ['m-attic', 'm-far'],
          drop: ['m-shed'],
        },
      ]);
    });

    it('should name one this roster has as everywhere else, and one the refusal adds', async () => {
      const mesh = daemon(
        { status: conflict(rival(founding('m-studio'), 'old name')) },
        {
          mesh_recover: [
            refused('CONFIRM_ADMINS', { admins: [rival(founding('m-studio'), 'old name'), FAR] }),
            DONE,
          ],
        },
      );
      fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
      const dialog = screen.getByRole('dialog');
      expect(within(stays(dialog)).getByRole('checkbox', { name: /^studio/ })).toBeChecked();
      expect(stays(dialog)).not.toHaveTextContent("doesn't know it");
      enter(dialog);
      fireEvent.click(button(dialog, 'Settle'));
      expect(
        await within(dialog).findByRole('checkbox', {
          name: /^far.* · this PC doesn't know it: .* leaves the mesh · wasn't in the list before$/,
        }),
      ).toBeChecked();
      await pressable(dialog, 'Settle');
      fireEvent.click(button(dialog, 'Settle'));
      await gone();
      expect(mesh.sent().at(-1)).toMatchObject({ keep: ['m-studio', 'm-far'], drop: [] });
    });

    const REMOVED = { ...founding('m-attic'), removed_there: true };
    const LEAVES = "attic was removed on the other side. If you don't keep it, it leaves the mesh.";

    it('given the other side removed one, should not keep it unless the person says so', async () => {
      const mesh = daemon({ admins: [founding('m-attic')], status: conflict(REMOVED) });
      fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
      const dialog = screen.getByRole('dialog');
      expect(within(stays(dialog)).getAllByRole('checkbox', { name: /^attic/ })).toHaveLength(1);
      expect(within(stays(dialog)).getByRole('checkbox', { name: /^attic/ })).not.toBeChecked();
      expect(within(dialog).getByText(LEAVES)).toBeVisible();
      enter(dialog);
      fireEvent.click(button(dialog, 'Settle'));
      await gone();
      expect(mesh.sent().at(-1)).toMatchObject({ keep: [], drop: ['m-attic'] });
    });

    it('given only the refusal says it was removed, should untick it, and then leave the choice alone', async () => {
      const again = refused('CONFIRM_ADMINS', { admins: [REMOVED] });
      const mesh = daemon(
        { admins: [founding('m-attic')], status: conflict() },
        { mesh_recover: [again, again, DONE] },
      );
      fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
      const dialog = screen.getByRole('dialog');
      const attic = () => within(stays(dialog)).getByRole('checkbox', { name: /^attic/ });
      expect(attic()).toBeChecked();
      enter(dialog);
      fireEvent.click(button(dialog, 'Settle'));
      expect(await within(dialog).findByText(LEAVES)).toBeVisible();
      expect(attic()).not.toBeChecked();
      fireEvent.click(attic());
      await pressable(dialog, 'Settle');
      fireEvent.click(button(dialog, 'Settle'));
      await waitFor(() => {
        expect(mesh.sent()).toHaveLength(2);
      });
      await within(dialog).findByRole('alert');
      await pressable(dialog, 'Settle');
      expect(attic()).toBeChecked();
      fireEvent.click(button(dialog, 'Settle'));
      await gone();
      expect(mesh.sent().at(-1)).toMatchObject({ keep: ['m-attic'], drop: [] });
    });

    it('given members the other side removed that stay, should name those still here once settled', async () => {
      const stays_here = (name: string) =>
        `${name} was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh.`;
      const told = {
        policy_conflict: {
          ...conflict().policy_conflict,
          message: `Two admins changed the mesh. ${stays_here('studio')} ${stays_here('gone')} Run it.`,
        },
      };
      const mesh = daemon({ admins: [founding('m-attic')], status: told });
      fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
      const dialog = screen.getByRole('dialog');
      enter(dialog);
      mesh.status.mockResolvedValue(rosterReply({ admins: [founding('m-attic')] }));
      fireEvent.click(button(dialog, 'Settle'));
      const said = await screen.findByText(/^The conflict is settled\./);
      expect(said).toHaveTextContent(stays_here('studio'));
      expect(said).not.toHaveTextContent('gone');
      expect(said).not.toHaveTextContent('attic');
    });

    it('given a name the daemon cleaned, or one that ends another, should find just the one it named', () => {
      const line = (name: string) => pageWords(PAGE_WORDS.settleStays, { name });
      const found = (names: string[], ...told: string[]) =>
        stillHere(
          {
            ...conflict().policy_conflict,
            message: ['Two admins changed the mesh.', ...told.map(line), 'Run it.'].join(' '),
          },
          meshRosterFrom(
            rosterReply({
              members: names.map((name) => ({ id: `m-${name}`, kind: 'computer', name })),
            }),
          ),
        );
      const turns =
        '\u061c\u200e\u200f\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069\u001b\r\n\u0085';
      for (const hidden of turns) {
        expect(found([`at${hidden}tic`], 'attic')).toEqual([line('attic')]);
      }
      expect(found(['mini', 'old mini'], 'old mini')).toEqual([line('old mini')]);
    });

    describe('and the other side removed this PC', () => {
      const THIS = { ...founding('m-this'), removed_there: true };
      const HERE =
        'This machine was removed on the other side. Keep it, or use the recovery key on another admin.';
      const thisRow = (dialog: HTMLElement) =>
        within(stays(dialog)).getByRole('checkbox', { name: /^This PC/ });

      it('should not go on, by button or Enter, until the person keeps it', async () => {
        const mesh = daemon({ admins: [founding('m-attic')], status: conflict(THIS) });
        fireEvent.click(button(await screen.findByTestId('machines-conflict'), /recovery key/));
        const dialog = screen.getByRole('dialog');
        expect(within(dialog).getByText(HERE)).toBeVisible();
        expect(thisRow(dialog)).toBeEnabled();
        expect(thisRow(dialog)).not.toBeChecked();
        enter(dialog);
        expect(button(dialog, 'Settle')).toBeDisabled();
        fireEvent.keyDown(within(dialog).getByLabelText('Recovery key'), { key: 'Enter' });
        expect(mesh.sent()).toEqual([]);
        fireEvent.click(thisRow(dialog));
        fireEvent.click(button(dialog, 'Settle'));
        await gone();
        expect(mesh.sent().at(-1)).toMatchObject({ keep: ['m-this', 'm-attic'], drop: [] });
      });

      it('given only the refusal says so as an admin is removed, should ask then', async () => {
        const mesh = daemon(
          { admins: [founding('m-studio')], status: conflict() },
          {
            mesh_revoke: [
              refused('RECOVERY_KEY_NEEDED'),
              refused('CONFIRM_ADMINS', { admins: [{ ...THIS, founding: false }] }),
              DONE,
            ],
          },
        );
        const detail = await openDetail('m-studio');
        fireEvent.click(button(detail, /^More actions/));
        fireEvent.click(within(detail).getByRole('menuitem', { name: 'Remove from mesh…' }));
        fireEvent.click(button(screen.getByRole('alertdialog'), 'Remove'));
        const dialog = await screen.findByRole('dialog', { name: /recovery key to remove studio/ });
        enter(dialog);
        fireEvent.click(button(dialog, 'Remove'));
        expect(await within(dialog).findByText(HERE)).toBeVisible();
        expect(stays(dialog)).not.toHaveTextContent("wasn't in the list before");
        expect(button(dialog, 'Remove')).toBeDisabled();
        fireEvent.click(thisRow(dialog));
        await pressable(dialog, 'Remove');
        fireEvent.click(button(dialog, 'Remove'));
        await gone();
        expect(mesh.sent().at(-1)).toMatchObject({ keep: ['m-this'], drop: [] });
      });
    });

    it('given an admin to remove with the key, should ask about them too', async () => {
      const mesh = daemon(
        { admins: [founding('m-studio')], status: conflict(FAR) },
        { mesh_revoke: [refused('RECOVERY_KEY_NEEDED'), DONE] },
      );
      const detail = await openDetail('m-studio');
      fireEvent.click(button(detail, /^More actions/));
      fireEvent.click(within(detail).getByRole('menuitem', { name: 'Remove from mesh…' }));
      fireEvent.click(button(screen.getByRole('alertdialog'), 'Remove'));
      const dialog = await screen.findByRole('dialog', { name: /recovery key to remove studio/ });
      enter(dialog);
      fireEvent.click(button(dialog, 'Remove'));
      await gone();
      expect(mesh.sent().at(-1)).toMatchObject({ keep: ['m-far'], drop: [] });
    });
  });

  it('given an added admin to remove, should need no key', async () => {
    const mesh = daemon({ admins: [added('m-studio', 'm-this')] }, { mesh_revoke: DONE });
    const detail = await openDetail('m-studio');
    fireEvent.click(button(detail, /^More actions/));
    fireEvent.click(within(detail).getByRole('menuitem', { name: 'Remove from mesh…' }));
    fireEvent.click(button(screen.getByRole('alertdialog'), 'Remove'));
    await waitFor(() => {
      expect(mesh.sent()).toEqual([{ type: 'mesh_revoke', member: 'm-studio' }]);
    });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('given a founding admin here, should say what the key is for and offer no use of it', async () => {
    daemon();
    const here = await thisPc();
    expect(here).toHaveTextContent(
      'Only needed if a machine that can make admins is lost or stolen.If you lose the key and all of those machines, nobody can make a new admin.',
    );
    noButton(here, 'Use the recovery key…');
  });
});
