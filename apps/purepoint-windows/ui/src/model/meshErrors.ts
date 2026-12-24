// Port of apps/purepoint-macos/purepoint-macos/Models/MeshErrors.swift (C43, plan §9 P5 block,
// Rev 2.8.1): what a client shows when the mesh refuses it. One table for every client,
// docs/reference/fixtures/mesh-errors/errors.json.

/** The serde-optional `Error.detail` on a mesh refusal (C43). Older daemons send none. */
export interface MeshErrorDetail {
  readonly op?: string | null;
  readonly member_id?: string | null;
  readonly project_id?: string | null;
  /** The command an admin would run; filled only when this computer is an admin (ruling 7). */
  readonly grant_hint?: string | null;
  /** Whose certificate expired, on `CERT_EXPIRED` (ruling 8). */
  readonly whose?: string | null;
  /**
   * On `not_granted`: false when no grant can allow it on that computer, so neither a hint nor Ask
   * an admin is offered (#561 gate ruling). Absent or true keeps today's behaviour.
   */
  readonly grantable?: boolean | null;
}

/** How a refused computer is tried again. */
export type MeshRetry = 'none' | 'reconnect' | 'backoff' | 'policy_apply';

export type MeshErrorAction =
  /** Copies the grant hint and opens the grant sheet (an admin computer). */
  | { readonly kind: 'grant'; readonly label: string; readonly copy: string }
  | { readonly kind: 'ask_admin'; readonly label: string }
  | { readonly kind: 'retry'; readonly label: string };

export interface MeshErrorRow {
  readonly code: string;
  /** `<name>` is the computer; `<op>` the operation. */
  readonly title: string;
  readonly message: string;
  /** The computer's row turns offline. */
  readonly offline: boolean;
  readonly retry: MeshRetry;
  readonly action: MeshErrorAction | null;
  /** `not_granted`: Grant… with a hint, else Ask an admin. */
  readonly grantable?: boolean;
  /** Its message when `detail.grantable` is false: no grant can allow it (ruling 14). */
  readonly messageUngrantable?: string;
  /** Logged as a security event. */
  readonly securityEvent?: boolean;
  /** This computer left: every mesh row goes. */
  readonly removesMeshRows?: boolean;
  /** `CERT_EXPIRED`: the message by detail.whose; any other or none keeps `message`. */
  readonly messageWhose?: { readonly self: string; readonly peer: string };
  /** Shown only in Devices. */
  readonly devicesOnly?: boolean;
}

export const MESH_ERRORS: readonly MeshErrorRow[] = [
  {
    code: 'not_granted',
    title: 'Not allowed on <name>',
    message: '<op> needs a grant from an admin.',
    messageUngrantable: 'No grant allows <op> on <name>.',
    offline: false,
    retry: 'none',
    action: null,
    grantable: true,
  },
  {
    code: 'REVOKED',
    title: 'Removed from the mesh',
    message: '<name> no longer accepts this machine.',
    offline: true,
    retry: 'none',
    action: { kind: 'ask_admin', label: 'Ask an admin to re-add this machine' },
  },
  {
    code: 'PEER_UNREACHABLE',
    title: "Can't reach <name>",
    message: 'No route to <name> answered.',
    offline: true,
    retry: 'reconnect',
    action: { kind: 'retry', label: 'Retry' },
  },
  {
    code: 'PEER_IDENTITY',
    title: '<name> answered with the wrong identity',
    message: 'The machine that answered is not <name>.',
    offline: true,
    retry: 'policy_apply',
    action: null,
    securityEvent: true,
  },
  {
    code: 'NOT_IN_ROSTER',
    title: "<name> doesn't know this machine yet",
    message:
      'It will once the mesh policy that added this machine reaches it. Trying again shortly.',
    offline: true,
    retry: 'backoff',
    action: null,
  },
  {
    code: 'PEER_VERSION',
    title: '<name> runs an older PurePoint',
    message: '<name> needs a newer PurePoint to work with this machine.',
    offline: true,
    retry: 'none',
    action: null,
  },
  {
    code: 'PEER_BUSY',
    title: '<name> is busy',
    message: '<name> is at its limit. Trying again shortly.',
    offline: false,
    retry: 'backoff',
    action: null,
  },
  {
    code: 'CERT_EXPIRED',
    title: 'Certificate expired',
    message: 'A mesh certificate has expired.',
    offline: true,
    retry: 'none',
    action: { kind: 'ask_admin', label: 'Ask an admin to renew it' },
    messageWhose: {
      self: "This machine's mesh certificate has expired.",
      peer: "<name>'s mesh certificate has expired.",
    },
  },
  {
    code: 'NOT_IN_MESH',
    title: 'Not in a mesh',
    message: 'This machine left the mesh.',
    offline: true,
    retry: 'none',
    action: null,
    removesMeshRows: true,
  },
  {
    code: 'HUB_UNREACHABLE',
    title: "Can't reach the hub",
    message: "This machine's hub link is down. Direct routes still work.",
    offline: false,
    retry: 'reconnect',
    action: null,
  },
  {
    code: 'NOT_THE_HUB',
    title: "<name> isn't the hub",
    message: '<name> has a stale hub address. The next policy apply fixes it.',
    offline: false,
    retry: 'policy_apply',
    action: null,
    devicesOnly: true,
  },
  {
    code: 'MESH_GRANT_NOT_FOUND',
    title: 'This grant already changed',
    message: 'The grant is no longer in the policy. Showing the current grants.',
    offline: false,
    retry: 'none',
    action: null,
    devicesOnly: true,
  },
  {
    code: 'RECOVERY_KEY_INVALID',
    title: "That isn't a recovery key",
    message: 'Check it for a typo.',
    offline: false,
    retry: 'none',
    action: null,
  },
  {
    code: 'RECOVERY_KEY_OTHER_MESH',
    title: "That is another mesh's recovery key",
    message: 'This mesh has its own, shown once when it was made.',
    offline: false,
    retry: 'none',
    action: null,
  },
  {
    code: 'RECOVERY_KEY_BEHIND',
    title: '<name> has newer changes to the mesh',
    message:
      "They haven't reached this machine. Try again. If <name> is lost or won't come back, turn it off and use the key without it: changes this machine hasn't received, such as removing a machine, are then lost.",
    offline: false,
    retry: 'none',
    action: null,
  },
  {
    code: 'HUB_AHEAD',
    title: '<name> has newer changes to the mesh',
    message: "They haven't reached this machine yet. Try again.",
    offline: false,
    retry: 'none',
    action: null,
  },
];

const BY_CODE = new Map(MESH_ERRORS.map((row) => [row.code, row]));

/** The table's row for a code (matched exactly), or undefined for a code it doesn't hold. */
export function meshErrorRow(code: string): MeshErrorRow | undefined {
  return BY_CODE.get(code);
}

export interface MeshErrorPresentation {
  readonly title: string;
  readonly message: string;
  readonly action: MeshErrorAction | null;
  readonly offline: boolean;
  readonly retry: MeshRetry;
}

function present(value: string | null | undefined): string | null {
  return value == null || value === '' ? null : value;
}

/**
 * What the client shows for a refusal: `computerName` is the computer's roster name. Null for a
 * code that isn't a mesh refusal, which the client shows as it does today.
 */
export function presentMeshError(
  code: string,
  computerName: string | null | undefined,
  detail: MeshErrorDetail | null | undefined,
): MeshErrorPresentation | null {
  const row = meshErrorRow(code);
  if (row === undefined) return null;
  const name = present(computerName) ?? present(detail?.member_id) ?? 'the other machine';
  const op = present(detail?.op) ?? 'This action';
  const fill = (text: string) => text.replaceAll('<name>', name).replaceAll('<op>', op);
  let action = row.action;
  let message = row.message;
  if (row.grantable === true && detail?.grantable === false) {
    // No grant can fix it (ruling 14): its own words, no hint (even one sent), no Ask an admin.
    action = null;
    message = row.messageUngrantable ?? message;
  } else if (row.grantable === true) {
    const hint = present(detail?.grant_hint);
    action =
      hint === null
        ? { kind: 'ask_admin', label: 'Ask an admin' }
        : { kind: 'grant', label: 'Grant…', copy: hint };
  }
  const whose = detail?.whose;
  if (row.messageWhose !== undefined && (whose === 'self' || whose === 'peer')) {
    message = row.messageWhose[whose];
  }
  return {
    title: fill(row.title),
    message: fill(message),
    action,
    offline: row.offline,
    retry: row.retry,
  };
}

/**
 * What an error site shows for a daemon's refusal. One too old to know the request answers with
 * its parser's words, which say nothing to a person.
 */
export function refusalText({
  code,
  message,
}: {
  readonly code: string;
  readonly message: string;
}): string {
  if (code !== 'PARSE_ERROR' || !message.startsWith('unknown variant `')) return message;
  return presentMeshError('PEER_VERSION', 'That machine', null)?.message ?? message;
}

/**
 * The one sentence an error site shows for a refusal (the fixture's `line`): the title, the
 * message, then what to do. Null for a code not in the table and for a Devices-only one, where the
 * site shows the daemon's own message.
 */
export function meshErrorLine(
  code: string,
  computerName: string | null | undefined,
  detail: MeshErrorDetail | null | undefined,
): string | null {
  if (meshErrorRow(code)?.devicesOnly === true) return null;
  const shown = presentMeshError(code, computerName, detail);
  if (shown === null) return null;
  const action = shown.action;
  const next =
    action === null
      ? ''
      : action.kind === 'grant'
        ? ` An admin can run: ${action.copy}`
        : ` ${action.label}.`;
  return `${shown.title}. ${shown.message}${next}`;
}
