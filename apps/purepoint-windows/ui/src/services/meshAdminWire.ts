// What the daemon half (#738) adds to the protocol for admins, until its generated types are here:
// delete this file then and use those (`Request`, `Response`, `MeshSummary`, `MeshAdmin`,
// `MeshAdminError`, `MeshPolicyConflict`, `MeshMemberState`, `PendingMember`, `MeshFrame`). The fields follow the plan's section 9.

export type MeshAdminWireRequest =
  | { type: 'mesh_add_admin'; member: string; anyway?: boolean }
  | { type: 'mesh_admin_check' }
  | { type: 'mesh_stop_admin'; member: string }
  | { type: 'mesh_approve'; member: string; admin?: boolean; anyway?: boolean }
  | { type: 'mesh_recover'; recovery_key: string; keep?: string[]; drop?: string[] }
  | {
      type: 'mesh_revoke';
      member: string;
      recovery_key?: string | null;
      keep?: string[];
      drop?: string[];
    };

/** `mesh_policy_result` after an approval whose admin step failed, as `mesh_add_admin` would say it. */
export interface MeshApprovedWire {
  readonly admin_error?: {
    readonly code: string;
    readonly message: string;
    readonly detail?: unknown;
  };
}

/** `mesh_status`: who is an admin, and what this machine can do. */
export interface MeshStatusAdminsWire {
  readonly admins?: unknown;
  readonly mesh?: { readonly founding?: unknown; readonly root_key?: unknown } | null;
  /** With `recovery`, the admins only the other side has. */
  readonly policy_conflict?: { readonly admins?: unknown };
}

/** On a member's state and on a waiting join. */
export interface NeedsUpdateWire {
  readonly needs_update?: boolean;
}
