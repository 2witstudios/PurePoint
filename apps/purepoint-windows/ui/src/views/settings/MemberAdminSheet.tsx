// Rename… and Remove from mesh… for a member of the mesh, wherever they are chosen: Settings ›
// Machines & devices, and a machine's row in the sidebar. This PC's daemon signs both, so the
// member itself can be offline. Removing an admin the recovery key made takes that key, which is
// asked for once the daemon says so; any other goes without it.
import type { MeshAdminRequest, MeshFollower } from '../../services/meshStream.ts';
import { MESH_ADMIN_TEXTS, RECOVERY_KEY_NEEDED, meshAdminText } from '../../model/meshGrants.ts';
import { adminChoices, adminsForKey, recoveryRefusal, stillHere } from '../../model/meshAdmins.ts';
import { refusalMessage } from '../../model/meshMachines.ts';
import { SidebarConfirmationDialog } from '../sidebar/SidebarOutlineViewController.tsx';
import { MeshRenameDialog, RecoveryKeyDialog } from './MeshDialogs.tsx';
import './settings.css';

/** The step on screen, and the member it is about. */
export interface MemberSheet {
  readonly kind: 'rename' | 'remove' | 'removeAdmin';
  /** Its ID as the roster has it. */
  readonly id: string;
  readonly name: string;
}

export function MemberAdminSheet({
  sheet,
  mesh,
  onShow,
  onFailure,
  onBusy,
}: {
  sheet: MemberSheet;
  mesh: MeshFollower;
  /** Show another step, or close (null). */
  onShow: (sheet: MemberSheet | null) => void;
  /**
   * The daemon refused to remove it (a refused rename or recovery key shows in its own dialog), or
   * what is left to do after the key.
   */
  onFailure: (message: string) => void;
  /** A removal was sent, then answered. */
  onBusy?: (busy: boolean) => void;
}) {
  const { id, name } = sheet;
  const close = () => {
    onShow(null);
  };
  const remove = async () => {
    close();
    onBusy?.(true);
    const refusal = await mesh.adminRequests([{ type: 'mesh_revoke', member: id }]);
    onBusy?.(false);
    if (refusal === null) return;
    if (refusal.code === RECOVERY_KEY_NEEDED) onShow({ kind: 'removeAdmin', id, name });
    else onFailure(refusalMessage(refusal, name, mesh.roster));
  };
  /** Sends what a dialog asked for: why it was refused, shown there, or null with it closed. */
  const send = async (request: MeshAdminRequest) => {
    const refusal = await mesh.adminRequests([request]);
    if (refusal !== null) return refusalMessage(refusal, name, mesh.roster);
    close();
    return null;
  };
  switch (sheet.kind) {
    case 'rename':
      return (
        <MeshRenameDialog
          name={name}
          member={id}
          roster={mesh.roster?.members ?? []}
          onRename={(next) => send({ type: 'mesh_rename', member: id, name: next })}
          onCancel={close}
        />
      );
    case 'remove':
      return (
        <SidebarConfirmationDialog
          confirmation={{
            title: meshAdminText(MESH_ADMIN_TEXTS.removeTitle, name),
            message: meshAdminText(MESH_ADMIN_TEXTS.removeMessage, name),
            confirmTitle: MESH_ADMIN_TEXTS.removeConfirm,
          }}
          onConfirm={() => void remove()}
          onCancel={close}
        />
      );
    case 'removeAdmin':
      return (
        <RecoveryKeyDialog
          title={meshAdminText(MESH_ADMIN_TEXTS.recoveryTitle, name)}
          message={meshAdminText(MESH_ADMIN_TEXTS.recoveryMessage, name)}
          confirm={MESH_ADMIN_TEXTS.recoveryConfirm}
          admins={adminChoices(adminsForKey(mesh.roster), mesh.roster, id)}
          onSubmit={async (recoveryKey, others) => {
            const conflict = mesh.roster?.conflict ?? null;
            const refusal = await mesh.adminRequests([
              { type: 'mesh_revoke', member: id, recovery_key: recoveryKey, ...others },
            ]);
            if (refusal !== null) return recoveryRefusal(refusal, name, mesh.roster, id);
            close();
            // The key settled a conflict too: say whom to remove again.
            const left = stillHere(conflict, mesh.roster);
            if (left.length > 0) onFailure(left.join(' '));
            return null;
          }}
          onCancel={close}
        />
      );
  }
}
