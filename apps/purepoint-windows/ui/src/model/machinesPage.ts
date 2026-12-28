// What Settings › Machines & devices says (V5): one line and a status per machine, phone and
// tablet, what a device may do in plain words, and the requests its access card sends. Pure, so it
// is tested without a view. Machines are full members with no presets (V5.1); only phones and
// tablets have an access level.

import type { Grant, Request } from '../protocol';
import type { MeshComputerRow, MeshRosterMember } from './meshDeviceCatalog.ts';
import {
  meshAgo,
  meshDay,
  meshRowProblem,
  meshRowState,
  skipReasonWords,
} from './meshDeviceText.ts';
import {
  MESH_PRESETS,
  type MeshPolicyGrant,
  type MeshPreset,
  grantOps,
  holdsOps,
  meshAllowed,
  meshMemberGrants,
  sameOps,
} from './meshGrants.ts';
import { type MeshRoster, unconfirmedMembers } from './meshMachines.ts';

// MARK: - Machines

/** The status dot and pill: working, needs attention, failed, or simply not connected. */
export type StatusTone = 'ok' | 'warn' | 'error' | 'off';

export interface MachineStatus {
  readonly label: string;
  readonly tone: StatusTone;
}

/** A machine's status in a word or two; `disconnected` when the person disconnected it here. */
export function machineStatus(row: MeshComputerRow, disconnected: boolean): MachineStatus {
  if (disconnected) return { label: 'Disconnected', tone: 'off' };
  switch (row.state) {
    case null:
      return { label: 'Checking…', tone: 'off' };
    case 'self':
      return { label: 'This PC', tone: 'ok' };
    case 'ok':
      return row.missesChanges === true
        ? { label: 'Needs an update', tone: 'warn' }
        : { label: 'Connected', tone: 'ok' };
    case 'unreachable':
    case 'timeout':
      return { label: "Can't reach", tone: 'error' };
    case 'not_listed':
      return { label: 'Getting ready', tone: 'warn' };
    case 'not_granted':
      return { label: 'Not allowed', tone: 'warn' };
    case 'version':
      return { label: 'Needs an update', tone: 'warn' };
    case 'identity':
      return { label: 'Wrong identity', tone: 'error' };
    case 'expired':
      return { label: 'Certificate expired', tone: 'error' };
    case 'revoked':
      return { label: 'Removed', tone: 'off' };
    case 'error':
      return { label: 'Problem', tone: 'error' };
  }
}

/** The list's line under a machine's name: "Connected · 10 ms", "Can't reach · last seen 5 h ago". */
export function machineLine(
  row: MeshComputerRow,
  disconnected: boolean,
  nowSeconds: number,
): string {
  const { label } = machineStatus(row, disconnected);
  if (disconnected) return label;
  if (row.state === 'ok') {
    if (row.route === 'hub') return `${label} · through the hub`;
    return row.rttMs === null ? label : `${label} · ${String(row.rttMs)} ms`;
  }
  return row.offline && row.lastSeen !== null
    ? `${label} · last seen ${meshAgo(row.lastSeen, nowSeconds)}`
    : label;
}

/** Why a machine isn't working and what to do about it. */
export interface MachineHelp {
  readonly title: string;
  readonly text: string;
  readonly steps: readonly string[];
}

/** What to say of a state the daemon gave no error for. */
const HELP_WITHOUT_ERROR: Readonly<Record<string, string>> = {
  version: 'It needs a newer PurePoint to work with this PC.',
  identity: 'Another machine may have its address now. PurePoint keeps looking for it.',
  not_granted: "The mesh doesn't let this PC use it. Ask an admin.",
  not_listed: 'It will answer once it gets the mesh policy that added this PC.',
};

/** Null while the machine works or hasn't been checked yet. */
export function machineHelp(row: MeshComputerRow): MachineHelp | null {
  if (row.state === null || row.state === 'ok' || row.state === 'self') return null;
  if (row.state === 'unreachable' || row.state === 'timeout') {
    return {
      title: `PurePoint couldn't reach ${row.name}.`,
      text: "It's most likely asleep or off.",
      steps: [
        'Wake it, or open PurePoint on it.',
        "If it's on, check that it's connected to Tailscale or your network.",
      ],
    };
  }
  return {
    title: `${meshRowState(row) ?? 'Something went wrong'}.`,
    text: meshRowProblem(row) ?? HELP_WITHOUT_ERROR[row.state] ?? "PurePoint can't use it for now.",
    steps: refusedSteps(row),
  };
}

/** What to do about a machine that answered and refused. */
function refusedSteps(row: MeshComputerRow): string[] {
  switch (row.state) {
    // The two share no protocol, so an update can't be asked for from here.
    case 'version':
      return [PAGE_WORDS.needsUpdate];
    case 'identity':
      return [pageWords(PAGE_WORDS.identityStep, { name: row.name })];
    case 'expired':
      return [PAGE_WORDS.expiredDateStep, PAGE_WORDS.expiredAddStep];
    case 'revoked':
      return [PAGE_WORDS.revokedStep];
    default:
      return [];
  }
}

/** One address PurePoint dialled, and how it went. */
export interface DialledAddress {
  readonly address: string;
  readonly result: string;
  readonly ok: boolean;
}

/** The address in use first, then each one that was skipped and why. */
export function dialledAddresses(row: MeshComputerRow): DialledAddress[] {
  const used: DialledAddress[] =
    row.state === 'ok' && row.address !== null
      ? [
          {
            address: row.address,
            result: row.rttMs === null ? 'direct' : `direct · ${String(row.rttMs)} ms`,
            ok: true,
          },
        ]
      : [];
  return [
    ...used,
    ...row.tried.map((tried) => ({
      address: tried.candidate,
      result: `${tried.route === 'hub' ? 'through the hub · ' : ''}${skipReasonWords(tried.skipped)}`,
      ok: false,
    })),
  ];
}

/** Whether `version` is an older release than `mine`; false when either can't be read. */
export function isOlderVersion(version: string | null, mine: string): boolean {
  const parse = (text: string) => /^v?(\d+)\.(\d+)\.(\d+)/.exec(text)?.slice(1).map(Number);
  const theirs = version === null ? undefined : parse(version);
  const ours = parse(mine);
  if (theirs === undefined || ours === undefined) return false;
  for (let i = 0; i < 3; i += 1) {
    const difference = (theirs[i] ?? 0) - (ours[i] ?? 0);
    if (difference !== 0) return difference < 0;
  }
  return false;
}

/**
 * Why Update… is missing for `name`, which runs `version`; null unless that is older than `mine` and
 * this PC isn't `allowed` to update it (null: not known).
 */
export function updateNotAllowed(
  name: string,
  version: string | null,
  mine: string,
  allowed: boolean | null,
): string | null {
  return allowed === false && isOlderVersion(version, mine)
    ? pageWords(PAGE_WORDS.updateNotAllowed, { name })
    : null;
}

/** "Version 8 · up to date", against the policy version this PC holds. */
export function policyLine(version: number, mine: number): string {
  const text = `Version ${String(version)}`;
  if (version === mine) return `${text} · up to date`;
  return version < mine
    ? `${text} · version ${String(mine)} is on its way`
    : pageWords(PAGE_WORDS.policyNewer, { version: String(version) });
}

/** An address this PC listens on, and which network it is on. */
export interface ReachableAddress {
  readonly network: string;
  readonly address: string;
}

function networkOf(address: string): string {
  const host = address
    .replace(/:\d+$/, '')
    .replace(/^\[|\]$/g, '')
    .toLowerCase();
  if (host === '0.0.0.0' || host === '::') return 'Every network';
  if (host.startsWith('fd7a:115c:a1e0:')) return 'Tailscale';
  if (host === '::1' || host.startsWith('127.')) return 'This machine only';
  if (/^(fe[89ab]|f[cd])/.test(host)) return 'Local network';
  const [a = NaN, b = NaN] = host.split('.').map(Number);
  if (a === 100 && b >= 64 && b < 128) return 'Tailscale';
  if (a === 10 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b < 32)) {
    return 'Local network';
  }
  return a === 169 && b === 254 ? 'Local network' : 'Address';
}

export function reachableAddresses(listening: readonly string[]): ReachableAddress[] {
  return listening.map((address) => ({ network: networkOf(address), address }));
}

/** The page's subtitle: "4 machines · 1 phone or tablet". */
export function countLine(machines: number, devices: number): string {
  const parts = [`${String(machines)} ${machines === 1 ? 'machine' : 'machines'}`];
  if (devices > 0) {
    parts.push(`${String(devices)} ${devices === 1 ? 'phone or tablet' : 'phones and tablets'}`);
  }
  return parts.join(' · ');
}

// MARK: - A phone's or tablet's access

/** The mesh word for every machine, as a grant's target. */
export const EVERY_MACHINE = '*computers';

/** The mesh word for every phone and tablet, as who a grant is for. */
export const EVERY_DEVICE = '*devices';

export const PRESETS: readonly MeshPreset[] = ['view', 'control', 'manage'];

export const PRESET_NAMES: Readonly<Record<MeshPreset, string>> = {
  view: 'View',
  control: 'Control',
  manage: 'Full access',
};

export interface DeviceAccess {
  /** `custom`: none of the presets, or not the same on each machine. */
  readonly level: MeshPreset | 'custom' | 'none';
  /** Every op its grants name on some machine, for Customize… to keep: ones another implies too. */
  readonly ops: ReadonlySet<string>;
  /** `EVERY_MACHINE`, or the machines it may use. */
  readonly targets: readonly string[];
  /** Whether it is the same on each of `targets`, with no project or end date limiting it. */
  readonly uniform: boolean;
}

/**
 * What `member` can really do now, by all its grants together: its own, and every device's (every
 * machine's, for a machine). Ended ones and ones that add nothing are left out.
 */
export function deviceAccess(
  grants: readonly MeshPolicyGrant[],
  member: string,
  nowSeconds: number,
): DeviceAccess {
  const everyone = member.startsWith('m-') ? EVERY_MACHINE : EVERY_DEVICE;
  const live = grants
    .filter((grant) => grant.from === member || grant.from === everyone)
    .filter((grant) => grant.expires_at == null || grant.expires_at > nowSeconds)
    .map((grant) => ({
      to: grant.to,
      ops: grantOps(grant.ops, grant.projects),
      limited: grant.projects != null || grant.expires_at != null,
    }));
  /** What the grants with no limit allow on `to`, those on every machine included. */
  const allowedOn = (to: string) =>
    meshAllowed(
      live
        .filter((grant) => !grant.limited && (grant.to === to || grant.to === EVERY_MACHINE))
        .flatMap((grant) => grant.ops),
    );
  const everywhere = allowedOn(EVERY_MACHINE);
  const kept = live.filter((grant) => {
    if (grant.limited) return !holdsOps(allowedOn(grant.to), meshAllowed(grant.ops));
    return grant.to === EVERY_MACHINE
      ? everywhere.size > 0
      : !holdsOps(everywhere, allowedOn(grant.to));
  });
  const [first] = kept;
  if (first === undefined) return { level: 'none', ops: new Set(), targets: [], uniform: true };
  const allowed = allowedOn(first.to);
  const uniform = kept.every((grant) => !grant.limited && sameOps(allowedOn(grant.to), allowed));
  const targets = kept.some((grant) => grant.to === EVERY_MACHINE)
    ? [EVERY_MACHINE]
    : [...new Set(kept.map((grant) => grant.to))];
  const preset = PRESETS.find((name) => sameOps(allowed, meshAllowed(MESH_PRESETS[name])));
  return {
    level: uniform ? (preset ?? 'custom') : 'custom',
    ops: new Set(live.flatMap((grant) => grant.ops)),
    targets,
    uniform,
  };
}

const LEVEL_WORDS: Readonly<Record<DeviceAccess['level'], string>> = {
  view: 'Can view',
  control: 'Can control',
  manage: 'Full access',
  custom: 'Custom access',
  none: 'No access',
};

/**
 * What a device still has when changing it failed: "phone still has Full access on every machine."
 * Not `certain` when the roster could not be read afterwards.
 */
export function accessInForce(
  name: string,
  access: DeviceAccess,
  machineName: (id: string) => string,
  certain = true,
): string {
  if (access.level === 'none') return pageWords(PAGE_WORDS.accessGone, { name });
  const can = capabilities(access.ops)
    .filter(({ allowed }) => allowed)
    .map(({ text }) => text.toLowerCase())
    .join('; ');
  const words =
    access.level === 'manage'
      ? PRESET_NAMES.manage
      : access.level !== 'custom'
        ? pageWords(PAGE_WORDS.accessLevel, { level: PRESET_NAMES[access.level] })
        : can === ''
          ? PAGE_WORDS.accessCustom.replace(' (<can>)', '')
          : pageWords(PAGE_WORDS.accessCustom, { can });
  const where = access.targets.includes(EVERY_MACHINE)
    ? PAGE_WORDS.accessEverywhere
    : access.targets.map(machineName).join(', ');
  return pageWords(certain ? PAGE_WORDS.accessKept : PAGE_WORDS.accessMaybeKept, {
    name,
    access: words,
    where,
  });
}

// MARK: - Words

/** The page's words, the same in the Apple apps (docs/reference/fixtures/machines-page, `words`). */
export const PAGE_WORDS = {
  hubMakeOpen: 'Make It the Hub…',
  hubMakeTitle: 'Make <here> the hub?',
  hubMakeText:
    'The other machines and your phones connect through <here>. Keep it on, and on a network they can all reach.',
  hubMakeReplaces: 'It replaces <hub>.',
  hubMakeConfirm: 'Make It the Hub',
  hubStopOpen: 'Stop Being the Hub…',
  hubStopTitle: 'Stop using <here> as the hub?',
  hubStopText:
    "The other machines and your phones lose it. Those that can't reach each other directly lose touch until another machine is the hub.",
  hubStopConfirm: 'Stop Being the Hub',
  adminConfirm: 'Make Admin',
  adminText:
    "You need this only when you can't use <admins>. <this> can then do everything an admin can, and make other machines admins. The key was shown once, on the machine where the mesh was made.",
  adminDone: '<this> is now an admin. Machines that are off find out when they are back on.',
  role: 'Role',
  roleAdded: 'Admin, added by <admin>',
  roleFounding: 'Admin, can only be removed with the recovery key',
  roleNone: 'Not an admin',
  adminBadge: 'Admin',
  letInShort: 'By an agent',
  letInAgent: 'The agent “<name>”',
  letInSomeAgent: 'An agent',
  letInMember:
    "<agent> let <name> in on <time>, while “Never ask me” was on. If you don't want it there, remove it from the mesh.",
  letInAdmin:
    "<agent> made <name> an admin on <time>, while “Never ask me” was on. If you don't want that, end its admin role or remove it from the mesh.",
  letInHere:
    "<agent> had <here> join this mesh on <time>, while “Never ask me” was on. If you don't want that, leave the mesh.",
  confirmTitle: "Phones and machines that can't answer for you on <name> yet",
  confirmText:
    "They're in your mesh. Until you confirm one here, it can't answer the questions that only you can, turn “Never ask me” on, or add or change your tools and skills. Confirming a machine covers the agents on it too, and whatever others tell them there. An agent on another machine may have let one in, so leave out what you don't know.",
  confirmAll: 'These Are All Mine',
  confirmChosen: 'The Chosen Ones Are Mine',
  confirmOne: "It's Mine",
  confirmMeans:
    'If you confirm it, it can answer every later question here, turn “Never ask me” on, and add or change your tools and skills, until you take that back in Settings.',
  confirmCovers: 'That goes for the agents on it too, and for whatever others tell them there.',
  confirmCareful:
    'An agent on another machine may have let it in, so confirm it only if you know it.',
  notMine: 'Not Mine',
  mineTitle: 'May answer for you on <name>',
  mineText:
    'You confirmed it on <name>. It can answer the questions that only you can, turn “Never ask me” on, and add or change your tools and skills.',
  mineEnd: 'Not Mine Any More',
  mineEndText: 'It stays in your mesh. You can confirm it again.',
  whoseTitle: 'Which of these are yours?',
  whoseUnknown:
    'PurePoint can’t tell whether only you started these agents and told them something.',
  whoseLost: 'PurePoint lost its note of who started these agents or told them something.',
  whoseMeans:
    "Until you answer, they can't act for you under “Never ask me”, or add or change your tools and skills. Everything else goes on as before.",
  whoseCareful:
    "Choose the ones that only you started and told something. The others stay as they are, and you aren't asked about them again. You can change that here.",
  whoseNone: 'None of These Are Mine',
  whoseFrom: 'started from <name>',
  whoseSaidOn: 'you said it was yours on <name>, which can’t answer for you now',
  whoseNot: 'You said that these aren’t yours',
  whoseBack: 'This One Is Mine',
  whoseHome: 'Home',
  kindAgent: 'Agent',
  kindTerminal: 'Terminal',
  kindDevice: 'Phone or tablet',
  kindMachine: 'Machine',
  adminListAdded: '<name> (added by <admin>)',
  adminMake: 'Make Admin…',
  adminMakeTitle: 'Make <name> an admin?',
  adminMakeText:
    '<name> can then approve, change and remove machines and devices, but not make another admin. Another admin can undo this later.',
  adminMakeDevices:
    "Update PurePoint on your phones and tablets too, or they'll miss later changes.",
  adminChecking: 'Checking your other machines…',
  adminNeedsUpdate: 'Update PurePoint on <names> first.',
  adminNotThere: "<names> can't be reached. It has to be on and connected to become an admin.",
  adminUnreachable:
    "<names> can't be reached. If PurePoint there is out of date, it will miss later changes, including removals, until you update it.",
  adminCheckAgain: 'Check Again',
  adminAnyway: 'Make Admin Anyway',
  adminWorking: 'Making It an Admin…',
  adminMakeDone: '<name> is now an admin. Machines that are off find out when they are back on.',
  adminOnly: 'Only <admins> can make another machine an admin. Open this page there.',
  adminHow: 'To make <here> an admin, open its page on <admins> and choose Make Admin.',
  adminStop: 'Stop Being an Admin…',
  adminStopTitle: 'Stop <here> being an admin?',
  adminStopText:
    'It stays in the mesh and keeps its access, but can no longer approve, change or remove machines and devices. It can be made an admin again on <admins>.',
  adminStopConfirm: 'Stop Being an Admin',
  adminRemove: 'Remove as Admin…',
  adminRemoveTitle: 'Remove <name> as an admin?',
  adminRemoveConfirm: 'Remove as Admin',
  adminStopDone: '<name> is no longer an admin. It is still in the mesh.',
  adminApprove: 'Also make <name> an admin',
  adminApproveText: 'It can then approve, change and remove machines and devices.',
  adminApproveElsewhere: 'To make it an admin too, open its page on <admins> once it has joined.',
  adminApproveUpdate: 'To make it an admin, first update PurePoint on it, then use a new code.',
  adminApproveAnyway: 'Approve and Make Admin Anyway',
  adminApproveFailed: "<name> joined, but isn't an admin yet: <reason> Try again from its page.",
  approveWorking: 'Approving…',
  joinNeedsUpdate: 'It runs an older PurePoint. Update PurePoint on it, then use a new code.',
  adminWaiting:
    "<this> can't approve joins yet. It is waiting for a key from <admins>, and gets it by itself.",
  adminWaitingShort: 'Approve it on <admins>. <this> is still waiting for its key.',
  machineNeedsUpdate:
    '<name> runs an older PurePoint. It misses changes to the mesh, including removals, until you update it.',
  machineNeedsUpdateFirst: 'Needs an update before you can add an admin.',
  updateNotAllowed: "<this> isn't allowed to update <name>.",
  settleTitle: 'Settle with the recovery key',
  settleText:
    "Enter the mesh's recovery key. It was shown once, on the machine where the mesh was made. The mesh keeps what <here> has now.",
  settleMakesAdmin: '<this> becomes an admin.',
  settleConfirm: 'Settle',
  settleDone: 'The conflict is settled. Machines that are off find out when they are back on.',
  settleStays:
    "<name> was removed on the other side but stays here. Remove it again if it shouldn't be in the mesh.",
  recoveryWorking: 'Checking…',
  recoverOpen: 'Use the recovery key…',
  recoverTitle: 'Make <here> an admin with the recovery key',
  recoverTitleAdded: 'Use the recovery key on <here>',
  adminTextAdded:
    "<this> is already an admin. With the mesh's recovery key it can also make other machines admins, and only the key can remove it. The key was shown once, on the machine where the mesh was made.",
  adminConfirmAdded: 'Use the Key',
  adminDoneAdded:
    '<this> can now make other machines admins. Machines that are off find out when they are back on.',
  keepTitle: 'Who stays an admin',
  keepText: 'Untick a machine to stop it being an admin. It stays in the mesh.',
  keepHere: 'You enter the key here',
  keepFounding: 'Can only be removed with the recovery key',
  keepAdded: 'Added by <admin>',
  keepNew: "wasn't in the list before",
  keepOther: "<here> doesn't know it: if you untick it, it leaves the mesh",
  keepRemovedThere:
    "<name> was removed on the other side. If you don't keep it, it leaves the mesh.",
  keepRemovedHere:
    'This machine was removed on the other side. Keep it, or use the recovery key on another admin.',
  recoveryKeyTitle: 'Save your recovery key',
  recoveryKeyWhy:
    "You need this key to remove <here> from the mesh if it is lost or stolen, or to manage the mesh when no admin machine is left. PurePoint shows it once and doesn't keep it. Write it down, or put it in a password manager.",
  waitingTitle: 'Waiting for an admin to approve <here>',
  waitingCancel: 'Cancel Request',
  joinWorking: 'Contacting the other machine…',
  joinArrived: '<name> wants to join. Compare the characters it shows, then approve it.',
  joinApproveHere: 'Approve it here when it asks to join.',
  joinApproveElsewhere: 'Approve it on <admins> when it asks to join.',
  deviceAccessTitle: 'What this device can do',
  memberId: 'Member ID',
  devicesEmpty: "Add your phone to watch and steer agents when you're away.",
  replaceCustomTitle: 'Replace custom access?',
  replaceCustomText:
    'It gets the same access on each of its machines. Any project or date limits are lost.',
  replaceCustomConfirm: 'Replace',
  recoveryKeyAgain:
    "You haven't confirmed saving this key. PurePoint can't show it again after you do, or after it quits.",
  needsUpdate: 'Update PurePoint on that machine.',
  leaveTitle: 'Leave the mesh on <here>?',
  leaveText:
    '<this> stops reaching the other machines, and your phones stop reaching it. Its own agents and projects stay. Coming back takes a new code.',
  leaveHub:
    "It is the mesh's hub. Machines and phones that meet through it lose touch until another machine is the hub.",
  leaveOnlyAdmin:
    "It is the mesh's only admin. Without the recovery key, nobody can approve, change or remove anything in the mesh after this.",
  leaveAlone:
    'No other machine is in it, so the mesh ends here and its recovery key no longer works. Your phones stop reaching <here>. Its own agents and projects stay.',
  leaveConfirm: 'Leave',
  accessKept: '<name> still has <access> on <where>.',
  accessMaybeKept: '<name> may still have <access> on <where>.',
  accessGone: '<name> has no access now.',
  accessLevel: '<level> access',
  accessCustom: 'custom access (<can>)',
  accessEverywhere: 'every machine',
  accessNotRemoved: 'The old access could not be removed.',
  accessChanged: 'The access changed on another machine at the same time. Try again.',
  identityStep:
    'If PurePoint was set up again on <name>, remove it from the mesh and add it with a new code.',
  expiredDateStep: 'Check that the date is right on both machines.',
  expiredAddStep:
    'If it is, leave the mesh on the machine whose certificate expired, then add it again with a new code.',
  revokedStep: 'Leave the mesh on the removed machine, then add it again with a new code.',
  quitTitle: 'Quit without saving the recovery key?',
  quitText:
    "PurePoint doesn't keep it and can't show it again. Without it, nobody can manage your machines and devices if you lose <here>.",
  quitCancel: 'Go Back',
  quitConfirm: 'Quit Anyway',
  firstTitle: 'Use PurePoint from your other machines and your phone',
  firstText:
    "Connect your Macs, PCs and servers so you can run agents on any of them from here, and add your phone to watch and steer agents when you're away.",
  firstMachineTitle: 'Add a machine',
  firstMachineText:
    'Another Mac, PC or Linux server. Install PurePoint there, then give it a code from <here>.',
  firstDeviceTitle: 'Add a phone or tablet',
  firstDeviceText: 'Install the PurePoint app there, then scan the code <here> shows.',
  firstJoinTitle: 'Join a mesh',
  firstJoinText: 'PurePoint already runs on your other machines? Paste a code from one of them.',
  createElsewhere: 'If PurePoint is already set up on another machine, join that one instead.',
  joinSheetText:
    'On a machine already in the mesh, open Settings › Machines & devices, choose Add a machine and copy its code. Paste it here.',
  joinSheetAccess:
    'Once <here> is approved, it can use every machine in the mesh, and they can use it.',
  joinSheetOldKey:
    'If you made a mesh on <here> alone before, its recovery key no longer works. The mesh you join has its own.',
  waitingText:
    'On an admin machine, open Settings › Machines & devices and approve <here>. Check that it shows the same characters.',
  waitingKeeps:
    '<this> joins by itself once it is approved, even if you close this page. The request waits until <time>.',
  joinRefusedTitle: "<this> didn't join",
  joinExpiredTitle: 'The request ran out of time',
  joinEndedText: 'Get a new code from a machine in the mesh, then try again.',
  pendingShows: 'It shows <fingerprint>',
  machineCanDo:
    '<name> can see and run agents on every machine in the mesh, and manage their projects, files and worktrees, as if you were sitting at them. Every machine in the mesh can.',
  customText:
    'It may be different on each machine, or limited to a project or a date. Choosing a level above replaces it.',
  reachableNone:
    'No address yet. Other machines reach <here> directly once it is on a network or Tailscale.',
  reachableHub: 'Until then they go through the hub.',
  hubText:
    "A hub is one machine that is always on, where the others and your phones meet when they can't reach each other directly.",
  hubLinked: '<this> is connected to it',
  hubNotLinked: "<this> isn't connected to it",
  adminsText: 'Admins approve what joins, and change or remove it.',
  adminsHere:
    '<this> already has full access. An admin can also add and remove devices, and change access.',
  recoveryKeyText: 'Only needed if a machine that can make admins is lost or stolen.',
  recoveryKeyNote: 'If you lose the key and all of those machines, nobody can make a new admin.',
  leaveNote: '<this> and the others stop reaching each other.',
  daemonWaiting: "Waiting for PurePoint's daemon on <here>…",
  policyNewer: "Version <version> · newer than <here>'s",
  daemonSilent: "This machine's PurePoint daemon didn't answer.",
  answerUnread: "PurePoint couldn't read the daemon's answer.",
  maybeDone: 'It may have gone through all the same. Check before you try again.',
  helpView: 'See agents, terminals, chats and files.',
  helpControl: 'Also type, send prompts, and start and stop agents.',
  helpManage:
    'Also open a terminal anywhere on the machine, change files, projects and worktrees, and get notifications.',
} as const;

/** What each preset means, where one is chosen. */
export const PRESET_HELP: Readonly<Record<MeshPreset, string>> = {
  view: PAGE_WORDS.helpView,
  control: PAGE_WORDS.helpControl,
  manage: PAGE_WORDS.helpManage,
};

/** `text` for this PC, with each `<key>` in `values` filled in. */
export function pageWords(text: string, values: Readonly<Record<string, string>> = {}): string {
  const all: Readonly<Record<string, string>> = { this: 'This PC', here: 'this PC', ...values };
  return text.replace(/<(\w+)>/g, (placeholder, key: string) => all[key] ?? placeholder);
}

/** "Phone or tablet" or "Machine". */
export const memberKind = ({ kind }: Pick<MeshRoster['members'][number], 'kind'>): string =>
  kind === 'device' ? PAGE_WORDS.kindDevice : PAGE_WORDS.kindMachine;

/** What an agent did so that `member` is in, a sentence for each. */
export function letInByAgents(
  roster: Pick<MeshRoster, 'letIn' | 'members'>,
  member: string,
): string[] {
  const name = roster.members.find(({ id }) => id === member)?.name ?? member;
  const words = {
    member: PAGE_WORDS.letInMember,
    admin: PAGE_WORDS.letInAdmin,
    here: PAGE_WORDS.letInHere,
  };
  return roster.letIn
    .filter((entry) => entry.member === member)
    .map(({ how, agent_name: agent, at }) =>
      pageWords(words[how], {
        name,
        time: meshDay(at),
        agent:
          agent === undefined
            ? PAGE_WORDS.letInSomeAgent
            : pageWords(PAGE_WORDS.letInAgent, { name: agent }),
      }),
    );
}

/** What confirming `member` lets it do, and when not to. */
export const confirmMeans = (member: MeshRosterMember): string =>
  [
    PAGE_WORDS.confirmMeans,
    ...(member.kind === 'device' ? [] : [PAGE_WORDS.confirmCovers]),
    PAGE_WORDS.confirmCareful,
  ].join(' ');

/** Whom the person can confirm beside a question here: they couldn't answer it from there. */
export const offersToConfirm = (roster: MeshRoster | null) =>
  unconfirmedMembers(roster)
    .filter(({ id }) => roster?.tried.has(id))
    .map((member) => ({
      id: member.id,
      name: member.name,
      kind: memberKind(member),
      notes: roster === null ? [] : letInByAgents(roster, member.id),
      means: confirmMeans(member),
    }));

/** What leaving does here: more when it is the hub, or the only admin; alone, the mesh ends. */
export function leaveMessage(isHub: boolean, isOnlyAdmin: boolean, isAlone: boolean): string {
  if (isAlone) return pageWords(PAGE_WORDS.leaveAlone);
  return [
    pageWords(PAGE_WORDS.leaveText),
    ...(isHub ? [PAGE_WORDS.leaveHub] : []),
    ...(isOnlyAdmin ? [PAGE_WORDS.leaveOnlyAdmin] : []),
  ].join('\n\n');
}

/** What an admin is for, and what this PC has already where it isn't one (`access`: its own). */
export function adminsNote(admin: boolean, access: DeviceAccess): string {
  const full = access.level === 'manage' && access.targets.includes(EVERY_MACHINE);
  return !admin && full ? pageWords(PAGE_WORDS.adminsHere) : PAGE_WORDS.adminsText;
}

/** The list's line under a device's name: "Can control · active now". */
export function deviceLine(access: DeviceAccess, active: boolean): string {
  const words = LEVEL_WORDS[access.level];
  return active ? `${words} · active now` : words;
}

const CAPABILITIES: readonly { readonly text: string; readonly ops: readonly string[] }[] = [
  {
    text: 'See agents, terminals and chats',
    ops: ['status', 'attach', 'conversation_subscribe'],
  },
  { text: 'Read files and changes', ops: ['fs_read', 'diff'] },
  { text: 'Type into terminals and send prompts', ops: ['input', 'conversation_send'] },
  { text: 'Start, stop and rename agents', ops: ['spawn', 'kill', 'rename'] },
  { text: 'Watch and drive browsers', ops: ['browser_attach', 'browser'] },
  { text: 'Watch and drive simulators', ops: ['sim_attach', 'sim'] },
  { text: 'Get notifications', ops: ['push_register'] },
  { text: 'Change files and use git', ops: ['fs_write', 'git_exec'] },
  { text: 'Create or delete worktrees', ops: ['create_worktree', 'delete_worktree'] },
  { text: 'Add or remove projects', ops: ['projects'] },
  { text: 'Open a terminal anywhere on the machine', ops: ['machine_home'] },
];

export interface Capability {
  readonly text: string;
  readonly allowed: boolean;
}

/** What `ops` allow, in plain words: each allowed only when all of it is. */
export function capabilities(ops: ReadonlySet<string>): Capability[] {
  return CAPABILITIES.map(({ text, ops: needed }) => ({
    text,
    allowed: needed.every((op) => ops.has(op)),
  }));
}

/** Customize…'s op list: each preset's own ops, the machine-wide ones, then any other it holds. */
export function customizeGroups(
  held: ReadonlySet<string>,
): readonly { readonly name: string; readonly ops: readonly string[] }[] {
  const seen = new Set<string>();
  const take = (ops: Iterable<string>) => {
    const fresh = [...ops].filter((op) => !seen.has(op));
    for (const op of fresh) seen.add(op);
    return fresh;
  };
  return [
    ...PRESETS.map((preset) => ({ name: PRESET_NAMES[preset], ops: take(MESH_PRESETS[preset]) })),
    { name: 'The machine itself', ops: take(['daemon_restart', 'daemon_update', 'wake']) },
    { name: 'Other', ops: take(held) },
  ].filter((group) => group.ops.length > 0);
}

/**
 * The requests that leave `member` with exactly `ops` on `targets`: the new grants first, so it is
 * never cut off in between, then each other one it has removed. Nothing to change sends nothing.
 */
export function setAccessRequests(
  grants: readonly MeshPolicyGrant[],
  member: string,
  ops: readonly string[],
  targets: readonly string[],
): Request[] {
  const wanted: Grant[] =
    ops.length === 0
      ? []
      : targets.map((to) => ({
          from: member,
          to,
          ops: [...ops],
          projects: null,
          expires_at: null,
        }));
  const matches = (a: MeshPolicyGrant, b: MeshPolicyGrant) =>
    a.to === b.to &&
    a.projects == null &&
    a.expires_at == null &&
    sameOps(new Set(a.ops), new Set(b.ops));
  const held = grants.filter((grant) => grant.from === member);
  const added = wanted.filter((want) => !held.some((grant) => matches(grant, want)));
  const stale = held.filter((grant) => !wanted.some((want) => matches(grant, want)));
  // Equal grants are asked for once: the daemon removes one at a time, and `setAccess` asks again.
  const removals = new Map(
    meshMemberGrants(stale, member, {}).map(({ ungrant }) => [JSON.stringify(ungrant), ungrant]),
  );
  return [...added.map((grant): Request => ({ type: 'mesh_grant', grant })), ...removals.values()];
}

// MARK: - Joining

/** The code in what was pasted: the bare code, or the whole `pu mesh join <code>` line. */
export function joinCodeFrom(pasted: string): string {
  return pasted
    .trim()
    .replace(/^pu\s+mesh\s+join\s+/i, '')
    .replace(/\s+/g, '');
}
