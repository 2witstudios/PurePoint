// Rename… and Remove from mesh… for a member of the mesh, wherever they are chosen: Settings ›
// Machines & devices, and a machine's row in the sidebar. This PC's daemon signs both, so the
// member itself can be offline. Removing an admin takes the recovery key, which is asked for once
// the daemon says so.
import type { MeshFollower } from '../../services/meshStream.ts';
import { MESH_ADMIN_TEXTS, RECOVERY_KEY_NEEDED, meshAdminText } from '../../model/meshGrants.ts';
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
  /** The daemon refused to remove it. A refused rename shows in its own dialog. */
  onFailure: (message: string) => void;
  /** A removal was sent, then answered. */
  onBusy?: (busy: boolean) => void;
}) {
  const { id, name } = sheet;
  const close = () => {
    onShow(null);
  };
  const remove = async (recoveryKey?: string) => {
    close();
    onBusy?.(true);
    const refusal = await mesh.adminRequests([
      {
        type: 'mesh_revoke',
        member: id,
        ...(recoveryKey === undefined ? {} : { recovery_key: recoveryKey }),
      },
    ]);
    onBusy?.(false);
    if (refusal === null) return;
    if (refusal.code === RECOVERY_KEY_NEEDED && recoveryKey === undefined) {
      onShow({ kind: 'removeAdmin', id, name });
    } else {
      onFailure(refusalMessage(refusal, name, mesh.roster));
    }
  };
  switch (sheet.kind) {
    case 'rename':
      return (
        <MeshRenameDialog
          name={name}
          member={id}
          roster={mesh.roster?.members ?? []}
          onRename={async (next) => {
            const refusal = await mesh.adminRequests([
              { type: 'mesh_rename', member: id, name: next },
            ]);
            if (refusal !== null) return refusalMessage(refusal, name, mesh.roster);
            close();
            return null;
          }}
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
          onSubmit={(recoveryKey) => void remove(recoveryKey)}
          onCancel={close}
        />
      );
  }
}
