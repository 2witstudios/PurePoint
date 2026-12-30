// Port of apps/purepoint-macos/purepoint-macos/Models/MeshGrants.swift: what this computer may do on
// a mesh computer before it asks (C43 "Before acting"), a preset's grant requests (C42) and a
// member's grants as Settings › Machines & devices lists them (C44 actions). One contract for both apps:
// docs/reference/fixtures/mesh-grants/grants.json.

import type { Grant, Request, Response } from '../protocol';
import { presentMeshError } from './meshErrors.ts';

/** The presets an admin grants (pu_core `mesh::policy::presets`), each with the ones below it. */
export type MeshPreset = 'view' | 'control' | 'manage';

const VIEW: readonly string[] = [
  'status',
  'read',
  'logs',
  'health',
  'inventory',
  'resolve_agent',
  'agent_health',
  'machine_stats',
  'subscribe_machine_stats',
  'subscribe_projects',
  'subscribe_status',
  'subscribe_workspace',
  'subscribe_fs',
  'attach',
  'conversation_get',
  'conversation_poll',
  'conversation_subscribe',
  'conversation_attachment_read',
  'diff',
  'pulse',
  'fs_list',
  'fs_stat',
  'fs_read',
  // Watch a browser tab; driving it is `browser` (Control).
  'browser_attach',
  // Watch a simulator; driving it is `sim` (Control).
  'sim_attach',
];
const CONTROL: readonly string[] = [
  'input',
  'resize',
  'claim_size',
  'spawn',
  'mirror_fetch',
  'kill',
  'suspend',
  'resume',
  'rename',
  'conversation_send',
  'conversation_submit',
  'conversation_submit_steered',
  'conversation_steer',
  'conversation_steer_tracked',
  'conversation_delivery',
  'conversation_unqueue',
  'conversation_interrupt',
  'conversation_respond',
  'conversation_retry',
  'conversation_compact',
  'conversation_set_model',
  'conversation_set_mode',
  'conversation_set_effort',
  'conversation_set_setting',
  'conversation_action',
  'browser',
  'sim',
];
const MANAGE: readonly string[] = [
  'projects',
  'machine_home',
  'push_register',
  'fs_write',
  'fs_delete',
  'git_exec',
  'suggest_clone_dir',
  'clone_project',
  'cancel_clone',
  'publish_project',
  'create_worktree',
  'nested_worktree',
  'delete_worktree',
  'delete_worktree_local',
  'attach_file',
  'mirror_push',
];

export const MESH_PRESETS: Readonly<Record<MeshPreset, readonly string[]>> = {
  view: VIEW,
  control: [...VIEW, ...CONTROL],
  manage: [...VIEW, ...CONTROL, ...MANAGE],
};

/** Operations that act on the whole computer: never limited to projects (ruling 11). */
export const MESH_GROUP_OPS: readonly string[] = [
  'projects',
  'machine_home',
  'push_register',
  'mesh_join',
  'daemon_restart',
  'daemon_update',
  'wake',
];

/** What holding an operation allows besides (pu_core `mesh::policy::IMPLIED`). */
export const MESH_IMPLIED: Readonly<Record<string, readonly string[]>> = {
  projects: ['mesh_project_settings_get', 'mesh_project_settings_update'],
  spawn: [
    'get_config',
    'list_agent_defs',
    'get_agent_def',
    'list_swarm_defs',
    'get_swarm_def',
    'run_swarm',
    'role_list',
    'skills_list',
    'skill_read',
    'own_tool_list',
    'own_tool_save',
    'own_tool_switch',
    'own_tool_remove',
    'own_tool_try',
    'own_tools_find',
    'own_tools_bring_in',
    'own_tool_sign_in',
    'own_tool_signed_in',
    'own_tool_sign_out',
    'own_tool_catalog',
    'own_tool_call',
  ],
  diff: ['worktree_changes'],
  delete_worktree: ['host_branch'],
  conversation_get: [
    'agent_triggers_get',
    'conversation_plan',
    'conversation_signed',
    'conversation_sign',
  ],
  conversation_submit: [
    'list_templates',
    'get_template',
    'agent_trigger_add',
    'agent_trigger_add_preset',
    'agent_trigger_update',
    'agent_trigger_set',
    'agent_trigger_remove',
    'agent_trigger_report',
    'agent_pr_offer_dismiss',
    'agent_pr_subscribe',
    'list_trigger_presets',
    'get_trigger_preset',
    'commit_checks_get',
  ],
  conversation_action: ['conversation_review_sources'],
};

/** Every operation a grant can name: these are in no preset, group or `MESH_IMPLIED`. */
export const MESH_OPERATIONS: ReadonlySet<string> = new Set([
  ...MESH_PRESETS.manage,
  ...MESH_GROUP_OPS,
  ...Object.values(MESH_IMPLIED).flat(),
  'answer_workspace',
  'evaluate_gate',
  'mesh_join_announce',
  'mesh_project_settings_push',
  'workspace',
]);

/** What `ops` really allow: what each implies too, and none this version doesn't know. */
export function meshAllowed(ops: readonly string[]): ReadonlySet<string> {
  return new Set(
    ops.filter((op) => MESH_OPERATIONS.has(op)).flatMap((op) => [op, ...(MESH_IMPLIED[op] ?? [])]),
  );
}

/** Whether `ops` hold everything in `others`. */
export function holdsOps(ops: ReadonlySet<string>, others: ReadonlySet<string>): boolean {
  return [...others].every((op) => ops.has(op));
}

/** Whether two sets hold the same operations. */
export function sameOps(a: ReadonlySet<string>, b: ReadonlySet<string>): boolean {
  return a.size === b.size && holdsOps(a, b);
}

/** A grant's ops less those that allow nothing: a group op in a grant limited to projects. */
export function grantOps(
  ops: readonly string[],
  projects: readonly string[] | null | undefined,
): readonly string[] {
  return projects == null ? ops : ops.filter((op) => !MESH_GROUP_OPS.includes(op));
}

const PRESET_TITLES: Readonly<Record<MeshPreset, string>> = {
  view: 'View',
  control: 'Control',
  manage: 'Full access',
};

// MARK: - Greying

/** An app action and the operation it needs. */
export interface MeshAction {
  readonly id: MeshActionId;
  readonly op: string;
  /** `project`: a grant limited to projects allows it inside them; `computer`: only an unlimited one. */
  readonly scope: 'project' | 'computer';
}

export type MeshActionId =
  | 'spawnAgent'
  | 'renameAgent'
  | 'killAgent'
  | 'sendMessage'
  | 'terminalInput'
  | 'writeFile'
  | 'createWorktree'
  | 'deleteWorktree'
  | 'deleteWorktreeLocal'
  | 'publishProject'
  | 'cloneProject'
  | 'addProject'
  | 'removeProject'
  | 'openHome';

export const MESH_ACTIONS: readonly MeshAction[] = [
  { id: 'spawnAgent', op: 'spawn', scope: 'project' },
  { id: 'renameAgent', op: 'rename', scope: 'project' },
  { id: 'killAgent', op: 'kill', scope: 'project' },
  { id: 'sendMessage', op: 'conversation_send', scope: 'project' },
  { id: 'terminalInput', op: 'input', scope: 'project' },
  { id: 'writeFile', op: 'fs_write', scope: 'project' },
  { id: 'createWorktree', op: 'create_worktree', scope: 'project' },
  { id: 'deleteWorktree', op: 'delete_worktree', scope: 'project' },
  { id: 'deleteWorktreeLocal', op: 'delete_worktree_local', scope: 'project' },
  { id: 'publishProject', op: 'publish_project', scope: 'project' },
  { id: 'cloneProject', op: 'clone_project', scope: 'computer' },
  { id: 'addProject', op: 'projects', scope: 'computer' },
  { id: 'removeProject', op: 'projects', scope: 'computer' },
  { id: 'openHome', op: 'machine_home', scope: 'computer' },
];

const ACTION_BY_ID = new Map(MESH_ACTIONS.map((action) => [action.id, action]));

/** A mesh computer's `mesh_effective_grants_result`: everything (`all`), or these ops. */
export interface MeshEffectiveGrants {
  readonly all: boolean;
  readonly ops: readonly { readonly op: string; readonly projects?: readonly string[] | null }[];
}

/**
 * Whether `op` is granted on the whole computer (an admin holds every op): Restart PurePoint…,
 * Update… and Wake need `daemon_restart`, `daemon_update` and `wake` by name (MESH-ADMIN).
 */
export function allowsOnComputer(
  grants: MeshEffectiveGrants | null | undefined,
  op: string,
): boolean {
  if (grants == null) return false;
  return grants.all || grants.ops.some((entry) => entry.op === op && entry.projects == null);
}

/** The grants in a `mesh_effective_grants_result`; null for any other reply (nothing greyed). */
export function meshEffectiveGrantsFrom(response: Response): MeshEffectiveGrants | null {
  if (response.type !== 'mesh_effective_grants_result') return null;
  return {
    all: response.all === true,
    ops: response.ops.map((entry) => ({
      op: entry.op,
      ...(entry.projects === undefined ? {} : { projects: entry.projects }),
    })),
  };
}

/** Why an action is greyed: the errors table's `not_granted` words for its op. */
export interface MeshActionGate {
  readonly title: string;
  readonly message: string;
}

/** Whether `grants` allow `action` (on `project`, the checkout's `p-…` ID). Unknown grants allow. */
export function meshActionAllowed(
  grants: MeshEffectiveGrants | null,
  action: MeshAction,
  project: string | null,
): boolean {
  if (grants === null || grants.all) return true;
  return grants.ops.some((entry) => {
    if (entry.op !== action.op) return false;
    const projects = entry.projects ?? null;
    if (projects === null) return true;
    return action.scope === 'project' && project !== null && projects.includes(project);
  });
}

/**
 * Null when the action is allowed (or the grants aren't known); else the words to grey it out
 * with. A hint, never a decision: the computer itself decides, and a refusal shows the errors table.
 */
export function meshActionGate(
  grants: MeshEffectiveGrants | null,
  actionId: MeshActionId,
  computerName: string | null,
  project: string | null,
): MeshActionGate | null {
  const action = ACTION_BY_ID.get(actionId);
  if (action === undefined || meshActionAllowed(grants, action, project)) return null;
  const shown = presentMeshError('not_granted', computerName, { op: action.op });
  return shown === null ? null : { title: shown.title, message: shown.message };
}

// MARK: - A member's grants

/** One of a member's grants as Devices lists it. */
export interface MeshMemberGrant {
  /** "Every computer", the target's roster name, or its ID. */
  readonly to: string;
  /** The preset's title, or the ops joined with ", ". */
  readonly label: string;
  readonly projects: readonly string[] | null;
  readonly expiresAt: number | null;
  /** What its Revoke… sends, after a confirmation (rulings 16 and 19). */
  readonly ungrant: MeshUngrantRequest;
}

/**
 * A row's `mesh_ungrant` (Rev 2.8.4 rulings 16 and 19): remove exactly `exact`, the one grant equal
 * to it, so an overlapping grant (View beside Control on the same computer) keeps everything;
 * nothing equal answers `MESH_GRANT_NOT_FOUND`.
 */
export type MeshUngrantRequest = Extract<Request, { type: 'mesh_ungrant' }>;

/** The code a row's Revoke… gets when its grant had already changed (ruling 19). */
export const MESH_GRANT_NOT_FOUND = 'MESH_GRANT_NOT_FOUND';
/** Revoking an admin without the recovery key (MESH-ISSUE.23): Devices asks for it. */
export const RECOVERY_KEY_NEEDED = 'RECOVERY_KEY_NEEDED';

/** A policy grant as `mesh_status` sends it (`expires_at` may be left out). */
export interface MeshPolicyGrant {
  readonly from: string;
  readonly to: string;
  readonly ops: readonly string[];
  readonly projects?: readonly string[] | null;
  readonly expires_at?: number | null;
}

function grantLabel(grant: MeshPolicyGrant): string {
  const allowed = (ops: readonly string[]) => meshAllowed(grantOps(ops, grant.projects));
  const held = allowed(grant.ops);
  const preset = (['manage', 'control', 'view'] as const).find((name) =>
    sameOps(held, allowed(MESH_PRESETS[name])),
  );
  return preset === undefined ? grant.ops.join(', ') : PRESET_TITLES[preset];
}

/** The grants whose `from` is `member`, in policy order. */
export function meshMemberGrants(
  grants: readonly MeshPolicyGrant[],
  member: string,
  names: ReadonlyMap<string, string> | Readonly<Record<string, string>>,
): MeshMemberGrant[] {
  const lookup: ReadonlyMap<string, string> =
    names instanceof Map ? (names as ReadonlyMap<string, string>) : new Map(Object.entries(names));
  const nameOf = (id: string): string => lookup.get(id) ?? id;
  return grants
    .filter((grant) => grant.from === member)
    .map((grant) => ({
      to: grant.to === '*computers' ? MESH_ADMIN_TEXTS.everyComputer : nameOf(grant.to),
      label: grantLabel(grant),
      projects: grant.projects ?? null,
      expiresAt: grant.expires_at ?? null,
      // Ruling 19: exactly this grant, as the policy holds it (left-out fields as null).
      ungrant: {
        type: 'mesh_ungrant',
        from: grant.from,
        to: grant.to,
        exact: {
          from: grant.from,
          to: grant.to,
          ops: [...grant.ops],
          projects: grant.projects == null ? null : [...grant.projects],
          expires_at: grant.expires_at ?? null,
        },
      },
    }));
}

// MARK: - Grant… on a refusal

/** A grant an admin may confirm after a `not_granted` refusal (ruling 17). */
export interface MeshGrantDraft {
  readonly grant: Grant;
  readonly request: Request;
}

/**
 * The grant that would let this computer (`thisMember`) do what `detail` says was refused: one op,
 * on the refusing member, limited to `detail.project_id` unless the op is a group op. Null when the
 * refusal isn't `not_granted`, names no member or op, says no grant can fix it (`grantable: false`),
 * or this computer is in no mesh.
 */
export function meshGrantDraft(
  code: string,
  detail: unknown,
  thisMember: string | null,
): MeshGrantDraft | null {
  if (code !== 'not_granted' || thisMember === null) return null;
  if (typeof detail !== 'object' || detail === null) return null;
  const fields = detail as Record<string, unknown>;
  const op = fields['op'];
  const member = fields['member_id'];
  if (typeof op !== 'string' || typeof member !== 'string') return null;
  if (fields['grantable'] === false) return null;
  const project = fields['project_id'];
  const projects = typeof project === 'string' && !MESH_GROUP_OPS.includes(op) ? [project] : null;
  const grant: Grant = { from: thisMember, to: member, ops: [op], projects, expires_at: null };
  return { grant, request: { type: 'mesh_grant', grant } };
}

/** The confirmation's words for a draft: `<op>`, `<name>` and `<projects>` filled in. */
export function meshGrantDraftTexts(
  draft: MeshGrantDraft,
  name: string,
): { readonly title: string; readonly message: string; readonly confirm: string } {
  const op = draft.grant.ops.join(', ');
  const projects =
    draft.grant.projects === null
      ? ''
      : MESH_ADMIN_TEXTS.draftProjects.replaceAll('<projects>', draft.grant.projects.join(', '));
  const fill = (text: string) =>
    text.replaceAll('<op>', op).replaceAll('<name>', name).replaceAll('<projects>', projects);
  return {
    title: fill(MESH_ADMIN_TEXTS.draftTitle),
    message: fill(MESH_ADMIN_TEXTS.draftMessage),
    confirm: MESH_ADMIN_TEXTS.draftConfirm,
  };
}

// MARK: - Words

/** The admin actions' words, from the fixture's `texts`. `<name>` is the member. */
export const MESH_ADMIN_TEXTS = {
  grant: 'Grant…',
  everyComputer: 'Every machine',
  draftTitle: 'Allow <op> on <name>?',
  draftMessage: 'This signs a new mesh policy that lets this machine run <op> on <name><projects>.',
  draftProjects: ' in <projects>',
  draftConfirm: 'Grant',
  remove: 'Remove from mesh…',
  removeTitle: 'Remove <name> from the mesh?',
  removeMessage:
    '<name> is revoked at once: no machine in the mesh accepts it again, and it keeps nothing it could use to reconnect. Rejoining needs a new invite.',
  removeConfirm: 'Remove',
  recoveryTitle: 'Enter the recovery key to remove <name>',
  recoveryMessage:
    "<name> can only be removed with the mesh's recovery key, shown once when the mesh was made. PurePoint doesn't keep it.",
  recoveryField: 'Recovery key',
  recoveryConfirm: 'Remove',
  restart: 'Restart PurePoint…',
  restartTitle: 'Restart PurePoint on <name>?',
  restartMessage: 'Its agents stop, and can be resumed once PurePoint is back in a few seconds.',
  restartConfirm: 'Restart',
  update: 'Update…',
  updateTitle: 'Update PurePoint on <name>?',
  updateConfirm: 'Update',
  wake: 'Wake',
  rename: 'Rename…',
  renameTitle: 'Rename <name>',
  renameMessage:
    'Every machine in the mesh shows the new name. Addresses that use the old one stop working.',
  renameField: 'Name',
  renameConfirm: 'Rename',
  nameEmpty: 'Enter a name.',
  nameSpace: 'A name is one word: no spaces.',
  nameColon: "A name can't contain “:”.",
  nameReserved: '“local” always means this machine. Choose another name.',
  nameTaken: '<name> already has this name.',
  notAdmin: 'Only an admin can change access or remove a machine or device. Ask an admin.',
} as const;

/** `text` with `<name>` (and any of `fill`'s other `<key>`s) filled in. */
export function meshAdminText(
  text: string,
  name: string,
  fill: Readonly<Record<string, string>> = {},
): string {
  return Object.entries(fill).reduce(
    (filled, [key, value]) => filled.replaceAll(`<${key}>`, value),
    text.replaceAll('<name>', name),
  );
}
