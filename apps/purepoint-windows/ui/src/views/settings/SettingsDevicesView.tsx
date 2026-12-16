// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsDevicesView.swift (LANP-12,
// LANP-13, LANP-15): the one place that lists, adds and gives access to devices. Computers (this
// PC, SSH-added computers) run agents; phones and tablets control this PC with the access set
// here. Routes show how each is reached.
//
// Differences from Swift:
// - "Allow phones on this network" is here as well as in Point Guard setup, and its caption
//   says how Windows Firewall must allow Point Guard on private networks.
// - A stopped Point Guard is not started here (REQ-WINAPP-086); this PC's row offers Start /
//   Retry instead.
//
// In a mesh (C44) the computers are the roster's, each with its state from the local daemon's
// `SubscribeMesh` stream (`services/meshStream.ts`, `model/meshDeviceCatalog.ts`); SSH machines
// that are a mesh computer show once, as it; the roster's devices are listed under Mesh devices.
// On an admin computer each member (not this one) has the admin actions (`MeshMemberAdmin.tsx`):
// Grant…, its grants with Revoke…, and Remove from Mesh…; anywhere else Devices says only an admin
// can.
import { type ReactNode, useCallback, useEffect, useState } from 'react';
import { useStore } from 'zustand';
import type { AppState, MachineState } from '../../state/appState.ts';
import type { PiChatModel } from '../../state/piChat.ts';
import {
  PHONE_ACCESS_LEVELS,
  field,
  levelTerminals,
  levelTitle,
  levelWorkspaceManagement,
  phoneAccessLevel,
  phoneAccessSummary,
  text,
  type PointGuardServiceState,
} from '../../state/pointGuardService.ts';
import { buildDeviceCatalog, routeSummary, type DeviceEntry } from '../../state/deviceCatalog.ts';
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
  MESH_GRANT_NOT_FOUND,
  type MeshMemberGrant,
  meshAdminText,
  meshGrantRequests,
  meshMemberGrants,
} from '../../model/meshGrants.ts';
import { type SidebarConfirmation, sidebarConfirmation } from '../../model/sidebarMenu.ts';
import type { MeshAdminRequest } from '../../services/meshStream.ts';
import { MeshGrantSheet, MeshMemberAdmin } from './MeshMemberAdmin.tsx';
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
import type { JsonValue } from '../../services/pointguard.ts';
import { SidebarConfirmationDialog } from '../sidebar/SidebarOutlineViewController.tsx';
import { AddDeviceSheet } from './AddDeviceSheet.tsx';
import { DeviceRowLabel, machineDeviceStatus } from './DeviceRows.tsx';
import { SettingsCaption, SettingsGroup, SettingsToggle } from './SettingsGroup.tsx';
import { Icon } from '../../theme/Icon.tsx';
import '../chat/pointGuard.css';
import './settings.css';

/** How often the view follows the bridge's routes (it rechecks network interfaces every 10 s). */
export const DEVICES_REFRESH_MS = 10_000;

/** The caption under "Allow phones on this network". */
/** While a change waits for Apply and restart (`pending`), the running bridge keeps the other setting. */
export function allowsLANCaption(allowsLAN: boolean, pending = false): string {
  if (pending)
    return allowsLAN
      ? 'Saved. Phones and tablets on this network can reach this PC after Point Guard restarts.'
      : 'Saved. Phones and tablets on this network can still reach this PC until Point Guard restarts.';
  return allowsLAN
    ? 'Phones and tablets on the same Wi-Fi or Tailscale network can reach this PC. Turn off to allow Tailscale only.'
    : 'Only phones and tablets on your Tailscale network can reach this PC.';
}

/** Windows asks once whether Point Guard may listen on the network; private networks only. */
export const FIREWALL_CAPTION =
  'If a phone on your Wi-Fi cannot connect, allow PurePoint Point Guard (Node.js JavaScript Runtime) through Windows Firewall on private networks, and make sure Windows sees this Wi-Fi as a private network.';

export function SettingsDevicesView({
  app,
  service,
  chat,
  refreshMs = DEVICES_REFRESH_MS,
  mesh = sharedMeshFollower(),
  now = () => Date.now() / 1000,
}: {
  app: AppState;
  service: PointGuardServiceState;
  chat: PiChatModel;
  refreshMs?: number;
  /** This computer's mesh (C44). */
  mesh?: MeshFollower;
  /** Unix seconds, for "last seen" and certificate expiry. */
  now?: () => number;
}) {
  const meshState = useStore(mesh.store);
  const pg = useStore(service.store);
  const machines = useStore(app.store, (state) => state.machines);
  // A machine's own state changing (connected, offline) re-renders its row.
  useStore(app.store, (state) => state.projectRevision);
  const busy = useStore(chat.store, (state) => state.snapshot?.busy === true);
  const [showAdd, setShowAdd] = useState(false);
  const [removing, setRemoving] = useState<MachineState | null>(null);
  // Admin actions (C44, ruling 16): the member a Grant… sheet is open for, the revoke or removal
  // waiting for confirmation, and the last one's failure.
  const [granting, setGranting] = useState<{ id: string; name: string } | null>(null);
  const [confirming, setConfirming] = useState<{
    confirmation: SidebarConfirmation;
    requests: readonly MeshAdminRequest[];
    name: string;
  } | null>(null);
  const [adminError, setAdminError] = useState<string | null>(null);
  // Device joins (C46): the invite sheet, and the join being approved or refused.
  const [inviting, setInviting] = useState(false);
  const [approving, setApproving] = useState<PendingRow | null>(null);
  const [refusing, setRefusing] = useState<PendingRow | null>(null);
  // Stable, so the sheet asks for one invite when it opens (and again only on New code).
  const inviteDevice = useCallback(() => mesh.invite(), [mesh]);

  // Follow the bridge's routes while visible.
  useEffect(() => {
    const tick = () => {
      if (service.store.getState().ready) void service.refresh();
    };
    tick();
    const timer = setInterval(tick, refreshMs);
    return () => {
      clearInterval(timer);
    };
  }, [service, refreshMs]);

  // The app follows the mesh for its lifetime (idempotent; the machines list starts it too).
  useEffect(() => {
    mesh.start();
  }, [mesh]);

  const sshMachines = machines.filter((machine) => machine.machine.kind !== 'mesh');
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
  const thisName = pg.hostLabel ?? 'This PC';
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
  const memberAdmin = (memberId: string | null, name: string) => {
    if (!admin || roster === null || memberId === null) return null;
    if (memberId.toLowerCase() === roster.thisMember.toLowerCase()) return null;
    return (
      <MeshMemberAdmin
        name={name}
        grants={meshMemberGrants(roster.grants, memberId, names)}
        onGrant={() => {
          setGranting({ id: memberId, name });
        }}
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
        onRemove={() => {
          setConfirming({
            confirmation: {
              title: meshAdminText(MESH_ADMIN_TEXTS.removeTitle, name),
              message: meshAdminText(MESH_ADMIN_TEXTS.removeMessage, name),
              confirmTitle: MESH_ADMIN_TEXTS.removeConfirm,
            },
            requests: [{ type: 'mesh_revoke', member: memberId }],
            name,
          });
        }}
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
          ssh: sshMachines.map((machine) => ({
            id: machine.machine.id,
            name: machine.machine.name,
            host: machine.machine.sshHost,
            machineId: machine.machine.memberId ?? null,
          })),
          // Legacy LANP phones are listed under Phones & tablets, from Point Guard.
          lanpPhones: [],
          entries: meshState.entries,
        });
  const nowSeconds = now();
  // Enrol… (MESH-SSH): the machine joins the mesh, then the registry (now naming its member) is
  // read again, so it merges into its mesh computer row. A refusal reads as the admin actions'.
  const enrolSsh = async (machine: MachineState): Promise<string | null> => {
    const name = machine.machine.name;
    const result = await mesh.enrolSsh(name);
    if (!('memberId' in result)) return refusalMessage(result, name, mesh.roster);
    await app.reloadMachines();
    return null;
  };
  // SSH machines that are a listed mesh computer (R14): shown as it, each still removable there.
  const mergedSsh = (memberId: string | null): MachineState[] =>
    meshCatalog === null || memberId === null
      ? []
      : sshMachines.filter(
          (machine) =>
            machine.machine.memberId?.toLowerCase() === memberId.toLowerCase() &&
            !meshCatalog.computers.some(
              (row) => row.source === 'ssh' && row.id === machine.machine.id,
            ),
        );

  const catalog = buildDeviceCatalog({
    thisComputer: { name: pg.hostLabel ?? 'This PC', endpoints: pg.endpoints },
    sshComputers: sshMachines.map((machine) => ({
      id: machine.machine.id,
      name: machine.machine.name,
      sshHost: machine.machine.sshHost,
    })),
    controllers: pg.devices.flatMap((device) => {
      const id = text(field(device, 'deviceId'));
      return id === null ? [] : [{ id, name: text(field(device, 'name')) ?? 'Phone' }];
    }),
  });
  const routes = routeSummary(pg.endpoints);
  const reachability = service.reachabilityMessage;

  return (
    <div className="settings-pane" data-testid="settings-devices">
      <div className="settings-title-row">
        <h2 className="settings-title">Devices</h2>
        <span className="settings-spacer" />
        <button
          type="button"
          className="settings-button"
          data-testid="devices-add"
          onClick={() => {
            setShowAdd(true);
          }}
        >
          Add device…
        </button>
      </div>
      <SettingsCaption>
        Computers run agents. Phones and tablets control them with the access you choose.
      </SettingsCaption>
      {pg.error !== null && (
        <p className="settings-error" role="alert">
          {pg.error}
        </p>
      )}
      {pg.hasPendingEnrollmentCleanup && (
        <div className="settings-row">
          <button
            type="button"
            className="settings-button"
            onClick={() => void service.retryEnrollmentCleanup()}
          >
            Retry pending pairing revocations
          </button>
        </div>
      )}

      <SettingsGroup
        testId="devices-computers"
        label={
          <span className="settings-label-icon">
            <Icon name="desktopcomputer" size={12} /> Computers
          </span>
        }
      >
        {catalog.computers.map((entry) =>
          entry.kind === 'thisComputer' ? (
            <div key={entry.id} className="devices-row" data-testid="devices-this-pc">
              <div className="settings-row devices-row-top">
                <DeviceRowLabel entry={entry} caption="This PC · runs Point Guard" highlighted />
                <span className="settings-spacer" />
                {!pg.ready && <span className="settings-caption-inline">{pg.phase}</span>}
                {!pg.running && (
                  <button
                    type="button"
                    className="settings-button"
                    onClick={() => void service.start()}
                  >
                    Start / Retry
                  </button>
                )}
              </div>
              {reachability !== null && <SettingsCaption>{reachability}</SettingsCaption>}
            </div>
          ) : meshCatalog === null ||
            meshCatalog.computers.some((row) => row.source === 'ssh' && row.id === entry.id) ? (
            <SshComputerRow
              key={entry.id}
              entry={entry}
              machine={machines.find((machine) => machine.machine.id === entry.id)}
              onRemove={setRemoving}
              app={app}
              enrol={admin ? enrolSsh : null}
            />
          ) : null,
        )}
        {meshCatalog?.computers.map((row) =>
          row.source === 'mesh' ? (
            <MeshComputerRowView
              key={row.id}
              row={row}
              nowSeconds={nowSeconds}
              merged={mergedSsh(row.memberId)}
              onRemove={setRemoving}
              app={app}
              admin={memberAdmin(row.memberId, row.name)}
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
            Waiting for this computer&apos;s daemon…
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

      <SettingsGroup
        testId="devices-phones"
        label={
          <span className="settings-label-icon">
            <Icon name="iphone" size={12} /> Phones &amp; tablets
          </span>
        }
      >
        <SettingsToggle
          label="Allow phones on this network"
          checked={pg.allowsLAN}
          onChange={(allowed) => void service.setAllowsLAN(allowed, busy)}
        />
        <SettingsCaption>{allowsLANCaption(pg.allowsLAN, pg.lanRestartPending)}</SettingsCaption>
        {pg.allowsLAN && <SettingsCaption>{FIREWALL_CAPTION}</SettingsCaption>}
        {pg.restartRequired && (
          <div className="settings-row">
            <span className="settings-caption-inline">
              Setup saved. Apply when Point Guard is idle.
            </span>
            <span className="settings-spacer" />
            <button
              type="button"
              className="settings-button"
              disabled={busy}
              onClick={() => void service.restart(busy)}
            >
              Apply and restart
            </button>
          </div>
        )}
        {routes !== null && (
          <SettingsCaption>Phones and tablets reach this PC over {routes}.</SettingsCaption>
        )}
        {catalog.phonesAndTablets.length === 0 && (
          <p className="settings-secondary devices-empty">
            {pg.ready
              ? 'No phones or tablets yet. Choose Add device to pair one on the same Wi-Fi or Tailscale network.'
              : 'Start Point Guard to see and add phones and tablets.'}
          </p>
        )}
        {catalog.phonesAndTablets.map((entry) => {
          const device = pg.devices.find((d) => text(field(d, 'deviceId')) === entry.id);
          return device === undefined ? null : (
            <ControllerRow
              key={entry.id}
              entry={entry}
              device={device}
              service={service}
              machines={machines}
            />
          );
        })}
      </SettingsGroup>

      {showAdd && (
        <AddDeviceSheet
          service={service}
          onDismiss={() => {
            setShowAdd(false);
          }}
        />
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
      {removing !== null && (
        <SidebarConfirmationDialog
          confirmation={sidebarConfirmation.removeMachine(
            removing.snapshot(),
            removing.unsavedFileNames ?? [],
          )}
          onConfirm={() => {
            app.removeMachine(removing);
            setRemoving(null);
          }}
          onCancel={() => {
            setRemoving(null);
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

/**
 * The machines a phone's Home toggles cover beyond this PC: every non-mesh machine whose Home it
 * holds, merged ones included, so a grant can always be turned off. Granting Home on an SSH
 * computer needs its daemon socket, which the Windows SSH relay doesn't expose yet (plan F7).
 */
export function heldHomeMachines(
  machines: readonly Pick<MachineState, 'machine'>[],
  holds: (machineId: string) => boolean,
): { readonly id: string; readonly name: string }[] {
  return machines
    .filter((machine) => machine.machine.kind !== 'mesh' && holds(machine.machine.id))
    .map((machine) => ({ id: machine.machine.id, name: machine.machine.name }));
}

/** A mesh computer (C44): its C30 label, state, route and how it answered. */
function MeshComputerRowView({
  row,
  nowSeconds,
  merged,
  onRemove,
  app,
  admin,
}: {
  row: MeshComputerRow;
  nowSeconds: number;
  /** SSH machines that are this computer (R14): each can still be removed or trusted here. */
  merged: readonly MachineState[];
  onRemove: (machine: MachineState) => void;
  app: AppState;
  /** The admin actions, on an admin computer. */
  admin: ReactNode;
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
        {merged.map((machine) => (
          <button
            key={machine.machine.id}
            type="button"
            className="settings-button settings-button-destructive"
            title={`Remove the SSH entry ${machine.machine.name} (${machine.machine.sshHost})`}
            onClick={() => {
              onRemove(machine);
            }}
          >
            Remove SSH entry…
          </button>
        ))}
      </div>
      {merged.map((machine) => (
        <TrustedSshToggle
          key={machine.machine.id}
          app={app}
          machine={machine}
          label={`Trusted SSH (${machine.machine.name})`}
        />
      ))}
      {admin}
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
            {row.note !== null && <p className="devices-detail">{row.note}</p>}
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

/** The caption under Trusted SSH: what turning it on gives the machine. */
export const TRUSTED_SSH_CAPTION =
  'Reach it by forwarding its daemon over SSH, with full authority (no mesh grants apply).';

/** Enrol…'s progress and outcome, under an SSH machine's row. */
type EnrolState =
  | { kind: 'idle' }
  | { kind: 'enrolling' }
  | { kind: 'enrolled' }
  | { kind: 'failed'; message: string };

/** Trusted SSH (MESH-SSH, D-H5) for one SSH machine: the switch and what it means. */
function TrustedSshToggle({
  app,
  machine,
  label = 'Trusted SSH',
}: {
  app: AppState;
  machine: MachineState;
  label?: string;
}) {
  const [saving, setSaving] = useState(false);
  return (
    <div data-testid={`devices-trusted-${machine.machine.id}`}>
      <SettingsToggle
        label={label}
        checked={machine.machine.trusted === true}
        disabled={saving}
        onChange={(trusted) => {
          setSaving(true);
          void app.setMachineTrusted(machine, trusted).finally(() => {
            setSaving(false);
          });
        }}
      />
      <SettingsCaption>{TRUSTED_SSH_CAPTION}</SettingsCaption>
    </div>
  );
}

function SshComputerRow({
  entry,
  machine,
  onRemove,
  app,
  enrol,
}: {
  entry: DeviceEntry;
  machine: MachineState | undefined;
  onRemove: (machine: MachineState) => void;
  app: AppState;
  /** Enrol… into the mesh; null when this computer is not a mesh admin. Resolves to the error, or null. */
  enrol: ((machine: MachineState) => Promise<string | null>) | null;
}) {
  const [enrolState, setEnrolState] = useState<EnrolState>({ kind: 'idle' });
  if (machine === undefined) return null;
  const name = machine.machine.name;
  return (
    <div className="devices-row" data-testid={`devices-computer-${entry.id}`}>
      <div className="settings-row devices-row-top">
        <DeviceRowLabel entry={entry} caption={machineDeviceStatus(machine.snapshot().state)} />
        <span className="settings-spacer" />
        {enrol !== null && (
          <button
            type="button"
            className="settings-button"
            data-testid={`devices-enrol-${entry.id}`}
            disabled={enrolState.kind === 'enrolling'}
            title={`Sign ${name} into the mesh over SSH`}
            onClick={() => {
              setEnrolState({ kind: 'enrolling' });
              void enrol(machine).then(
                (error) => {
                  setEnrolState(
                    error === null ? { kind: 'enrolled' } : { kind: 'failed', message: error },
                  );
                },
                (error: unknown) => {
                  setEnrolState({
                    kind: 'failed',
                    message: error instanceof Error ? error.message : String(error),
                  });
                },
              );
            }}
          >
            {enrolState.kind === 'enrolling' ? 'Enrolling…' : 'Enrol…'}
          </button>
        )}
        <button
          type="button"
          className="settings-button settings-button-destructive"
          onClick={() => {
            onRemove(machine);
          }}
        >
          Remove…
        </button>
      </div>
      {enrolState.kind === 'enrolling' && (
        <p className="settings-caption" data-testid={`devices-enrol-progress-${entry.id}`}>
          Enrolling {name} into the mesh over SSH…
        </p>
      )}
      {enrolState.kind === 'enrolled' && (
        <p className="settings-caption" data-testid={`devices-enrol-done-${entry.id}`}>
          {name} joined the mesh.
        </p>
      )}
      {enrolState.kind === 'failed' && (
        <p className="settings-error" role="alert" data-testid={`devices-enrol-error-${entry.id}`}>
          {enrolState.message}
        </p>
      )}
      <TrustedSshToggle app={app} machine={machine} />
    </div>
  );
}

function ControllerRow({
  entry,
  device,
  service,
  machines,
}: {
  entry: DeviceEntry;
  device: JsonValue;
  service: PointGuardServiceState;
  machines: readonly MachineState[];
}) {
  const id = entry.id;
  const updating = useStore(service.store, (state) => state.deviceUpdates.has(id));
  const manages = field(device, 'workspaceManagement') === true;
  const level = phoneAccessLevel(text(field(device, 'terminals')) ?? 'off', manages);
  return (
    <div className="devices-row" data-testid={`devices-controller-${id}`}>
      <div className="settings-row devices-row-top">
        <DeviceRowLabel entry={entry} />
        <span className="settings-spacer" />
        <select
          className="settings-select"
          aria-label={`Access for ${entry.name}`}
          value={level}
          disabled={updating}
          onChange={(event) => {
            const next = PHONE_ACCESS_LEVELS.find((candidate) => candidate === event.target.value);
            if (next !== undefined) void service.setAccess(id, next);
          }}
        >
          {PHONE_ACCESS_LEVELS.map((candidate) => (
            <option key={candidate} value={candidate}>
              {levelTitle(candidate)}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="settings-button settings-button-destructive"
          disabled={updating}
          onClick={() => void service.revokeDevice(id)}
        >
          Revoke
        </button>
      </div>
      <SettingsCaption>
        {phoneAccessSummary(levelTerminals(level), levelWorkspaceManagement(level))}
      </SettingsCaption>
      <HomeToggle
        service={service}
        device={device}
        deviceId={id}
        machineId="local"
        name="this PC"
        disabled={updating}
      />
      {heldHomeMachines(machines, (machineId) => holdsHome(device, machineId)).map((machine) => (
        <HomeToggle
          key={machine.id}
          service={service}
          device={device}
          deviceId={id}
          machineId={machine.id}
          name={machine.name}
          disabled={updating}
        />
      ))}
    </div>
  );
}

/** Whether a paired device holds Home access on `machineId`. */
function holdsHome(device: JsonValue, machineId: string): boolean {
  return text(field(field(device, 'machineHomes'), machineId)) !== null;
}

function HomeToggle({
  service,
  device,
  deviceId,
  machineId,
  name,
  disabled,
}: {
  service: PointGuardServiceState;
  device: JsonValue;
  deviceId: string;
  machineId: string;
  name: string;
  disabled: boolean;
}) {
  return (
    <SettingsToggle
      label={`Home on ${name}`}
      checked={holdsHome(device, machineId)}
      disabled={disabled}
      onChange={(enabled) => void service.setHomeAccess(deviceId, machineId, enabled)}
    />
  );
}
