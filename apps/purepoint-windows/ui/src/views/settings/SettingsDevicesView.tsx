// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsDevicesView.swift: the one
// place that lists and gives access to devices. Machines (this PC and the mesh's) run agents; phones and tablets are mesh devices only, joined with a device invite (C46)
// and given access by mesh grants. LANP phone pairing is gone (C47).
//
// In a mesh (C44) the computers are the roster's, each with its state from the local daemon's
// `SubscribeMesh` stream (`services/meshStream.ts`, `model/meshDeviceCatalog.ts`); the roster's devices are listed under Mesh devices.
// On an admin computer each member (not this one) has the admin actions (`MeshMemberAdmin.tsx`):
// Grant…, its grants with Revoke…, and Remove from Mesh…; anywhere else Devices says only an admin
// can.
import { type ReactNode, useCallback, useEffect, useState } from 'react';
import { useStore } from 'zustand';
import type { AppState, MachineState } from '../../state/appState.ts';
import {
  buildMeshDeviceCatalog,
  type MeshComputerRow,
  type MeshDeviceCatalog,
  type MeshDeviceRow,
} from '../../model/meshDeviceCatalog.ts';
import {
  meshLabel,
  meshMembership,
  meshRowDetails,
  meshRowProblem,
  meshRowState,
  meshRowTried,
} from '../../model/meshDeviceText.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import {
  type DaemonRefusal,
  type MeshRoster,
  meshIsAdmin,
  refusalMessage,
  rosterName,
} from '../../model/meshMachines.ts';
import {
  MESH_ADMIN_TEXTS,
  type MeshGrantDraft,
  allowsOnComputer,
  MESH_GRANT_NOT_FOUND,
  RECOVERY_KEY_NEEDED,
  type MeshMemberGrant,
  meshAdminText,
  meshGrantDraft,
  meshGrantDraftTexts,
  meshGrantRequests,
  meshMemberGrants,
} from '../../model/meshGrants.ts';
import type { SidebarConfirmation } from '../../model/sidebarMenu.ts';
import { isDaemonRunning } from '../../model/sidebarItem.ts';
import { showMachinePalette } from '../palette/openPalette.ts';
import type { MeshAdminRequest } from '../../services/meshStream.ts';
import {
  MeshGrantSheet,
  MeshMemberAdmin,
  MeshRecoveryKeyDialog,
  MeshRenameDialog,
} from './MeshMemberAdmin.tsx';
import { THIS_PC, localMachineName } from '../../model/meshName.ts';
import { hostNameStore } from '../../services/hostName.ts';
import { MeshApproveSheet, MeshInviteSheet, MeshPendingJoins } from './MeshDeviceJoin.tsx';
import {
  type DeviceSession,
  MESH_DEVICE_JOIN_TEXTS,
  type PendingRow,
  deviceAccessWarning,
  deviceJoinText,
  localTime,
  pendingRows,
  sessionLines,
} from '../../model/meshDeviceJoin.ts';
import { presentMeshError } from '../../model/meshErrors.ts';
import { SidebarConfirmationDialog } from '../sidebar/SidebarOutlineViewController.tsx';
import { ConnectionLogDialog } from '../sidebar/ConnectionLogDialog.tsx';
import { SettingsCaption, SettingsGroup } from './SettingsGroup.tsx';
import { Icon } from '../../theme/Icon.tsx';
import './settings.css';

export function SettingsDevicesView({
  app,
  mesh = sharedMeshFollower(),
  now = () => Date.now() / 1000,
}: {
  app: AppState;
  /** This computer's mesh (C44). */
  mesh?: MeshFollower;
  /** Unix seconds, for "last seen" and certificate expiry. */
  now?: () => number;
}) {
  const meshState = useStore(mesh.store);
  const machines = useStore(app.store, (state) => state.machines);
  // A machine's own state changing (connected, offline) re-renders its row.
  useStore(app.store, (state) => state.projectRevision);
  // A computer's Connection Log…, and Grant… on its refusal waiting for confirmation (ruling 17).
  const [logMachine, setLogMachine] = useState<MachineState | null>(null);
  const [drafting, setDrafting] = useState<{
    readonly machine: MachineState;
    readonly draft: MeshGrantDraft;
  } | null>(null);
  // Admin actions (C44, ruling 16): the member a Grant… sheet is open for, the revoke or removal
  // waiting for confirmation, and the last one's failure.
  const [granting, setGranting] = useState<{ id: string; name: string } | null>(null);
  const [confirming, setConfirming] = useState<{
    confirmation: SidebarConfirmation;
    requests: readonly MeshAdminRequest[];
    name: string;
  } | null>(null);
  const [adminError, setAdminError] = useState<string | null>(null);
  // Remove from Mesh… on an admin member: the member waiting for the paper key (MESH-ISSUE.23).
  const [recovering, setRecovering] = useState<{ id: string; name: string } | null>(null);
  // Rename… (MESH-NAME) on an admin: the member whose name is being changed.
  const [renaming, setRenaming] = useState<{ id: string; name: string } | null>(null);
  const hostName = useStore(hostNameStore, (state) => state.hostName);
  // Device joins (C46): the invite sheet, and the join being approved or refused.
  const [inviting, setInviting] = useState(false);
  const [approving, setApproving] = useState<PendingRow | null>(null);
  const [refusing, setRefusing] = useState<PendingRow | null>(null);
  // Stable, so the sheet asks for one invite when it opens (and again only on New code).
  const inviteDevice = useCallback(() => mesh.invite(), [mesh]);

  // The app follows the mesh for its lifetime (idempotent; the machines list starts it too).
  useEffect(() => {
    mesh.start();
  }, [mesh]);

  const roster = meshState.roster;
  const admin = meshIsAdmin(roster);
  const names = new Map((roster?.members ?? []).map((member) => [member.id, member.name]));
  const joins =
    roster === null ? [] : pendingRows(meshState.pending ?? [], roster.thisMember, names);
  // A grant's or an approval's target: every computer, then each roster computer still in the mesh.
  const computerTargets = (except: string | null) =>
    (roster?.members ?? [])
      .filter(
        (member) =>
          member.kind === 'computer' && member.id !== except && !roster?.revoked.has(member.id),
      )
      .map((member) => ({ id: member.id, name: member.name }));
  const thisName = localMachineName(roster, hostName);
  const machineOf = (row: MeshComputerRow) =>
    machines.find((machine) => machine.machine.id === row.memberId?.toLowerCase());
  // A computer's failed action, with Dismiss Error and, on an admin, Grant… on its refusal.
  const machineError = (machine: MachineState | undefined) => {
    if (machine === undefined) return null;
    const refusal = admin ? (machine.actionRefusal ?? null) : null;
    const draft =
      refusal === null
        ? null
        : meshGrantDraft(refusal.code, refusal.detail, roster?.thisMember ?? null);
    return (
      <MachineErrorRow
        machine={machine}
        onGrant={
          draft === null
            ? null
            : () => {
                setDrafting({ machine, draft });
              }
        }
      />
    );
  };
  // A device decision's refusal, as the other admin actions show theirs. The computer it names is
  // the one holding the join (`via`, else this one), never the device: a holder that can't be
  // reached answers with no detail, so the name given is the one the line says.
  const showRefusal = (refusal: DaemonRefusal | null, row: PendingRow) => {
    if (refusal !== null) setAdminError(refusalMessage(refusal, row.via ?? thisName, mesh.roster));
  };
  // Send, then read the roster again; a refusal reads as the mesh-errors table says, else as sent.
  const runAdmin = (requests: readonly MeshAdminRequest[], name: string) => {
    setAdminError(null);
    void mesh.adminRequests(requests).then((refusal: DaemonRefusal | null) => {
      if (refusal === null) return;
      // Removing an admin takes the paper key: ask for it once, then send the removal with it.
      const revoke = requests.length === 1 ? requests[0] : undefined;
      if (
        refusal.code === RECOVERY_KEY_NEEDED &&
        revoke?.type === 'mesh_revoke' &&
        revoke.recovery_key == null
      ) {
        setRecovering({ id: revoke.member, name });
        return;
      }
      // A row's grant had already changed (ruling 19): the roster was just read again; the
      // mesh-errors table's row says so (a Devices-only code, so the line isn't built for it).
      const changed =
        refusal.code === MESH_GRANT_NOT_FOUND ? presentMeshError(refusal.code, name, null) : null;
      setAdminError(
        changed === null
          ? refusalMessage(refusal, name, mesh.roster)
          : `${changed.title}. ${changed.message}`,
      );
    });
  };
  // The admin actions under member `memberId`'s row; null when this computer may not, or it is this one.
  const memberAdmin = (memberId: string | null, name: string, offline?: boolean) => {
    if (roster === null || memberId === null) return null;
    if (memberId.toLowerCase() === roster.thisMember.toLowerCase()) return null;
    // Any computer whose grants on this one allow them restarts, updates or wakes it (MESH-ADMIN).
    const effective = meshState.grants.get(memberId);
    const allows = (op: string) => admin || allowsOnComputer(effective, op);
    const offers =
      offline === undefined
        ? false
        : offline
          ? allows('wake')
          : allows('daemon_restart') || allows('daemon_update');
    if (!admin && !offers) return null;
    const confirmed = (kind: 'restart' | 'update', request: MeshAdminRequest): (() => void) => {
      const t = MESH_ADMIN_TEXTS;
      const confirmation =
        kind === 'restart'
          ? {
              title: meshAdminText(t.restartTitle, name),
              message: meshAdminText(t.restartMessage, name),
              confirmTitle: t.restartConfirm,
            }
          : {
              title: meshAdminText(t.updateTitle, name),
              message: meshAdminText(t.updateMessage, name),
              confirmTitle: t.updateConfirm,
            };
      return () => {
        setConfirming({
          confirmation,
          requests: [request],
          name,
        });
      };
    };
    // A computer's own actions (C51); a phone's row has none.
    const computer =
      offline === undefined
        ? undefined
        : {
            offline,
            onRestart: allows('daemon_restart')
              ? confirmed('restart', { type: 'mesh_restart', member: memberId })
              : undefined,
            onUpdate: allows('daemon_update')
              ? confirmed('update', { type: 'mesh_update', member: memberId, version: null })
              : undefined,
            onWake: allows('wake')
              ? () => {
                  runAdmin([{ type: 'mesh_wake', member: memberId, via: null }], name);
                }
              : undefined,
          };
    return (
      <MeshMemberAdmin
        name={name}
        computer={computer}
        grants={admin ? meshMemberGrants(roster.grants, memberId, names) : []}
        onGrant={
          admin
            ? () => {
                setGranting({ id: memberId, name });
              }
            : undefined
        }
        onRevoke={(grant: MeshMemberGrant) => {
          const fill = { grant: grant.label, target: grant.to };
          setConfirming({
            confirmation: {
              title: meshAdminText(MESH_ADMIN_TEXTS.revokeGrantTitle, name, fill),
              message: meshAdminText(MESH_ADMIN_TEXTS.revokeGrantMessage, name, fill),
              confirmTitle: MESH_ADMIN_TEXTS.revokeGrantConfirm,
            },
            requests: [grant.ungrant],
            name,
          });
        }}
        onRename={
          admin && offline !== undefined
            ? () => {
                setRenaming({ id: memberId, name });
              }
            : undefined
        }
        onRemove={
          admin
            ? () => {
                setConfirming({
                  confirmation: {
                    title: meshAdminText(MESH_ADMIN_TEXTS.removeTitle, name),
                    message: meshAdminText(MESH_ADMIN_TEXTS.removeMessage, name),
                    confirmTitle: MESH_ADMIN_TEXTS.removeConfirm,
                  },
                  requests: [{ type: 'mesh_revoke', member: memberId }],
                  name,
                });
              }
            : undefined
        }
      />
    );
  };
  const meshCatalog: MeshDeviceCatalog | null =
    roster === null
      ? null
      : buildMeshDeviceCatalog({
          thisMember: roster.thisMember,
          thisName,
          roster: roster.members,
          entries: meshState.entries,
        });
  const nowSeconds = now();
  return (
    <div className="settings-pane" data-testid="settings-devices">
      <div className="settings-title-row">
        <h2 className="settings-title">Devices</h2>
      </div>
      <SettingsCaption>
        Machines run agents. Phones and tablets control them with the access you choose.
      </SettingsCaption>
      <SettingsGroup
        testId="devices-computers"
        label={
          <span className="settings-label-icon">
            <Icon name="desktopcomputer" size={12} /> Machines
          </span>
        }
      >
        <div className="devices-row" data-testid="devices-this-pc">
          <div className="settings-row devices-row-top">
            <div className="devices-label">
              <span className="devices-icon" data-highlighted="true">
                <Icon name="desktopcomputer" size={16} />
              </span>
              <div className="devices-label-text">
                <div className="devices-name-row">
                  <span className="devices-name">{thisName}</span>
                </div>
                {thisName !== THIS_PC && <p className="settings-caption">{THIS_PC}</p>}
              </div>
            </div>
            <span className="settings-spacer" />
            <HomeButton app={app} machineId="local" name={thisName} />
            {admin && roster !== null && (
              <button
                type="button"
                className="settings-button"
                data-testid="devices-this-pc-rename"
                onClick={() => {
                  setRenaming({ id: roster.thisMember, name: thisName });
                }}
              >
                {MESH_ADMIN_TEXTS.rename}
              </button>
            )}
          </div>
        </div>
        {meshCatalog?.computers.map((row) =>
          row.source === 'mesh' ? (
            <MeshComputerRowView
              key={row.id}
              row={row}
              nowSeconds={nowSeconds}
              machine={machineOf(row)}
              onShowLog={setLogMachine}
              app={app}
              admin={memberAdmin(row.memberId, row.name, row.offline)}
              error={machineError(machineOf(row))}
            />
          ) : null,
        )}
        {roster !== null && !admin && (
          <p className="settings-caption" data-testid="devices-mesh-not-admin">
            {MESH_ADMIN_TEXTS.notAdmin}
          </p>
        )}
        {adminError !== null && (
          <p className="settings-error" role="alert" data-testid="devices-mesh-admin-error">
            {adminError}
          </p>
        )}
        {roster !== null && !meshState.live && (
          <p className="settings-caption" data-testid="devices-mesh-waiting">
            Waiting for this machine&apos;s daemon…
          </p>
        )}
        {roster?.unboundSockets.map((socket) => (
          <p
            key={socket.memberId}
            className="settings-error"
            role="alert"
            data-testid={`devices-mesh-unbound-${socket.memberId}`}
          >
            {unboundSocketWarning(socket, roster)}
          </p>
        ))}
        {roster !== null && deviceAccessWarning(roster.devices) !== null && (
          <p className="settings-error" role="alert" data-testid="devices-mesh-device-access">
            {deviceAccessWarning(roster.devices)}
          </p>
        )}
        {roster !== null && (
          <div className="settings-row">
            <span className="settings-spacer" />
            <button
              type="button"
              className="settings-button"
              data-testid="devices-mesh-add-device"
              onClick={() => {
                setInviting(true);
              }}
            >
              {MESH_DEVICE_JOIN_TEXTS.addDevice}
            </button>
          </div>
        )}
      </SettingsGroup>

      {joins.length > 0 && (
        <SettingsGroup
          testId="devices-mesh-joins"
          label={
            <span className="settings-label-icon">
              <Icon name="iphone" size={12} /> {MESH_DEVICE_JOIN_TEXTS.pendingHeader}
            </span>
          }
        >
          <MeshPendingJoins
            rows={joins}
            admin={admin}
            onApprove={(row) => {
              setAdminError(null);
              setApproving(row);
            }}
            onRefuse={(row) => {
              setAdminError(null);
              setRefusing(row);
            }}
          />
        </SettingsGroup>
      )}

      {meshCatalog !== null && meshCatalog.devices.length > 0 && (
        <SettingsGroup
          testId="devices-mesh-devices"
          label={
            <span className="settings-label-icon">
              <Icon name="iphone" size={12} /> Mesh devices
            </span>
          }
        >
          {meshCatalog.devices.map((row) => (
            <MeshDeviceRowView
              key={row.id}
              row={row}
              nowSeconds={nowSeconds}
              sessions={meshState.sessions ?? []}
              admin={memberAdmin(row.memberId, row.name)}
            />
          ))}
        </SettingsGroup>
      )}

      {granting !== null && roster !== null && (
        <MeshGrantSheet
          name={granting.name}
          targets={computerTargets(granting.id)}
          onGrant={(preset, target) => {
            const { id, name } = granting;
            setGranting(null);
            runAdmin(meshGrantRequests(preset, id, target, null), name);
          }}
          onCancel={() => {
            setGranting(null);
          }}
        />
      )}
      {inviting && (
        <MeshInviteSheet
          invite={inviteDevice}
          onDone={() => {
            setInviting(false);
          }}
        />
      )}
      {approving !== null && (
        <MeshApproveSheet
          row={approving}
          targets={computerTargets(null)}
          onApprove={(preset, target) => {
            const row = approving;
            setApproving(null);
            void mesh.approveDevice(row.memberId, preset, target).then((refusal) => {
              showRefusal(refusal, row);
            });
          }}
          onCancel={() => {
            setApproving(null);
          }}
        />
      )}
      {refusing !== null && (
        <SidebarConfirmationDialog
          confirmation={{
            title: deviceJoinText(MESH_DEVICE_JOIN_TEXTS.refuseTitle, { name: refusing.name }),
            message: deviceJoinText(MESH_DEVICE_JOIN_TEXTS.refuseMessage, { name: refusing.name }),
            confirmTitle: MESH_DEVICE_JOIN_TEXTS.refuseConfirm,
          }}
          onConfirm={() => {
            const row = refusing;
            setRefusing(null);
            void mesh.refuseDevice(row.memberId).then((refusal) => {
              showRefusal(refusal, row);
            });
          }}
          onCancel={() => {
            setRefusing(null);
          }}
        />
      )}
      {confirming !== null && (
        <SidebarConfirmationDialog
          confirmation={confirming.confirmation}
          onConfirm={() => {
            const { requests, name } = confirming;
            setConfirming(null);
            runAdmin(requests, name);
          }}
          onCancel={() => {
            setConfirming(null);
          }}
        />
      )}
      {renaming !== null && roster !== null && (
        <MeshRenameDialog
          name={renaming.name}
          member={renaming.id}
          roster={roster.members}
          onRename={async (name) => {
            setAdminError(null);
            const refusal = await mesh.adminRequests([
              { type: 'mesh_rename', member: renaming.id, name },
            ]);
            if (refusal === null) {
              setRenaming(null);
              return null;
            }
            return refusalMessage(refusal, renaming.name, mesh.roster);
          }}
          onCancel={() => {
            setRenaming(null);
          }}
        />
      )}
      {recovering !== null && (
        <MeshRecoveryKeyDialog
          name={recovering.name}
          onRemove={(recoveryKey) => {
            const { id, name } = recovering;
            setRecovering(null);
            runAdmin([{ type: 'mesh_revoke', member: id, recovery_key: recoveryKey }], name);
          }}
          onCancel={() => {
            setRecovering(null);
          }}
        />
      )}
      {logMachine !== null && (
        <ConnectionLogDialog
          key={logMachine.machine.id}
          machine={logMachine}
          onDismiss={() => {
            setLogMachine(null);
          }}
        />
      )}
      {drafting !== null && (
        <SidebarConfirmationDialog
          confirmation={(() => {
            const words = meshGrantDraftTexts(
              drafting.draft,
              rosterName(roster, drafting.draft.grant.to) ?? drafting.machine.machine.name,
            );
            return { title: words.title, message: words.message, confirmTitle: words.confirm };
          })()}
          onConfirm={() => {
            const { machine, draft } = drafting;
            setDrafting(null);
            void mesh.adminRequests([draft.request]).then((refusal) => {
              // Signed: the refused action can be tried again; refused: say why, as the others do.
              if (refusal === null) machine.dismissError();
              else machine.actionError = refusalMessage(refusal, machine.machine.name, mesh.roster);
            });
          }}
          onCancel={() => {
            setDrafting(null);
          }}
        />
      )}
    </div>
  );
}

/**
 * A virtual machine socket the daemon could not bind (C41, ruling 15), named by the roster, else
 * by its member ID.
 */
export function unboundSocketWarning(
  socket: { readonly memberId: string; readonly error: string },
  roster: MeshRoster | null,
): string {
  const name = rosterName(roster, socket.memberId) ?? socket.memberId;
  return `Can't open the mesh endpoint for ${name}: ${socket.error}`;
}

/** A mesh computer (C44): its C30 label, state, route and how it answered. */
function MeshComputerRowView({
  row,
  nowSeconds,
  machine,
  onShowLog,
  app,
  admin,
  error,
}: {
  row: MeshComputerRow;
  nowSeconds: number;
  /** The app's connection to it, once the machines list has it. */
  machine: MachineState | undefined;
  onShowLog: (machine: MachineState) => void;
  app: AppState;
  /** The admin actions, on an admin computer. */
  admin: ReactNode;
  /** Its failed action, with Dismiss Error and Grant…, if any. */
  error: ReactNode;
}) {
  const state = meshRowState(row);
  const problem = meshRowProblem(row);
  const details = meshRowDetails(row, nowSeconds);
  const tried = meshRowTried(row);
  const membership = meshMembership(row.admin, row.certNotAfter, nowSeconds);
  return (
    <div
      className="devices-row"
      data-testid={`devices-mesh-computer-${row.id}`}
      data-offline={row.offline ? 'true' : undefined}
      data-error={row.state === 'error' ? 'true' : undefined}
    >
      <div className="settings-row devices-row-top">
        <div className="devices-label">
          <span className="devices-icon">
            <Icon name="desktopcomputer" size={16} />
          </span>
          <div className="devices-label-text">
            <div className="devices-name-row">
              <span className="devices-name">{row.name}</span>
            </div>
            {state !== null && <p className="settings-caption">{state}</p>}
            {problem !== null && <p className="settings-caption">{problem}</p>}
            {row.memberId !== null && (
              <p className="devices-detail">{meshLabel(row.name, row.memberId)}</p>
            )}
            {details.length > 0 && <p className="devices-detail">{details.join(' · ')}</p>}
            {tried !== null && <p className="devices-detail">{tried}</p>}
            {membership !== null && <p className="devices-detail">{membership}</p>}
          </div>
        </div>
        <span className="settings-spacer" />
        {row.memberId !== null && (
          <HomeButton app={app} machineId={row.memberId.toLowerCase()} name={row.name} />
        )}
      </div>
      {machine !== undefined && <MachineControls machine={machine} onShowLog={onShowLog} />}
      {error}
      {admin}
    </div>
  );
}

/**
 * Home…: the computer's Home launcher, where its Home sessions start (MESH-ONE: the sidebar has no
 * Computers section). Disabled while the computer's daemon is not running.
 */
function HomeButton({ app, machineId, name }: { app: AppState; machineId: string; name: string }) {
  useStore(app.store, (state) => state.projectRevision);
  const machine = app.machines.find((candidate) => candidate.machine.id === machineId);
  const running =
    machineId === 'local' ||
    (machine?.discoverHome !== undefined && isDaemonRunning(machine.snapshot().state));
  return (
    <button
      type="button"
      className="settings-button"
      data-testid={`devices-home-${machineId}`}
      disabled={!running}
      title={`Open ${name}'s Home launcher`}
      onClick={() => {
        // The launcher opens over the window, so Settings steps aside.
        app.setShowSettings(false);
        showMachinePalette(app, machineId);
      }}
    >
      Home…
    </button>
  );
}

/**
 * A machine's connection controls: Connect or Disconnect, Show Hidden Projects and
 * Connection Log….
 */
function MachineControls({
  machine,
  onShowLog,
}: {
  machine: MachineState;
  onShowLog: (machine: MachineState) => void;
}) {
  const snapshot = machine.snapshot();
  const connected = snapshot.state.kind !== 'disconnected';
  const id = machine.machine.id;
  return (
    <div className="settings-row" data-testid={`devices-machine-actions-${id}`}>
      <span className="settings-spacer" />
      <button
        type="button"
        className="settings-button"
        onClick={() => {
          // Disconnect keeps its checkouts and their tabs, greyed, so it does not ask.
          if (connected) machine.disconnect({ remember: true });
          else machine.connect();
        }}
      >
        {connected ? 'Disconnect' : 'Connect'}
      </button>
      {snapshot.hiddenProjectCount > 0 && (
        <button
          type="button"
          className="settings-button"
          onClick={() => {
            machine.showHiddenProjects();
          }}
        >
          {`Show Hidden Projects (${String(snapshot.hiddenProjectCount)})`}
        </button>
      )}
      <button
        type="button"
        className="settings-button"
        onClick={() => {
          onShowLog(machine);
        }}
      >
        Connection Log…
      </button>
    </div>
  );
}

/**
 * A computer's failed action (project discovery, a refusal): Devices had no place
 * for it, so it shows on the row with Dismiss Error and, when an admin can grant past the
 * refusal, Grant… (ruling 17).
 */
function MachineErrorRow({
  machine,
  onGrant,
}: {
  machine: MachineState;
  onGrant: (() => void) | null;
}) {
  const error = machine.snapshot().actionError;
  if (error === null) return null;
  return (
    <div className="settings-row" data-testid={`devices-machine-error-${machine.machine.id}`}>
      <p className="settings-error" role="alert">
        {error}
      </p>
      <span className="settings-spacer" />
      {onGrant !== null && (
        <button type="button" className="settings-button" onClick={onGrant}>
          {MESH_ADMIN_TEXTS.grant}
        </button>
      )}
      <button
        type="button"
        className="settings-button"
        onClick={() => {
          machine.dismissError();
        }}
      >
        Dismiss Error
      </button>
    </div>
  );
}

/** A mesh device (a phone or tablet in the roster): label and membership. */
function MeshDeviceRowView({
  row,
  nowSeconds,
  sessions,
  admin,
}: {
  row: MeshDeviceRow;
  nowSeconds: number;
  /** This computer's device sessions (all phones'). */
  sessions: readonly DeviceSession[];
  /** The admin actions, on an admin computer. */
  admin: ReactNode;
}) {
  const membership = meshMembership(row.admin, row.certNotAfter, nowSeconds);
  return (
    <div className="devices-row" data-testid={`devices-mesh-device-${row.id}`}>
      <div className="settings-row devices-row-top">
        <div className="devices-label">
          <span className="devices-icon">
            <Icon name="iphone" size={16} />
          </span>
          <div className="devices-label-text">
            <div className="devices-name-row">
              <span className="devices-name">{row.name}</span>
            </div>
            {row.memberId !== null && (
              <p className="devices-detail">{meshLabel(row.name, row.memberId)}</p>
            )}
            {membership !== null && <p className="devices-detail">{membership}</p>}
            {/* Its sessions on this computer (C45, ruling 33); a revoke ends them within 1 s. */}
            {row.memberId !== null &&
              sessionLines(sessions, row.memberId).map((line) => (
                <p
                  key={line.session}
                  className="devices-detail"
                  data-testid={`devices-mesh-session-${line.session}`}
                >
                  {deviceJoinText(line.text, { time: localTime(line.since) })}
                </p>
              ))}
          </div>
        </div>
      </div>
      {admin}
    </div>
  );
}
