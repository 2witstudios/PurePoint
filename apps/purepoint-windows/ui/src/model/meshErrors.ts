// Port of apps/purepoint-macos/purepoint-macos/Models/MeshErrors.swift (C43, plan §9 P5 block,
// Rev 2.8): what a client shows when the mesh refuses it. One table for every client,
// docs/reference/fixtures/mesh-errors/errors.json.

/** The serde-optional `Error.detail` on a mesh refusal (C43). Older daemons send none. */
export interface MeshErrorDetail {
  readonly op?: string | null;
  readonly member_id?: string | null;
  readonly project_id?: string | null;
  /** The command an admin would run; filled only when this computer is an admin (ruling 7). */
  readonly grant_hint?: string | null;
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
  /** Logged as a security event. */
  readonly securityEvent?: boolean;
  /** This computer left: every mesh row goes, SSH machines stay. */
  readonly removesMeshRows?: boolean;
}

export const MESH_ERRORS: readonly MeshErrorRow[] = [
  {
    code: 'not_granted',
    title: 'Not allowed on <name>',
    message: '<op> needs a grant from an admin.',
    offline: false,
    retry: 'none',
    action: null,
    grantable: true,
  },
  {
    code: 'REVOKED',
    title: 'Removed from the mesh',
    message: '<name> no longer accepts this computer.',
    offline: true,
    retry: 'none',
    action: { kind: 'ask_admin', label: 'Ask an admin to re-add this computer' },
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
    message: 'The computer that answered is not <name>.',
    offline: true,
    retry: 'policy_apply',
    action: null,
    securityEvent: true,
  },
  {
    code: 'PEER_VERSION',
    title: '<name> runs an older PurePoint',
    message: '<name> needs a newer PurePoint to work with this computer.',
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
  },
  {
    code: 'NOT_IN_MESH',
    title: 'Not in a mesh',
    message: 'This computer left the mesh.',
    offline: true,
    retry: 'none',
    action: null,
    removesMeshRows: true,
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
  const name = present(computerName) ?? present(detail?.member_id) ?? 'the other computer';
  const op = present(detail?.op) ?? 'This action';
  const fill = (text: string) => text.replaceAll('<name>', name).replaceAll('<op>', op);
  let action = row.action;
  if (row.grantable === true) {
    const hint = present(detail?.grant_hint);
    action =
      hint === null
        ? { kind: 'ask_admin', label: 'Ask an admin' }
        : { kind: 'grant', label: 'Grant…', copy: hint };
  }
  return {
    title: fill(row.title),
    message: fill(row.message),
    action,
    offline: row.offline,
    retry: row.retry,
  };
}
