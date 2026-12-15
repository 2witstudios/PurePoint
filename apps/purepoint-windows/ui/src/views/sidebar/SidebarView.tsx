// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarView.swift (WIN-7.2).
//
// The sidebar column: the Point Guard header (which doubles as the Dashboard button), the other
// nav items, the location filter, the project outline (projects, then Computers), and the footer.

import { useStore } from 'zustand';
import {
  type SidebarLocationFilter,
  locationFilterRaw,
  parseLocationFilter,
  resolvedLocationFilter,
} from '../../model/projectGroup.ts';
import { useSidebarLocationFilterStore } from '../../state/sidebarLocationFilterStore.ts';
import {
  SIDEBAR_NAV_ITEMS,
  type SidebarNavItem,
  type SidebarSelection,
  navItemTitle,
  selection as sidebarSelection,
  selectionsEqual,
} from '../../model/sidebarItem.ts';
import type { SfSymbolName } from '../../theme/icons.ts';
import { Icon } from '../../theme/Icon.tsx';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { useAppState } from '../shell/appContext.ts';
import { SidebarFooter } from './SidebarFooter.tsx';
import { AddMachineSheet } from './AddMachineSheet.tsx';
import { AddDeviceSheet } from '../settings/AddDeviceSheet.tsx';
import { pointGuardSessionFor } from '../../state/pointGuardSession.ts';
import { RemoteFolderPicker } from './RemoteFolderPicker.tsx';
import { ConnectionLogDialog } from './ConnectionLogDialog.tsx';
import { PublishProjectSheet } from './PublishProjectSheet.tsx';
import { OpenAtComputerSheet } from './OpenAtComputerSheet.tsx';
import { cloneRemoteUrl } from '../../model/openAtComputer.ts';
import { useMachineSheets } from './machineSheets.ts';
import { SidebarOutlineView } from './SidebarOutlineView.tsx';
import { sidebarMachines } from '../../model/meshMachines.ts';
import type {
  SidebarExpansionStoreApi,
  SidebarSelectOptions,
} from './SidebarOutlineViewController.tsx';
import './sidebar.css';

/** The SF Symbols the nav items draw (Swift `SidebarNavItem.icon`; `NAV_ITEM_ICONS` in Lucide). */
const NAV_SYMBOLS: Record<Exclude<SidebarNavItem, 'dashboard'>, SfSymbolName> = {
  agents: 'cpu',
  schedule: 'calendar',
};

export interface SidebarViewProps {
  readonly selection: SidebarSelection | null;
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
  onSelectionChange,
  expansionStore,
  rail = false,
  onOpenProjects,
}: SidebarViewProps) {
  const dashboard = sidebarSelection.nav('dashboard');

  return (
    <nav className="sidebar-view" aria-label="Sidebar" data-rail={rail}>
      {/* App branding — doubles as the Dashboard button. */}
      <button
        type="button"
        className="sidebar-brand"
        data-testid="sidebar-nav-dashboard"
        aria-label="Point Guard"
        title="Point Guard"
        aria-current={selectionsEqual(selection, dashboard) ? 'page' : undefined}
        onClick={() => {
          onSelectionChange(dashboard);
        }}
      >
        <PurePointLogo size={16} />
        <span>Point Guard</span>
      </button>

      {/* Nav items — fixed, non-scrollable. */}
      <div className="sidebar-nav">
        {SIDEBAR_NAV_ITEMS.filter((item) => item !== 'dashboard').map((item) => {
          const row = sidebarSelection.nav(item);
          return (
            <button
              type="button"
              key={item}
              className="sidebar-nav-button"
              data-testid={`sidebar-nav-${item}`}
              aria-label={navItemTitle(item)}
              title={navItemTitle(item)}
              aria-current={selectionsEqual(selection, row) ? 'page' : undefined}
              onClick={() => {
                onSelectionChange(row);
              }}
            >
              <Icon name={NAV_SYMBOLS[item]} size={14} />
              <span>{navItemTitle(item)}</span>
            </button>
          );
        })}
      </div>

      {rail ? (
        <button
          className="sidebar-nav-button sidebar-projects-button"
          type="button"
          title="Open Projects"
          aria-label="Open Projects"
          data-current={selection !== null && selection.kind !== 'nav'}
          onClick={onOpenProjects}
        >
          <Icon name="folder" size={16} />
        </button>
      ) : (
        <>
          <SidebarLocationFilterMenu />
          <SidebarOutlineView
            selection={selection}
            onSelectionChange={onSelectionChange}
            {...(expansionStore === undefined ? {} : { expansionStore })}
          />
        </>
      )}

      <SidebarFooter selection={selection} />
      <MachineSheets />
    </nav>
  );
}

export interface LocationFilterOption {
  readonly filter: SidebarLocationFilter;
  readonly title: string;
}

/** All Locations, Local, then each computer by name. */
export function locationFilterOptions(
  machines: readonly { readonly id: string; readonly name: string }[],
): LocationFilterOption[] {
  return [
    { filter: { kind: 'all' }, title: 'All Locations' },
    { filter: { kind: 'local' }, title: 'Local' },
    ...[...machines]
      .sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))
      .map((machine) => ({
        filter: { kind: 'machine', id: machine.id } as const,
        title: machine.name,
      })),
  ];
}

/**
 * The location filter in the sidebar header (D-H18): choosing a location shows only the checkouts
 * there; offline ones inside it stay, greyed. With no other computer there is only one location,
 * so it is not shown.
 */
function SidebarLocationFilterMenu() {
  const app = useAppState();
  const machines = sidebarMachines(useStore(app.store, (state) => state.machines));
  // A machine's own state (its daemon's machine id, R14) changing re-renders the menu.
  useStore(app.store, (state) => state.projectRevision);
  const stored = useSidebarLocationFilterStore((state) => state.filter);
  const setFilter = useSidebarLocationFilterStore((state) => state.setFilter);
  if (machines.length === 0) return null;
  const known = machines.map((machine) => ({ id: machine.machine.id, name: machine.machine.name }));
  const filter = resolvedLocationFilter(
    stored,
    known.map((machine) => machine.id),
  );
  const options = locationFilterOptions(known);
  return (
    <label className="sidebar-location-filter" title="Show the checkouts at one location">
      <Icon name="line.3.horizontal.decrease" size={12} />
      <select
        data-testid="sidebar-location-filter"
        aria-label="Location filter"
        value={locationFilterRaw(filter)}
        onChange={(event) => {
          setFilter(parseLocationFilter(event.target.value));
        }}
      >
        {options.map((option) => (
          <option key={locationFilterRaw(option.filter)} value={locationFilterRaw(option.filter)}>
            {option.title}
          </option>
        ))}
      </select>
    </label>
  );
}

/**
 * Add device, Add Machine, the remote folder picker, a connection log and Publish…, when one is up
 * (WIN-8.14, MESH-PROJ.3).
 */
function MachineSheets() {
  const app = useAppState();
  const addMachine = useMachineSheets((state) => state.addMachine);
  const addDevice = useMachineSheets((state) => state.addDevice);
  const pickerMachineId = useMachineSheets((state) => state.folderPickerMachineId);
  const homeScope = useMachineSheets((state) => state.folderPickerHomeScope);
  const logMachineId = useMachineSheets((state) => state.connectionLogMachineId);
  const publishProjectId = useMachineSheets((state) => state.publishProjectId);
  const openAt = useMachineSheets((state) => state.openAt);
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
      {addDevice && (
        <AddDeviceSheet
          service={pointGuardSessionFor(app).service}
          onDismiss={() => {
            useMachineSheets.getState().showAddDevice(false);
          }}
        />
      )}
      {addMachine && (
        <AddMachineSheet
          onDismiss={() => {
            useMachineSheets.getState().showAddMachine(false);
          }}
        />
      )}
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
