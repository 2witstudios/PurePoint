// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarView.swift (WIN-7.2).
//
// The sidebar column: the outline (Machines, then Projects) and the footer.

import { useStore } from 'zustand';
import type { SidebarSelection } from '../../model/sidebarItem.ts';
import { Icon } from '../../theme/Icon.tsx';
import { MemberAdminSheet } from '../settings/MemberAdminSheet.tsx';
import { useAppState } from '../shell/appContext.ts';
import { SidebarFooter } from './SidebarFooter.tsx';
import { RemoteFolderPicker } from './RemoteFolderPicker.tsx';
import { ConnectionLogDialog } from './ConnectionLogDialog.tsx';
import { PublishProjectSheet } from './PublishProjectSheet.tsx';
import { OpenAtComputerSheet } from './OpenAtComputerSheet.tsx';
import { cloneRemoteUrl } from '../../model/openAtComputer.ts';
import { useMachineSheets } from './machineSheets.ts';
import { SidebarOutlineView } from './SidebarOutlineView.tsx';
import type {
  SidebarExpansionStoreApi,
  SidebarSelectOptions,
} from './SidebarOutlineViewController.tsx';
import './sidebar.css';

export interface SidebarViewProps {
  readonly selection: SidebarSelection | null;
  /** The Agents & skills page is open: its icon is marked, and no row looks selected. */
  readonly libraryShown?: boolean;
  readonly onSelectionChange: (
    selection: SidebarSelection | null,
    options?: SidebarSelectOptions,
  ) => void;
  readonly rail?: boolean;
  readonly onOpenProjects?: () => void;
  readonly expansionStore?: SidebarExpansionStoreApi;
}

export function SidebarView({
  selection,
  libraryShown = false,
  onSelectionChange,
  expansionStore,
  rail = false,
  onOpenProjects,
}: SidebarViewProps) {
  const shownSelection = libraryShown ? null : selection;
  return (
    <nav className="sidebar-view" aria-label="Sidebar" data-rail={rail}>
      {rail ? (
        <button
          className="sidebar-projects-button"
          type="button"
          title="Open Projects"
          aria-label="Open Projects"
          data-current={shownSelection !== null}
          onClick={onOpenProjects}
        >
          <Icon name="folder" size={16} />
        </button>
      ) : (
        <SidebarOutlineView
          selection={shownSelection}
          onSelectionChange={onSelectionChange}
          {...(expansionStore === undefined ? {} : { expansionStore })}
        />
      )}

      <SidebarFooter selection={selection} libraryShown={libraryShown} />
      <MachineSheets />
    </nav>
  );
}

/**
 * The remote folder picker, a connection log, Publish… and a machine's Rename… or Remove from
 * mesh…, when one is up (WIN-8.14, MESH-PROJ.3).
 */
function MachineSheets() {
  const app = useAppState();
  const pickerMachineId = useMachineSheets((state) => state.folderPickerMachineId);
  const homeScope = useMachineSheets((state) => state.folderPickerHomeScope);
  const logMachineId = useMachineSheets((state) => state.connectionLogMachineId);
  const publishProjectId = useMachineSheets((state) => state.publishProjectId);
  const openAt = useMachineSheets((state) => state.openAt);
  const member = useMachineSheets((state) => state.member);
  const machines = useStore(app.store, (state) => state.machines);
  const publishProject = publishProjectId === null ? null : app.projectState(publishProjectId);
  const publishGroup =
    publishProject === null
      ? undefined
      : app.projectGroups.find((group) =>
          group.checkouts.some((checkout) => checkout.project.projectId === publishProjectId),
        );
  const publishCheckout = publishGroup?.checkouts.find(
    (checkout) => checkout.project.projectId === publishProjectId,
  );
  const openAtGroup =
    openAt === null ? undefined : app.projectGroups.find((group) => group.id === openAt.groupId);
  const openAtRemote = openAtGroup === undefined ? null : cloneRemoteUrl(openAtGroup);
  const openAtTarget =
    openAt === null || openAtGroup === undefined
      ? undefined
      : app.openAtTargets(openAtGroup).find((target) => target.machineId === openAt.machineId);
  const pickerMachine =
    pickerMachineId === null
      ? undefined
      : machines.find((machine) => machine.machine.id === pickerMachineId);
  const logMachine =
    logMachineId === null
      ? undefined
      : machines.find((machine) => machine.machine.id === logMachineId);
  return (
    <>
      {pickerMachine !== undefined && (
        <RemoteFolderPicker
          key={pickerMachine.machine.id}
          machine={pickerMachine}
          homeScope={homeScope}
          onDismiss={() => {
            useMachineSheets.getState().openFolderPicker(null);
          }}
        />
      )}
      {publishProject !== null && publishGroup !== undefined && publishCheckout !== undefined && (
        <PublishProjectSheet
          key={publishProject.projectId}
          projectName={publishGroup.name}
          projectRoot={publishProject.projectRoot}
          computer={publishCheckout.location.name}
          currentBranch={publishProject.identity?.currentBranch ?? null}
          publish={(request) => app.publishProject(publishProject, request)}
          onDismiss={() => {
            useMachineSheets.getState().openPublishProject(null);
          }}
        />
      )}
      {openAt !== null &&
        openAtGroup !== undefined &&
        openAtRemote !== null &&
        openAtTarget !== undefined && (
          <OpenAtComputerSheet
            key={`${openAtGroup.id}@${openAtTarget.machineId ?? 'local'}`}
            projectName={openAtGroup.name}
            computer={openAtTarget.name}
            remoteUrl={openAtRemote}
            suggest={() => app.suggestCloneDir(openAtTarget.machineId, openAtRemote)}
            clone={(destDir, requestId, onProgress) =>
              app.cloneProject(openAtTarget.machineId, openAtRemote, destDir, requestId, onProgress)
            }
            cancel={(requestId) => app.cancelClone(openAtTarget.machineId, requestId)}
            onDismiss={() => {
              useMachineSheets.getState().openOpenAt(null);
            }}
          />
        )}
      {member !== null && (
        <MemberAdminSheet
          sheet={member}
          mesh={app.mesh}
          onShow={(sheet) => {
            useMachineSheets.getState().openMember(sheet);
          }}
          onFailure={(message) => {
            app.showError(message);
          }}
        />
      )}
      {logMachine !== undefined && (
        <ConnectionLogDialog
          key={logMachine.machine.id}
          machine={logMachine}
          onDismiss={() => {
            useMachineSheets.getState().openConnectionLog(null);
          }}
        />
      )}
    </>
  );
}
