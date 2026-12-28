// The detail pane of Settings › Machines & devices (V5): a header with a status and at most two
// common actions, a ⋯ menu for the rest, then cards. One pane each for another machine, a phone or
// tablet, and this PC. What each action does is the page's (`MachinesView.tsx`).
import { useCallback, useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import type { MeshComputerRow, MeshDeviceRow } from '../../model/meshDeviceCatalog.ts';
import { meshDay, meshAgo } from '../../model/meshDeviceText.ts';
import {
  type DeviceSession,
  deviceAccessWarning,
  deviceJoinText,
  localTime,
  sessionLines,
} from '../../model/meshDeviceJoin.ts';
import { MESH_ADMIN_TEXTS, type MeshPreset } from '../../model/meshGrants.ts';
import {
  adminEntry,
  adminLine,
  foundingNames,
  otherAdminNames,
  roleLine,
} from '../../model/meshAdmins.ts';
import { type MeshRoster, refusalMessage, rosterName } from '../../model/meshMachines.ts';
import { UPDATE_WORDS, updateLine } from '../../model/machineUpdate.ts';
import {
  type DeviceAccess,
  EVERY_DEVICE,
  EVERY_MACHINE,
  PAGE_WORDS,
  PRESETS,
  PRESET_NAMES,
  type StatusTone,
  adminsNote,
  capabilities,
  deviceAccess,
  dialledAddresses,
  isOlderVersion,
  updateNotAllowed,
  machineHelp,
  machineStatus,
  letInByAgents,
  pageWords,
  policyLine,
  reachableAddresses,
} from '../../model/machinesPage.ts';
import type { MachineUpdates } from '../../services/machineUpdates.ts';
import type { MachineState } from '../../state/appState.ts';
import type { SfSymbolName } from '../../theme/icons.ts';
import { Icon } from '../../theme/Icon.tsx';
import { ConfirmMembersCard, type SaysWhose } from './ConfirmMembers.tsx';
import { WhoseAgentsCard } from './WhoseAgents.tsx';
import { Card, CopyButton, Disclosure, Fact } from './settingsParts.tsx';

// MARK: - Header and menu

/** One item of the ⋯ menu. */
export interface DetailAction {
  readonly title: string;
  readonly run: () => void;
  /** Drawn in red, under a separator. */
  readonly destructive?: boolean;
}

/** The ⋯ button and its menu: arrows move, Escape and a click elsewhere close it. */
function MoreMenu({ actions, name }: { actions: readonly DetailAction[]; name: string }) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const focusFirst = useCallback((menu: HTMLUListElement | null) => {
    menu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
  }, []);
  if (actions.length === 0) return null;
  const close = () => {
    setOpen(false);
    button.current?.focus();
  };
  return (
    <div
      className="machines-more"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
      onKeyDown={(event) => {
        if (!open) return;
        const items = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]')];
        const index = items.findIndex((item) => item === document.activeElement);
        if (event.key === 'Escape') close();
        else if (event.key === 'ArrowDown') items[(index + 1) % items.length]?.focus();
        else if (event.key === 'ArrowUp') items[(index - 1 + items.length) % items.length]?.focus();
        else return;
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <button
        ref={button}
        type="button"
        className="settings-button"
        aria-label={`More actions for ${name}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => {
          setOpen(!open);
        }}
      >
        <Icon name="ellipsis" size={14} />
      </button>
      {open && (
        <ul className="menu-dropdown" role="menu" aria-label={`${name} actions`} ref={focusFirst}>
          {actions.flatMap((action) => [
            ...(action.destructive === true
              ? [<li key={`${action.title}-line`} role="separator" />]
              : []),
            <li key={action.title} role="none">
              <button
                type="button"
                role="menuitem"
                className={action.destructive === true ? 'settings-button-destructive' : undefined}
                onClick={() => {
                  close();
                  action.run();
                }}
              >
                {action.title}
              </button>
            </li>,
          ])}
        </ul>
      )}
    </div>
  );
}

/** That an agent of this PC let `member` in, while nobody was asked (HAND-5.12). */
function LetInNotices({ roster, member }: { roster: MeshRoster; member: string }) {
  return letInByAgents(roster, member).map((sentence) => (
    <div key={sentence} className="machines-notice" role="note" data-testid="machines-let-in">
      <p>
        <strong>{PAGE_WORDS.letInShort}.</strong> {sentence}
      </p>
    </div>
  ));
}

function DetailHeader({
  icon,
  name,
  pill,
  tone,
  description,
  buttons = [],
  menu,
}: {
  icon: SfSymbolName;
  name: string;
  pill: string | null;
  tone: StatusTone;
  description: string;
  /** At most two. */
  buttons?: readonly DetailAction[];
  menu: readonly DetailAction[];
}) {
  return (
    <header className="machines-detail-header">
      <span className="machines-detail-icon">
        <Icon name={icon} size={26} />
      </span>
      <div className="machines-detail-title">
        <h2>
          <span className="machines-detail-name">{name}</span>
          {pill !== null && (
            <span className="machines-pill" data-tone={tone}>
              {pill}
            </span>
          )}
        </h2>
        {description !== '' && <p>{description}</p>}
      </div>
      <div className="machines-detail-actions">
        {buttons.map((action) => (
          <button key={action.title} type="button" className="settings-button" onClick={action.run}>
            {action.title}
          </button>
        ))}
        <MoreMenu actions={menu} name={name} />
      </div>
    </header>
  );
}

function certificateLine(notAfter: number, nowSeconds: number): string {
  const day = meshDay(notAfter);
  return notAfter < nowSeconds ? `Expired ${day}` : `Valid until ${day}`;
}

/** The rows every member's About card has. */
function MemberFacts({
  memberId,
  certNotAfter,
  idLabel,
  nowSeconds,
}: {
  memberId: string | null;
  certNotAfter: number | null;
  idLabel: string;
  nowSeconds: number;
}) {
  return (
    <>
      {certNotAfter !== null && (
        <Fact label="Certificate">{certificateLine(certNotAfter, nowSeconds)}</Fact>
      )}
      {memberId !== null && (
        <Fact label={idLabel} mono action={<CopyButton text={memberId} />}>
          {memberId}
        </Fact>
      )}
    </>
  );
}

// MARK: - Another machine

/** What the page lets the person do to a machine; an absent one isn't allowed or doesn't apply. */
export interface MachineActions {
  readonly rename?: (() => void) | undefined;
  readonly restart?: (() => void) | undefined;
  readonly update?: (() => void) | undefined;
  readonly wake?: (() => void) | undefined;
  readonly remove?: (() => void) | undefined;
  readonly makeAdmin?: (() => void) | undefined;
  readonly stopAdmin?: (() => void) | undefined;
  readonly showLog: (machine: MachineState) => void;
}

/** Whether the machine is an admin and who made it one, with the one change that applies. */
function RoleFact({
  roster,
  member,
  note,
  onMake,
  onStop,
}: {
  roster: MeshRoster;
  member: string;
  note?: string | undefined;
  onMake?: (() => void) | undefined;
  onStop?: (() => void) | undefined;
}) {
  const run = onMake ?? onStop;
  return (
    <Fact
      label={PAGE_WORDS.role}
      note={note}
      action={
        run === undefined ? undefined : (
          <button type="button" className="settings-button" onClick={run}>
            {onMake !== undefined
              ? PAGE_WORDS.adminMake
              : member === roster.thisMember
                ? PAGE_WORDS.adminStop
                : PAGE_WORDS.adminRemove}
          </button>
        )
      }
    >
      {roleLine(roster, member)}
    </Fact>
  );
}

function present(items: readonly (DetailAction | false | undefined)[]): readonly DetailAction[] {
  return items.filter((item): item is DetailAction => item !== false && item !== undefined);
}

function item(
  title: string,
  run: (() => void) | undefined,
  destructive = false,
): DetailAction | undefined {
  return run === undefined ? undefined : { title, run, destructive };
}

export function MachineDetail({
  row,
  whose,
  machine,
  roster,
  version,
  nowSeconds,
  updates,
  mayUpdate,
  actions,
}: {
  row: MeshComputerRow;
  /** The person says who may answer for them here. */
  whose: SaysWhose;
  /** The app's connection to it, once the machines list has it. */
  machine: MachineState | undefined;
  roster: MeshRoster;
  /** This PC's PurePoint version, which an older machine can update to. */
  version: string;
  nowSeconds: number;
  updates: MachineUpdates;
  /** Whether this PC may update it; null while that isn't known. */
  mayUpdate: boolean | null;
  actions: MachineActions;
}) {
  const known = useStore(updates.store, (current) => current.known.get(row.id));
  const update = updateLine(known, row.name, row.daemonVersion, nowSeconds, (refusal) =>
    refusalMessage(refusal, row.name, roster),
  );
  // Whoever may update it sees how its last update went, also one asked for elsewhere.
  const readsUpdate = actions.update !== undefined && row.state === 'ok';
  useEffect(() => {
    if (readsUpdate) void updates.refresh(row.id);
  }, [updates, row.id, readsUpdate]);
  const askUpdate = update?.busy === true ? undefined : actions.update;
  const connection = machine?.snapshot();
  const disconnected = connection?.state.kind === 'disconnected';
  // That it needs an update is said once here, by the notice.
  const { missesChanges, ...unmarked } = row;
  const status = machineStatus(unmarked, disconnected);
  const help = machineHelp(row);
  const addresses = dialledAddresses(row);
  // Only a machine that doesn't answer may be asleep; one that refuses is awake.
  const unreachable = row.state === 'unreachable' || row.state === 'timeout';
  const older = isOlderVersion(row.daemonVersion, version) || row.needsUpdate === true;
  const notAllowed = row.offline
    ? null
    : updateNotAllowed(row.name, row.daemonVersion, version, mayUpdate);
  const makers = foundingNames(roster);
  const hidden = connection?.hiddenProjectCount ?? 0;
  const connect =
    machine === undefined
      ? undefined
      : () => {
          machine.connect();
        };
  const unbound = roster.unboundSockets.find((socket) => socket.memberId === row.memberId);
  const hubName = rosterName(roster, roster.hub?.memberId) ?? 'the hub';
  const description = [
    row.daemonVersion === null ? null : `PurePoint ${row.daemonVersion}`,
    older && row.needsUpdate !== true ? 'update available' : null,
    row.admin ? 'admin' : null,
    row.offline && row.lastSeen !== null ? `last seen ${meshAgo(row.lastSeen, nowSeconds)}` : null,
  ]
    .filter((part) => part !== null)
    .join(' · ');
  const buttons = disconnected
    ? present([item('Connect', connect)])
    : row.offline
      ? present([
          item('Try Again', connect),
          unreachable && item(MESH_ADMIN_TEXTS.wake, actions.wake),
        ])
      : present([older && item(MESH_ADMIN_TEXTS.update, askUpdate)]);
  return (
    <div data-testid={`machines-detail-${row.id}`}>
      <DetailHeader
        icon="desktopcomputer"
        name={row.name}
        pill={status.label}
        tone={status.tone}
        description={description}
        buttons={buttons}
        menu={present([
          item(MESH_ADMIN_TEXTS.rename, actions.rename),
          !row.offline && item(MESH_ADMIN_TEXTS.restart, actions.restart),
          !row.offline && item(MESH_ADMIN_TEXTS.update, askUpdate),
          unreachable && item(MESH_ADMIN_TEXTS.wake, actions.wake),
          hidden > 0 &&
            item(`Show Hidden Projects (${String(hidden)})`, () => {
              machine?.showHiddenProjects();
            }),
          machine !== undefined &&
            item('Connection Log…', () => {
              actions.showLog(machine);
            }),
          !disconnected &&
            machine !== undefined &&
            item('Disconnect', () => {
              // Its checkouts and their tabs stay, greyed, so it doesn't ask.
              machine.disconnect({ remember: true });
            }),
          item(MESH_ADMIN_TEXTS.remove, actions.remove, true),
        ])}
      />
      <div className="machines-cards">
        <LetInNotices roster={roster} member={row.id} />
        <ConfirmMembersCard roster={roster} only={row.id} whose={whose} />
        {update !== null && (
          <div
            className="machines-notice"
            role={update.tryAgain ? 'alert' : 'status'}
            data-tone={update.tryAgain ? undefined : 'ok'}
            data-testid="machines-update"
          >
            <p>{update.line}</p>
            {update.tryAgain && askUpdate !== undefined && (
              <button type="button" className="settings-button" onClick={askUpdate}>
                {UPDATE_WORDS.again}
              </button>
            )}
          </div>
        )}
        {connection?.actionError != null && (
          <div className="machines-notice" role="alert" data-testid="machines-action-error">
            <p>{connection.actionError}</p>
            <button
              type="button"
              className="settings-button"
              onClick={() => {
                machine?.dismissError();
              }}
            >
              Dismiss
            </button>
          </div>
        )}
        <Card title="Connection" testId="machines-connection">
          {disconnected && (
            <Fact label="Status">You disconnected it. Its agents keep running.</Fact>
          )}
          {!disconnected && row.checking && <Fact label="Status">Checking…</Fact>}
          {!disconnected && help !== null && (
            <div className="machines-help" data-tone={status.tone}>
              <b>{help.title}</b> {help.text}
              {help.steps.length > 0 && (
                <ol>
                  {help.steps.map((step) => (
                    <li key={step}>{step}</li>
                  ))}
                </ol>
              )}
            </div>
          )}
          {row.needsUpdate === true && (
            <div
              className="machines-help"
              data-tone={missesChanges === true ? 'warn' : undefined}
              data-testid="machines-needs-update"
            >
              {missesChanges === true
                ? pageWords(PAGE_WORDS.machineNeedsUpdate, { name: row.name })
                : PAGE_WORDS.machineNeedsUpdateFirst}
            </div>
          )}
          {notAllowed !== null && (
            <div className="machines-help" data-testid="machines-update-not-allowed">
              {notAllowed}
            </div>
          )}
          {!disconnected && row.state === 'ok' && (
            <Fact label="Route" note={row.address ?? undefined}>
              {[
                row.route === 'hub' ? `Through ${hubName}` : 'Direct',
                row.rttMs === null ? null : `${String(row.rttMs)} ms`,
              ]
                .filter((part) => part !== null)
                .join(', ')}
            </Fact>
          )}
          {unbound !== undefined && (
            <Fact label="This PC">{`Can't open its connection here: ${unbound.error}`}</Fact>
          )}
          {addresses.length > 0 && (
            <Disclosure
              testId="machines-tried"
              title={
                row.state === 'ok'
                  ? 'Connection details'
                  : `What PurePoint tried (${String(addresses.length)} ${addresses.length === 1 ? 'address' : 'addresses'})`
              }
            >
              <ul className="machines-tried">
                {addresses.map((dialled, index) => (
                  <li key={index} data-ok={dialled.ok}>
                    <Icon name={dialled.ok ? 'checkmark' : 'xmark'} size={12} />
                    <span className="settings-mono">{dialled.address}</span>
                    <span>{dialled.result}</span>
                  </li>
                ))}
              </ul>
            </Disclosure>
          )}
        </Card>
        <Card title="What this machine can do" testId="machines-member">
          <p className="machines-text">{pageWords(PAGE_WORDS.machineCanDo, { name: row.name })}</p>
          <RoleFact
            roster={roster}
            member={row.id}
            note={
              row.admin || actions.makeAdmin !== undefined || makers === ''
                ? undefined
                : pageWords(PAGE_WORDS.adminOnly, { admins: makers })
            }
            onMake={actions.makeAdmin}
            onStop={actions.stopAdmin}
          />
        </Card>
        <Card title="About">
          <MemberFacts
            memberId={row.memberId}
            certNotAfter={row.certNotAfter}
            idLabel={PAGE_WORDS.memberId}
            nowSeconds={nowSeconds}
          />
          {row.policyVersion !== null && (
            <Fact label="Mesh policy">{policyLine(row.policyVersion, roster.policyVersion)}</Fact>
          )}
        </Card>
      </div>
    </div>
  );
}

// MARK: - A phone or tablet

export function DeviceDetail({
  row,
  whose,
  access,
  roster,
  sessions,
  nowSeconds,
  admin,
  busy,
  onPreset,
  onCustomize,
  onTargets,
  onRename,
  onRemove,
}: {
  row: MeshDeviceRow;
  /** The person says who may answer for them here. */
  whose: SaysWhose;
  access: DeviceAccess;
  roster: MeshRoster;
  /** This PC's device sessions. */
  sessions: readonly DeviceSession[];
  nowSeconds: number;
  admin: boolean;
  /** An access change is being signed. */
  busy: boolean;
  onPreset: (preset: MeshPreset) => void;
  onCustomize: () => void;
  onTargets: () => void;
  onRename: () => void;
  onRemove: () => void;
}) {
  const everyDevice = roster.grants.some(
    (grant) =>
      grant.from === EVERY_DEVICE && (grant.expires_at == null || grant.expires_at > nowSeconds),
  );
  const connected = row.memberId === null ? [] : sessionLines(sessions, row.memberId);
  const machines = access.targets.includes(EVERY_MACHINE)
    ? 'Every machine'
    : access.targets.map((id) => rosterName(roster, id) ?? id).join(', ');
  return (
    <div data-testid={`machines-detail-${row.id}`}>
      <DetailHeader
        icon="iphone"
        name={row.name}
        pill={connected.length > 0 ? 'Active now' : null}
        tone="ok"
        description="Phone or tablet"
        menu={
          admin
            ? present([
                item(MESH_ADMIN_TEXTS.rename, onRename),
                item(MESH_ADMIN_TEXTS.remove, onRemove, true),
              ])
            : []
        }
      />
      <div className="machines-cards">
        <LetInNotices roster={roster} member={row.id} />
        <ConfirmMembersCard roster={roster} only={row.id} whose={whose} />
        <Card
          title={PAGE_WORDS.deviceAccessTitle}
          testId="machines-access"
          action={
            admin ? (
              <button type="button" className="machines-card-link" onClick={onCustomize}>
                Customize…
              </button>
            ) : undefined
          }
        >
          <div className="machines-access">
            <div className="settings-segmented" role="radiogroup" aria-label="Access">
              {PRESETS.map((preset) => (
                <button
                  key={preset}
                  type="button"
                  role="radio"
                  aria-checked={access.level === preset}
                  disabled={!admin || busy}
                  onClick={() => {
                    if (access.level !== preset) onPreset(preset);
                  }}
                >
                  {PRESET_NAMES[preset]}
                </button>
              ))}
            </div>
            {access.level === 'custom' && (
              <p className="machines-text-inline">{PAGE_WORDS.customText}</p>
            )}
            {everyDevice && (
              <p className="machines-text-inline">
                Part of this is given to every phone and tablet, and stays whatever you choose here.
              </p>
            )}
            <ul className="machines-capabilities">
              {capabilities(access.ops).map((capability) => (
                <li key={capability.text} data-allowed={capability.allowed}>
                  <Icon name={capability.allowed ? 'checkmark' : 'xmark'} size={12} />
                  <span>{capability.text}</span>
                  {!capability.allowed && <span className="machines-hidden">(not allowed)</span>}
                </li>
              ))}
            </ul>
            {!admin && <p className="machines-text-inline">{MESH_ADMIN_TEXTS.notAdmin}</p>}
          </div>
          {access.level !== 'none' && (
            <Fact
              label="Which machines"
              action={
                admin ? (
                  <button
                    type="button"
                    className="settings-button"
                    disabled={busy}
                    onClick={onTargets}
                  >
                    Change…
                  </button>
                ) : undefined
              }
            >
              {machines}
            </Fact>
          )}
        </Card>
        {connected.length > 0 && (
          <Card title="Connection" testId="machines-sessions">
            {connected.map((line) => (
              <p key={line.session} className="machines-text">
                {deviceJoinText(line.text, { time: localTime(line.since) })}
              </p>
            ))}
          </Card>
        )}
        <Card title="About">
          <MemberFacts
            memberId={row.memberId}
            certNotAfter={row.certNotAfter}
            idLabel="Device ID"
            nowSeconds={nowSeconds}
          />
        </Card>
      </div>
    </div>
  );
}

// MARK: - This PC

export function ThisPcDetail({
  row,
  whose,
  roster,
  version,
  nowSeconds,
  admin,
  onRename,
  onHub,
  onRecover,
  onStopAdmin,
  onLeave,
}: {
  row: MeshComputerRow;
  /** The person says who may answer for them here. */
  whose: SaysWhose;
  roster: MeshRoster;
  version: string;
  nowSeconds: number;
  admin: boolean;
  onRename: () => void;
  /** Make this PC the hub, or turn the hub off. */
  onHub: (on: boolean) => void;
  /** Use the recovery key, which makes this PC an admin that can make others. */
  onRecover: () => void;
  /** Give up being an admin another one added. */
  onStopAdmin: () => void;
  onLeave: () => void;
}) {
  const { hub } = roster;
  const addresses = reachableAddresses(roster.listening);
  const phones = deviceAccessWarning(roster.devices);
  const hubName = rosterName(roster, hub?.memberId) ?? 'another machine';
  const known = new Set(roster.members.map((member) => member.id));
  const strays = roster.unboundSockets.filter((socket) => !known.has(socket.memberId));
  const role =
    hub === null
      ? null
      : hub.isHub
        ? 'the hub: other machines and phones meet here'
        : `hub: ${hubName}${hub.linked ? '' : ' (not connected)'}`;
  const makers = foundingNames(roster);
  const added = adminEntry(roster, roster.thisMember)?.founding === false;
  const rename: DetailAction = { title: MESH_ADMIN_TEXTS.rename, run: onRename };
  return (
    <div data-testid="machines-this-pc">
      <DetailHeader
        icon="desktopcomputer"
        name={row.name}
        pill="This PC"
        tone="ok"
        description={[`PurePoint ${version}`, role].filter((part) => part !== null).join(' · ')}
        buttons={admin ? [rename] : []}
        menu={[]}
      />
      <div className="machines-cards">
        <LetInNotices roster={roster} member={row.id} />
        <ConfirmMembersCard roster={roster} whose={whose} />
        <WhoseAgentsCard />
        <Card title="Reachable at" testId="machines-reachable">
          {addresses.length === 0 && (
            <p className="machines-text">
              {pageWords(PAGE_WORDS.reachableNone)}
              {hub !== null && !hub.isHub && ` ${PAGE_WORDS.reachableHub}`}
            </p>
          )}
          {addresses.map(({ network, address }) => (
            <Fact key={address} label={network} mono>
              {address}
            </Fact>
          ))}
          {phones !== null && (
            <p className="machines-text settings-error" role="alert">
              {phones}
            </p>
          )}
          {strays.map((socket) => (
            <p key={socket.memberId} className="machines-text settings-error" role="alert">
              {`Can't open the connection for ${socket.memberId}: ${socket.error}`}
            </p>
          ))}
          <Disclosure title="Hub settings" testId="machines-hub">
            <Fact
              label="Hub"
              note={PAGE_WORDS.hubText}
              action={
                admin ? (
                  <button
                    type="button"
                    className="settings-button"
                    onClick={() => {
                      onHub(hub?.isHub !== true);
                    }}
                  >
                    {hub?.isHub === true ? PAGE_WORDS.hubStopOpen : PAGE_WORDS.hubMakeOpen}
                  </button>
                ) : undefined
              }
            >
              {hub === null
                ? 'None'
                : hub.isHub
                  ? 'This PC'
                  : `${hubName} · ${pageWords(hub.linked ? PAGE_WORDS.hubLinked : PAGE_WORDS.hubNotLinked)}`}
            </Fact>
          </Disclosure>
        </Card>
        <Card title="Your mesh" testId="machines-mesh">
          <Fact label="Name">{roster.meshName}</Fact>
          <Fact
            label="Admins"
            note={adminsNote(admin, deviceAccess(roster.grants, roster.thisMember, nowSeconds))}
          >
            {roster.admins.length === 0 ? 'None' : adminLine(roster)}
          </Fact>
          <RoleFact
            roster={roster}
            member={roster.thisMember}
            note={
              admin
                ? roster.rootKey
                  ? undefined
                  : pageWords(PAGE_WORDS.adminWaiting, { admins: otherAdminNames(roster) })
                : makers === ''
                  ? undefined
                  : pageWords(PAGE_WORDS.adminHow, { admins: makers })
            }
            onStop={added ? onStopAdmin : undefined}
          />
          <Fact
            label="Recovery key"
            note={PAGE_WORDS.recoveryKeyNote}
            action={
              roster.founding ? undefined : (
                <button type="button" className="settings-button" onClick={onRecover}>
                  {PAGE_WORDS.recoverOpen}
                </button>
              )
            }
          >
            {PAGE_WORDS.recoveryKeyText}
          </Fact>
          <Fact
            label="Leave mesh"
            action={
              <button
                type="button"
                className="settings-button settings-button-destructive"
                onClick={onLeave}
              >
                Leave…
              </button>
            }
          >
            {pageWords(PAGE_WORDS.leaveNote)}
          </Fact>
        </Card>
        <Card title="About">
          <MemberFacts
            memberId={row.memberId}
            certNotAfter={row.certNotAfter}
            idLabel={PAGE_WORDS.memberId}
            nowSeconds={nowSeconds}
          />
          <Fact label="Mesh policy">{`Version ${String(roster.policyVersion)}`}</Fact>
        </Card>
      </div>
    </div>
  );
}
