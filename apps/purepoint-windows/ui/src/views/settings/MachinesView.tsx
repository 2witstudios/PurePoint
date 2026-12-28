// Settings › Machines & devices (V5): a list of the mesh's machines, phones and tablets, one line
// each, beside the detail of the selected one. Joins waiting for an admin sit at the top of the
// list; a policy conflict (V9) sits above everything. In no mesh, the page explains itself and
// offers the three ways in: add a machine, add a phone or tablet, or join a mesh with a code (V8).
//
// Everything comes from this PC's daemon: the roster from `mesh_status`, each machine's state, the
// waiting joins and this PC's own join from its `SubscribeMesh` stream (`services/meshStream.ts`).
// Admin actions go back to it, which signs a new policy; the roster is then read again.
import { type ReactNode, useCallback, useEffect, useState } from 'react';
import { useStore } from 'zustand';
import type { AppState, MachineState } from '../../state/appState.ts';
import {
  type MeshComputerRow,
  type MeshDeviceRow,
  buildMeshDeviceCatalog,
} from '../../model/meshDeviceCatalog.ts';
import { meshDay } from '../../model/meshDeviceText.ts';
import {
  type DaemonRefusal,
  meshIsAdmin,
  refusalMessage,
  rosterName,
} from '../../model/meshMachines.ts';
import {
  MESH_ADMIN_TEXTS,
  MESH_GRANT_NOT_FOUND,
  MESH_PRESETS,
  type MeshPreset,
  allowsOnComputer,
  meshAdminText,
} from '../../model/meshGrants.ts';
import {
  MESH_DEVICE_JOIN_TEXTS,
  type PendingRow,
  deviceJoinText,
  isMachineJoin,
  localTime,
  pendingRows,
} from '../../model/meshDeviceJoin.ts';
import { presentMeshError } from '../../model/meshErrors.ts';
import {
  adminChoices,
  adminEntry,
  adminRefusal,
  adminsForKey,
  foundingNames,
  approveStep,
  joinedWithoutAdmin,
  otherAdminNames,
  recoveryRefusal,
  stillHere,
} from '../../model/meshAdmins.ts';
import { localMachineName } from '../../model/meshName.ts';
import {
  type StatusTone,
  EVERY_MACHINE,
  PAGE_WORDS,
  accessInForce,
  pageWords,
  countLine,
  deviceAccess,
  deviceLine,
  leaveMessage,
  machineLine,
  machineStatus,
} from '../../model/machinesPage.ts';
import { type RunningThere, updateConfirmMessage } from '../../model/machineUpdate.ts';
import type { SidebarConfirmation } from '../../model/sidebarMenu.ts';
import type { MeshJoining } from '../../protocol';
import { hostNameStore } from '../../services/hostName.ts';
import {
  type MeshAdminRequest,
  type MeshFollower,
  sharedMeshFollower,
} from '../../services/meshStream.ts';
import { Icon } from '../../theme/Icon.tsx';
import type { SfSymbolName } from '../../theme/icons.ts';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import { ConnectionLogDialog } from '../sidebar/ConnectionLogDialog.tsx';
import { SidebarConfirmationDialog } from '../sidebar/SidebarOutlineViewController.tsx';
import { MakeAdminDialog } from './AdminDialogs.tsx';
import { DeviceDetail, MachineDetail, ThisPcDetail } from './MachineDetail.tsx';
import { CustomizeDialog, MachineTargetsDialog, RecoveryKeyDialog } from './MeshDialogs.tsx';
import { MemberAdminSheet, type MemberSheet } from './MemberAdminSheet.tsx';
import {
  CreateMeshSheet,
  JoinMeshSheet,
  MeshApproveSheet,
  MeshInviteSheet,
} from './MeshJoinSheets.tsx';
import './settings.css';

type InviteKind = 'computer' | 'device';

/** The one sheet or dialog open over the page. */
type Sheet =
  | { readonly kind: 'invite'; readonly of: InviteKind }
  /** No mesh yet: make one, then invite. */
  | { readonly kind: 'create'; readonly then: InviteKind }
  | { readonly kind: 'join' }
  | { readonly kind: 'approve'; readonly row: PendingRow }
  | { readonly kind: 'refuse'; readonly row: PendingRow }
  | MemberSheet
  | { readonly kind: 'makeAdmin'; readonly id: string; readonly name: string }
  | { readonly kind: 'becomeAdmin'; readonly use: RecoveryUse }
  | { readonly kind: 'customize'; readonly row: MeshDeviceRow }
  | { readonly kind: 'targets'; readonly row: MeshDeviceRow }
  /** A preset chosen over access that was customized, which it would replace. */
  | { readonly kind: 'replace'; readonly row: MeshDeviceRow; readonly preset: MeshPreset }
  | { readonly kind: 'log'; readonly machine: MachineState }
  | {
      readonly kind: 'confirm';
      readonly confirmation: SidebarConfirmation;
      readonly requests: readonly MeshAdminRequest[];
      /** Who a refusal is about. */
      readonly name: string;
      /** What to say once it is done. */
      readonly done?: string;
    }
  /** Update… was chosen, and that machine is asked what it stops there: nothing shows yet. */
  | { readonly kind: 'askingToUpdate'; readonly row: MeshComputerRow }
  | {
      readonly kind: 'update';
      readonly row: MeshComputerRow;
      /** What the update stops there; null when that machine didn't say. */
      readonly running: RunningThere | null;
    };

/**
 * What the recovery key is used for on this PC: to make it an admin, on an admin another one added to
 * let it make others, or to settle a conflict, which also makes it an admin.
 */
type RecoveryUse = 'become' | 'more' | 'settle';

const RECOVERY_WORDS = {
  become: {
    title: PAGE_WORDS.recoverTitle,
    text: PAGE_WORDS.adminText,
    confirm: PAGE_WORDS.adminConfirm,
    done: PAGE_WORDS.adminDone,
  },
  more: {
    title: PAGE_WORDS.recoverTitleAdded,
    text: PAGE_WORDS.adminTextAdded,
    confirm: PAGE_WORDS.adminConfirmAdded,
    done: PAGE_WORDS.adminDoneAdded,
  },
  settle: {
    title: PAGE_WORDS.settleTitle,
    text: PAGE_WORDS.settleText,
    confirm: PAGE_WORDS.settleConfirm,
    done: PAGE_WORDS.settleDone,
  },
} as const satisfies Record<RecoveryUse, object>;

export function MachinesView({
  app,
  version,
  mesh = sharedMeshFollower(),
  now = () => Date.now() / 1000,
}: {
  app: AppState;
  /** This PC's PurePoint version. */
  version: string;
  mesh?: MeshFollower;
  /** Unix seconds, for "last seen" and certificate expiry. */
  now?: () => number;
}) {
  const state = useStore(mesh.store);
  const machines = useStore(app.store, (current) => current.machines);
  // A machine's own state changing (connected, offline) re-renders its row.
  useStore(app.store, (current) => current.projectRevision);
  const hostName = useStore(hostNameStore, (current) => current.hostName);
  const [selected, setSelected] = useState<string | null>(null);
  const [sheet, setSheet] = useState<Sheet | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Stable, so the sheet asks for one invite when it opens (and again only on New code).
  const invite = useCallback((kind: InviteKind) => mesh.invite(kind), [mesh]);
  const newAdmin = sheet?.kind === 'makeAdmin' ? sheet.id : null;
  const askAdmin = useCallback(() => mesh.adminCheck(newAdmin), [mesh, newAdmin]);

  // The app follows the mesh for its lifetime (idempotent). A policy conflict comes only with the
  // roster, so opening the page reads it again.
  useEffect(() => {
    mesh.start();
    void mesh.refreshRoster();
  }, [mesh]);

  const close = () => {
    setSheet(null);
  };
  const open = (next: Sheet) => {
    setFailure(null);
    setNotice(null);
    setSheet(next);
  };

  const select = (id: string | null) => {
    setSelected(id);
    setSheet((now) => (now?.kind === 'askingToUpdate' ? null : now));
  };

  const { roster } = state;
  const admin = meshIsAdmin(roster);
  const nowSeconds = now();
  const thisName = localMachineName(roster, hostName);

  /** Send, then read the roster again; a refusal shows above the page as the errors table says. */
  const run = (requests: readonly MeshAdminRequest[], name: string, done?: string) =>
    perform(() => mesh.adminRequests(requests), name, done);

  const perform = async (
    send: () => Promise<DaemonRefusal | null>,
    name: string,
    done?: string,
  ): Promise<void> => {
    setFailure(null);
    setNotice(null);
    setBusy(true);
    const refusal = await send();
    setBusy(false);
    if (refusal === null) {
      if (done !== undefined) setNotice(done);
      return;
    }
    // The grant had already changed (ruling 19); the roster was just read again.
    const changed =
      refusal.code === MESH_GRANT_NOT_FOUND ? presentMeshError(refusal.code, name, null) : null;
    setFailure(
      changed === null
        ? refusalMessage(refusal, name, mesh.roster)
        : `${changed.title}. ${changed.message}`,
    );
  };

  const setAccess = (row: MeshDeviceRow, ops: readonly string[], targets: readonly string[]) => {
    const change = async () => {
      const refusal = await mesh.setAccess(row.id, ops, targets);
      if (refusal === null) return null;
      // Say what it can still do: a wider access than the one chosen may be in force.
      const held = accessInForce(
        row.name,
        deviceAccess(mesh.roster?.grants ?? [], row.id, now()),
        (id) => rosterName(mesh.roster, id) ?? id,
        refusal.certain,
      );
      return { code: '', message: `${held} ${refusalMessage(refusal, row.name, mesh.roster)}` };
    };
    void perform(change, row.name);
  };

  /** A join decision's refusal names the machine holding the join, never the one joining. */
  const decided = (refusal: DaemonRefusal | null, row: PendingRow) => {
    if (refusal !== null) setFailure(refusalMessage(refusal, row.via ?? thisName, mesh.roster));
  };

  const waitingJoins = (): PendingRow[] =>
    pendingRows(
      state.pending ?? [],
      roster?.thisMember ?? null,
      new Map((roster?.members ?? []).map((member) => [member.id, member.name])),
    );

  /** Each waiting join, with Approve… and Refuse…: in the list, and in the invite sheet over it. */
  const joinBanners = (rows: readonly PendingRow[], inSheet = false): ReactNode =>
    rows.map((row) => (
      <PendingBanner
        key={row.memberId}
        row={row}
        title={
          inSheet
            ? pageWords(PAGE_WORDS.joinArrived, { name: row.name })
            : `${row.name} wants to join`
        }
        admin={admin}
        blocked={
          admin && roster?.rootKey === false
            ? pageWords(PAGE_WORDS.adminWaitingShort, { admins: otherAdminNames(roster) })
            : row.needsUpdate && roster?.addedAdmins === true
              ? PAGE_WORDS.joinNeedsUpdate
              : null
        }
        onApprove={() => {
          open({ kind: 'approve', row });
        }}
        onRefuse={() => {
          open({ kind: 'refuse', row });
        }}
      />
    ));

  const sheets = (): ReactNode => {
    // A new mesh's recovery key is up, above this page: the first invite waits for it.
    if (sheet === null || state.recoveryKey !== null) return null;
    switch (sheet.kind) {
      case 'invite':
        return (
          <MeshInviteSheet
            kind={sheet.of}
            invite={invite}
            approveStep={approveStep(roster)}
            waiting={joinBanners(
              waitingJoins().filter(
                (row) => isMachineJoin(row.memberId) === (sheet.of === 'computer'),
              ),
              true,
            )}
            onDone={close}
          />
        );
      case 'create':
        return (
          <CreateMeshSheet
            create={() => mesh.create()}
            onCreated={() => {
              setSheet({ kind: 'invite', of: sheet.then });
            }}
            onJoin={() => {
              open({ kind: 'join' });
            }}
            onCancel={close}
          />
        );
      case 'join':
        return <JoinMeshSheet join={(code) => mesh.join(code)} onDone={close} />;
      case 'approve':
        return (
          <MeshApproveSheet
            row={sheet.row}
            targets={machineTargets}
            askAdmin={roster?.founding === true ? askAdmin : null}
            adminElsewhere={foundingNames(roster)}
            onApprove={async (preset, target, choice) => {
              const { memberId, name, via } = sheet.row;
              const answer = await mesh.approve(memberId, preset, target, choice);
              // A refusal names the machine holding the join, never the one joining.
              if (answer.refusal !== null) {
                return adminRefusal(answer.refusal, via ?? thisName, mesh.roster);
              }
              close();
              if (answer.adminRefusal !== null) {
                setFailure(joinedWithoutAdmin(answer.adminRefusal, name, mesh.roster));
                select(memberId);
              }
              return null;
            }}
            onCancel={close}
          />
        );
      case 'refuse':
        return (
          <SidebarConfirmationDialog
            confirmation={{
              title: deviceJoinText(MESH_DEVICE_JOIN_TEXTS.refuseTitle, { name: sheet.row.name }),
              message: isMachineJoin(sheet.row.memberId)
                ? deviceJoinText(MESH_DEVICE_JOIN_TEXTS.refuseMessageMachine, {
                    name: sheet.row.name,
                  })
                : deviceJoinText(MESH_DEVICE_JOIN_TEXTS.refuseMessage, { name: sheet.row.name }),
              confirmTitle: MESH_DEVICE_JOIN_TEXTS.refuseConfirm,
            }}
            onConfirm={() => {
              close();
              void mesh.refuse(sheet.row.memberId).then((refusal) => {
                decided(refusal, sheet.row);
              });
            }}
            onCancel={close}
          />
        );
      case 'rename':
      case 'remove':
      case 'removeAdmin':
        return (
          <MemberAdminSheet
            sheet={sheet}
            mesh={mesh}
            onShow={setSheet}
            onFailure={setFailure}
            onBusy={setBusy}
          />
        );
      case 'makeAdmin':
        return (
          <MakeAdminDialog
            name={sheet.name}
            hasDevices={(roster?.members ?? []).some(
              ({ id, kind }) => kind === 'device' && !roster?.revoked.has(id),
            )}
            ask={askAdmin}
            onMake={async (anyway) => {
              const refusal = await mesh.adminRequests([
                { type: 'mesh_add_admin', member: sheet.id, ...(anyway ? { anyway } : {}) },
              ]);
              if (refusal !== null) {
                return adminRefusal(refusal, sheet.name, mesh.roster, sheet.id);
              }
              close();
              setNotice(pageWords(PAGE_WORDS.adminMakeDone, { name: sheet.name }));
              return null;
            }}
            onCancel={close}
          />
        );
      case 'becomeAdmin': {
        const words = RECOVERY_WORDS[sheet.use];
        return (
          <RecoveryKeyDialog
            title={pageWords(words.title)}
            message={pageWords(
              sheet.use === 'settle' && !admin
                ? `${words.text} ${PAGE_WORDS.settleMakesAdmin}`
                : words.text,
              { admins: foundingNames(roster) || 'an admin machine' },
            )}
            confirm={words.confirm}
            admins={adminChoices(adminsForKey(roster), roster, null)}
            onSubmit={async (recoveryKey, others) => {
              const conflict = mesh.roster?.conflict ?? null;
              const refusal = await mesh.adminRequests([
                { type: 'mesh_recover', recovery_key: recoveryKey, ...others },
              ]);
              if (refusal !== null) return recoveryRefusal(refusal, thisName, mesh.roster, null);
              close();
              setNotice([pageWords(words.done), ...stillHere(conflict, mesh.roster)].join(' '));
              return null;
            }}
            onCancel={close}
          />
        );
      }
      case 'customize':
      case 'targets': {
        if (roster === null) return null;
        const member = sheet.row.id;
        const access = deviceAccess(roster.grants, member, nowSeconds);
        const save = (ops: readonly string[], targets: readonly string[]) => {
          close();
          setAccess(sheet.row, ops, targets);
        };
        return sheet.kind === 'customize' ? (
          <CustomizeDialog
            name={sheet.row.name}
            access={access}
            onSave={(ops) => {
              save(ops, targetsOf(access.targets));
            }}
            onCancel={close}
          />
        ) : (
          <MachineTargetsDialog
            name={sheet.row.name}
            current={access.targets}
            machines={machineTargets}
            onSave={(targets) => {
              save([...access.ops], targets);
            }}
            onCancel={close}
          />
        );
      }
      case 'replace': {
        if (roster === null) return null;
        const targets = targetsOf(deviceAccess(roster.grants, sheet.row.id, nowSeconds).targets);
        return (
          <SidebarConfirmationDialog
            confirmation={{
              title: PAGE_WORDS.replaceCustomTitle,
              message: PAGE_WORDS.replaceCustomText,
              confirmTitle: PAGE_WORDS.replaceCustomConfirm,
            }}
            onConfirm={() => {
              close();
              setAccess(sheet.row, MESH_PRESETS[sheet.preset], targets);
            }}
            onCancel={close}
          />
        );
      }
      case 'log':
        return <ConnectionLogDialog machine={sheet.machine} onDismiss={close} />;
      case 'askingToUpdate':
        return null;
      case 'update':
        return (
          <SidebarConfirmationDialog
            confirmation={{
              title: meshAdminText(MESH_ADMIN_TEXTS.updateTitle, sheet.row.name),
              message: updateConfirmMessage(sheet.row.name, sheet.running),
              confirmTitle: MESH_ADMIN_TEXTS.updateConfirm,
            }}
            onConfirm={() => {
              close();
              void mesh.updates.update(sheet.row.id, sheet.row.daemonVersion);
            }}
            onCancel={close}
          />
        );
      case 'confirm':
        return (
          <SidebarConfirmationDialog
            confirmation={sheet.confirmation}
            onConfirm={() => {
              close();
              void run(sheet.requests, sheet.name, sheet.done);
            }}
            onCancel={close}
          />
        );
    }
  };

  // Every machine still in the mesh, this PC included: where a phone or tablet may be let in.
  const machineTargets = (roster?.members ?? [])
    .filter((member) => member.kind === 'computer' && !roster?.revoked.has(member.id))
    .map(({ id, name }) => ({ id, name }));

  /**
   * Settles a policy conflict by signing the policy in force here again: renaming this PC to the
   * name it has changes nothing else.
   */
  const signAgain = () => {
    const me = roster?.members.find((member) => member.id === roster.thisMember);
    if (me === undefined) return;
    void run([{ type: 'mesh_rename', member: me.id, name: me.name }], me.name);
  };

  const messages = (
    <>
      {roster?.conflict != null && (
        <div className="machines-notice" role="alert" data-testid="machines-conflict">
          <Icon name="exclamationmark.triangle" size={16} />
          <p>
            <b>Two admins made different changes</b>
            <br />
            {roster.conflict.message}
            {!roster.conflict.recovery && (
              <>
                <br />
                {admin
                  ? 'Signing again keeps what this PC has now. Make any missing change afterwards.'
                  : 'Ask an admin to sign again.'}
              </>
            )}
          </p>
          {roster.conflict.recovery ? (
            <button
              type="button"
              className="settings-button"
              disabled={busy}
              onClick={() => {
                open({ kind: 'becomeAdmin', use: 'settle' });
              }}
            >
              {PAGE_WORDS.recoverOpen}
            </button>
          ) : (
            admin && (
              <button type="button" className="settings-button" disabled={busy} onClick={signAgain}>
                Sign again
              </button>
            )
          )}
        </div>
      )}
      {failure !== null && (
        <div className="machines-notice" role="alert" data-testid="machines-error">
          <p>{failure}</p>
          <button
            type="button"
            className="settings-button"
            onClick={() => {
              setFailure(null);
            }}
          >
            Dismiss
          </button>
        </div>
      )}
      {notice !== null && (
        <div className="machines-notice" role="status" data-tone="ok">
          <p>{notice}</p>
        </div>
      )}
      {(roster !== null || state.joining !== null) && !state.live && (
        <div className="machines-notice" role="status" data-testid="machines-waiting">
          <p>{pageWords(PAGE_WORDS.daemonWaiting)}</p>
        </div>
      )}
    </>
  );

  if (roster === null) {
    return (
      <div className="settings-section" data-testid="settings-machines">
        <div className="settings-header">
          <h1>Machines &amp; devices</h1>
        </div>
        {messages}
        {state.loaded && (state.live || state.joining !== null) ? (
          <FirstRun
            joining={state.joining}
            onAdd={(kind) => {
              open({ kind: 'create', then: kind });
            }}
            onJoin={() => {
              open({ kind: 'join' });
            }}
            onCancelJoin={() => {
              void run([{ type: 'mesh_leave' }], thisName);
            }}
            nowSeconds={nowSeconds}
          />
        ) : (
          <div className="machines-first" role="status">
            {pageWords(PAGE_WORDS.daemonWaiting)}
          </div>
        )}
        {sheets()}
      </div>
    );
  }

  const catalog = buildMeshDeviceCatalog({
    addedAdmins: roster.addedAdmins,
    thisMember: roster.thisMember,
    thisName,
    roster: roster.members.filter((member) => !roster.revoked.has(member.id)),
    entries: state.entries,
  });
  const joins = waitingJoins();
  const machineOf = (row: MeshComputerRow) =>
    machines.find((machine) => machine.machine.id === row.memberId?.toLowerCase());
  const isDisconnected = (row: MeshComputerRow) =>
    machineOf(row)?.snapshot().state.kind === 'disconnected';
  const isActive = (row: MeshDeviceRow) =>
    (state.sessions ?? []).some((session) => session.memberId === row.memberId);

  const confirm = (
    confirmation: SidebarConfirmation,
    requests: readonly MeshAdminRequest[],
    name: string,
    done?: string,
  ) => {
    open({
      kind: 'confirm',
      confirmation,
      requests,
      name,
      ...(done === undefined ? {} : { done }),
    });
  };
  /** Remove as Admin… on another machine's page, Stop Being an Admin… on this PC's. */
  const stopAdmin = (member: string, name: string) => {
    const here = member === roster.thisMember;
    confirm(
      {
        title: pageWords(here ? PAGE_WORDS.adminStopTitle : PAGE_WORDS.adminRemoveTitle, { name }),
        message: pageWords(PAGE_WORDS.adminStopText, { admins: foundingNames(roster) }),
        confirmTitle: here ? PAGE_WORDS.adminStopConfirm : PAGE_WORDS.adminRemoveConfirm,
      },
      [{ type: 'mesh_stop_admin', member }],
      name,
      pageWords(PAGE_WORDS.adminStopDone, { name }),
    );
  };
  const [thisPc, ...others] = catalog.computers;
  const device = catalog.devices.find((row) => row.id === selected);
  const machine = others.find((row) => row.id === selected);

  const machineDetail = (row: MeshComputerRow) => {
    // Any machine whose grants on this PC allow them restarts, updates or wakes it (MESH-ADMIN).
    const grants = state.grants.get(row.id);
    const allows = (op: string) => admin || allowsOnComputer(grants, op);
    return (
      <MachineDetail
        row={row}
        confirm={(members) => mesh.confirmMembers(members)}
        machine={machineOf(row)}
        roster={roster}
        version={version}
        nowSeconds={nowSeconds}
        updates={mesh.updates}
        mayUpdate={admin || grants != null ? allows('daemon_update') : null}
        actions={{
          rename: admin
            ? () => {
                open({ kind: 'rename', id: row.id, name: row.name });
              }
            : undefined,
          restart: allows('daemon_restart')
            ? () => {
                confirm(
                  {
                    title: meshAdminText(MESH_ADMIN_TEXTS.restartTitle, row.name),
                    message: MESH_ADMIN_TEXTS.restartMessage,
                    confirmTitle: MESH_ADMIN_TEXTS.restartConfirm,
                  },
                  [{ type: 'mesh_restart', member: row.id }],
                  row.name,
                );
              }
            : undefined,
          update: allows('daemon_update')
            ? () => {
                const asking: Sheet = { kind: 'askingToUpdate', row };
                open(asking);
                void runningOn(machineOf(row)).then((running) => {
                  setSheet((now) => (now === asking ? { kind: 'update', row, running } : now));
                });
              }
            : undefined,
          wake: allows('wake')
            ? () => {
                void run(
                  [{ type: 'mesh_wake', member: row.id, via: null }],
                  row.name,
                  `Asked ${row.name} to wake. It can take a minute.`,
                );
              }
            : undefined,
          remove: admin
            ? () => {
                open({ kind: 'remove', id: row.id, name: row.name });
              }
            : undefined,
          makeAdmin:
            roster.founding && !row.admin
              ? () => {
                  open({ kind: 'makeAdmin', id: row.id, name: row.name });
                }
              : undefined,
          stopAdmin:
            admin && adminEntry(roster, row.id)?.founding === false
              ? () => {
                  stopAdmin(row.id, row.name);
                }
              : undefined,
          showLog: (shown) => {
            open({ kind: 'log', machine: shown });
          },
        }}
      />
    );
  };

  const deviceDetail = (row: MeshDeviceRow) => {
    const access = deviceAccess(roster.grants, row.id, nowSeconds);
    return (
      <DeviceDetail
        row={row}
        confirm={(members) => mesh.confirmMembers(members)}
        access={access}
        roster={roster}
        sessions={state.sessions ?? []}
        nowSeconds={nowSeconds}
        admin={admin}
        busy={busy}
        onPreset={(preset) => {
          if (access.level === 'custom') open({ kind: 'replace', row, preset });
          else setAccess(row, MESH_PRESETS[preset], targetsOf(access.targets));
        }}
        onCustomize={() => {
          open({ kind: 'customize', row });
        }}
        onTargets={() => {
          open({ kind: 'targets', row });
        }}
        onRename={() => {
          open({ kind: 'rename', id: row.id, name: row.name });
        }}
        onRemove={() => {
          open({ kind: 'remove', id: row.id, name: row.name });
        }}
      />
    );
  };

  const thisPcDetail = (row: MeshComputerRow) => (
    <ThisPcDetail
      row={row}
      confirm={(members) => mesh.confirmMembers(members)}
      roster={roster}
      version={version}
      nowSeconds={nowSeconds}
      admin={admin}
      onRename={() => {
        open({ kind: 'rename', id: roster.thisMember, name: row.name });
      }}
      onHub={(on) => {
        const current = rosterName(roster, roster.hub?.memberId);
        confirm(
          on
            ? {
                title: pageWords(PAGE_WORDS.hubMakeTitle),
                message: [
                  pageWords(PAGE_WORDS.hubMakeText),
                  ...(current === null
                    ? []
                    : [pageWords(PAGE_WORDS.hubMakeReplaces, { hub: current })]),
                ].join(' '),
                confirmTitle: PAGE_WORDS.hubMakeConfirm,
              }
            : {
                title: pageWords(PAGE_WORDS.hubStopTitle),
                message: PAGE_WORDS.hubStopText,
                confirmTitle: PAGE_WORDS.hubStopConfirm,
              },
          [{ type: 'mesh_hub_set', member: on ? roster.thisMember : null, addresses: [] }],
          thisName,
        );
      }}
      onRecover={() => {
        open({ kind: 'becomeAdmin', use: admin ? 'more' : 'become' });
      }}
      onStopAdmin={() => {
        stopAdmin(roster.thisMember, pageWords('<this>'));
      }}
      onLeave={() => {
        const others = roster.members.filter(
          ({ id }) => id !== roster.thisMember && !roster.revoked.has(id),
        );
        confirm(
          {
            title: pageWords(PAGE_WORDS.leaveTitle),
            message: leaveMessage(
              roster.hub?.isHub === true,
              admin && !others.some((member) => member.admin),
              !others.some((member) => member.kind === 'computer'),
            ),
            confirmTitle: PAGE_WORDS.leaveConfirm,
          },
          // The daemon refuses to leave with the mesh's root key on disk unless told to forget it,
          // and a PC that is no longer an admin may still hold it.
          [{ type: 'mesh_leave', forget_root: true }],
          thisName,
        );
      }}
    />
  );

  /** `line`, after that an agent let `id` in. */
  const lineOf = (id: string, line: string) =>
    roster.letIn.some(({ member }) => member === id) ? `${PAGE_WORDS.letInShort} · ${line}` : line;

  return (
    <div className="settings-section" data-testid="settings-machines">
      <div className="settings-header">
        <h1>Machines &amp; devices</h1>
        <span className="settings-secondary">
          {countLine(catalog.computers.length, catalog.devices.length)}
        </span>
        <span className="settings-spacer" />
        <button
          type="button"
          className="settings-button"
          onClick={() => {
            open({ kind: 'invite', of: 'computer' });
          }}
        >
          Add a machine…
        </button>
        <button
          type="button"
          className="settings-button settings-button-primary"
          onClick={() => {
            open({ kind: 'invite', of: 'device' });
          }}
        >
          {MESH_DEVICE_JOIN_TEXTS.addDevice}
        </button>
      </div>
      {messages}
      <div className="machines-body">
        <div className="machines-list">
          <QuietScrollLayer axis="y" />
          {joinBanners(joins)}
          <ListGroup title="Machines" count={catalog.computers.length}>
            {thisPc !== undefined && (
              <ListRow
                id={thisPc.id}
                icon="desktopcomputer"
                tone="ok"
                name={thisPc.name}
                line={lineOf(thisPc.id, roster.hub?.isHub === true ? 'This PC · hub' : 'This PC')}
                you
                admin={thisPc.admin}
                selected={device === undefined && machine === undefined}
                onSelect={select}
              />
            )}
            {others.map((row) => (
              <ListRow
                key={row.id}
                id={row.id}
                icon="desktopcomputer"
                tone={machineStatus(row, isDisconnected(row)).tone}
                name={row.name}
                line={lineOf(row.id, machineLine(row, isDisconnected(row), nowSeconds))}
                admin={row.admin}
                selected={row === machine}
                onSelect={select}
              />
            ))}
          </ListGroup>
          <ListGroup title="Phones & tablets" count={catalog.devices.length}>
            {catalog.devices.map((row) => (
              <ListRow
                key={row.id}
                id={row.id}
                icon="iphone"
                tone={isActive(row) ? 'ok' : 'off'}
                name={row.name}
                line={lineOf(
                  row.id,
                  deviceLine(deviceAccess(roster.grants, row.id, nowSeconds), isActive(row)),
                )}
                selected={row === device}
                onSelect={select}
              />
            ))}
            {catalog.devices.length === 0 && (
              <p className="machines-group-hint">{PAGE_WORDS.devicesEmpty}</p>
            )}
          </ListGroup>
        </div>
        {/* Keyed, so a new selection starts at the top with its folds closed. */}
        <div className="machines-detail" key={device?.id ?? machine?.id ?? 'this'}>
          <QuietScrollLayer axis="y" />
          {device !== undefined
            ? deviceDetail(device)
            : machine !== undefined
              ? machineDetail(machine)
              : thisPc !== undefined && thisPcDetail(thisPc)}
        </div>
      </div>
      {sheets()}
    </div>
  );
}

/** How long the confirmation waits to hear what runs on the machine. */
const RUNNING_WAIT_MS = 5_000;

/** What runs on `machine`, or null when it doesn't say in time. */
async function runningOn(machine: MachineState | undefined): Promise<RunningThere | null> {
  if (machine === undefined) return null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<null>((resolve) => {
    timer = setTimeout(() => {
      resolve(null);
    }, RUNNING_WAIT_MS);
  });
  const asked = machine.client.send({ type: 'machine_stats' }).then(
    (response) => {
      if (response.type !== 'machine_stats') return null;
      const { agents_resumable: agents, agents_ending: terminals } = response;
      return agents === undefined || terminals === undefined ? null : { agents, terminals };
    },
    () => null,
  );
  const running = await Promise.race([asked, late]);
  clearTimeout(timer);
  return running;
}

/** Where new access applies: where the device already has some, else everywhere. */
function targetsOf(targets: readonly string[]): readonly string[] {
  return targets.length === 0 ? [EVERY_MACHINE] : targets;
}

// MARK: - The list

function ListGroup({
  title,
  count,
  children,
}: {
  title: string;
  count: number;
  children: ReactNode;
}) {
  return (
    <section aria-label={title}>
      <h2 className="machines-group">
        <span>{title}</span>
        <span>{count}</span>
      </h2>
      {children}
    </section>
  );
}

function ListRow({
  id,
  icon,
  tone,
  name,
  line,
  you = false,
  admin = false,
  selected,
  onSelect,
}: {
  id: string;
  icon: SfSymbolName;
  tone: StatusTone;
  name: string;
  line: string;
  you?: boolean;
  admin?: boolean;
  selected: boolean;
  onSelect: (id: string) => void;
}) {
  return (
    <button
      type="button"
      className="machines-row"
      data-testid={`machines-row-${id}`}
      aria-current={selected ? 'true' : undefined}
      onClick={() => {
        onSelect(id);
      }}
    >
      <span className="machines-row-icon">
        <Icon name={icon} size={16} />
        <span className="machines-dot" data-tone={tone} />
      </span>
      <span className="machines-row-text">
        <span className="machines-row-name">{name}</span>
        <small>{line}</small>
      </span>
      {admin && <span className="machines-you">{PAGE_WORDS.adminBadge}</span>}
      {you && <span className="machines-you">You</span>}
    </button>
  );
}

/** A join waiting for an admin (C46, V8), with the characters to compare. */
function PendingBanner({
  row,
  admin,
  blocked,
  onApprove,
  onRefuse,
  title,
}: {
  row: PendingRow;
  title: string;
  admin: boolean;
  /** Why it can't be approved here now; it can still be refused. */
  blocked: string | null;
  onApprove: () => void;
  onRefuse: () => void;
}) {
  const machine = isMachineJoin(row.memberId);
  return (
    <div className="machines-pending" data-testid={`machines-pending-${row.memberId}`}>
      <b>
        <Icon name={machine ? 'desktopcomputer' : 'iphone'} size={14} />
        <span>{title}</span>
      </b>
      <small>
        {[
          pageWords(PAGE_WORDS.pendingShows, { fingerprint: row.fingerprint }),
          deviceJoinText(MESH_DEVICE_JOIN_TEXTS.usedAt, { time: localTime(row.at) }),
          row.via === null
            ? null
            : deviceJoinText(MESH_DEVICE_JOIN_TEXTS.via, { computer: row.via }),
        ]
          .filter((part) => part !== null)
          .join(' · ')}
      </small>
      {admin && blocked !== null && <small className="machines-pending-blocked">{blocked}</small>}
      {admin ? (
        <div className="settings-row">
          {blocked === null && (
            <button
              type="button"
              className="settings-button settings-button-primary"
              aria-label={`${MESH_DEVICE_JOIN_TEXTS.approve} ${row.name}`}
              onClick={onApprove}
            >
              {MESH_DEVICE_JOIN_TEXTS.approve}
            </button>
          )}
          <button
            type="button"
            className="settings-button"
            aria-label={`${MESH_DEVICE_JOIN_TEXTS.refuse} ${row.name}`}
            onClick={onRefuse}
          >
            {MESH_DEVICE_JOIN_TEXTS.refuse}
          </button>
        </div>
      ) : (
        <small>{MESH_DEVICE_JOIN_TEXTS.pendingNotAdmin}</small>
      )}
    </div>
  );
}

// MARK: - First run

function Choice({
  icon,
  title,
  text,
  onChoose,
}: {
  icon: SfSymbolName;
  title: string;
  text: string;
  onChoose: () => void;
}) {
  return (
    <button type="button" className="machines-choice" onClick={onChoose}>
      <Icon name={icon} size={22} />
      <b>{title}</b>
      <small>{text}</small>
    </button>
  );
}

/** In no mesh: what this page is for and the ways in, or this PC's own join while it waits (V8). */
function FirstRun({
  joining,
  onAdd,
  onJoin,
  onCancelJoin,
  nowSeconds,
}: {
  joining: MeshJoining | null;
  onAdd: (kind: InviteKind) => void;
  onJoin: () => void;
  onCancelJoin: () => void;
  nowSeconds: number;
}) {
  const waiting = joining?.state === 'waiting' && joining.expires_at > nowSeconds;
  if (joining !== null && waiting) {
    return (
      <div className="machines-first" data-testid="machines-joining">
        <h2>{pageWords(PAGE_WORDS.waitingTitle)}</h2>
        <p>{pageWords(PAGE_WORDS.waitingText)}</p>
        <b className="settings-mono">{joining.fingerprint}</b>
        <p>
          {pageWords(PAGE_WORDS.waitingKeeps, {
            // It lasts a day, so the hour alone would not say which.
            time: `${meshDay(joining.expires_at)}, ${localTime(joining.expires_at)}`,
          })}
        </p>
        <button type="button" className="settings-button" onClick={onCancelJoin}>
          {PAGE_WORDS.waitingCancel}
        </button>
      </div>
    );
  }
  return (
    <div className="machines-first" data-testid="machines-first-run">
      {joining !== null && (
        <div className="machines-join-ended" role="alert" data-testid="machines-join-ended">
          <b>
            {pageWords(
              joining.state === 'refused'
                ? PAGE_WORDS.joinRefusedTitle
                : PAGE_WORDS.joinExpiredTitle,
            )}
          </b>
          <p>{joining.message ?? PAGE_WORDS.joinEndedText}</p>
        </div>
      )}
      <h2>{PAGE_WORDS.firstTitle}</h2>
      <p>{PAGE_WORDS.firstText}</p>
      <div className="machines-first-choices">
        <Choice
          icon="desktopcomputer"
          title={PAGE_WORDS.firstMachineTitle}
          text={pageWords(PAGE_WORDS.firstMachineText)}
          onChoose={() => {
            onAdd('computer');
          }}
        />
        <Choice
          icon="iphone"
          title={PAGE_WORDS.firstDeviceTitle}
          text={pageWords(PAGE_WORDS.firstDeviceText)}
          onChoose={() => {
            onAdd('device');
          }}
        />
        <Choice
          icon="arrow.right.arrow.left"
          title={PAGE_WORDS.firstJoinTitle}
          text={PAGE_WORDS.firstJoinText}
          onChoose={onJoin}
        />
      </div>
    </div>
  );
}
