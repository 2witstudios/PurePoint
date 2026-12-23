// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineView.swift (WIN-7.2).
//
// Bridges the app's state (projects, machines, the workspace registry) to the outline controller:
// Swift's `NSViewControllerRepresentable`, whose `updateNSViewController` hands the controller the
// canonical workspace list and rebuilds the tree. Here the stores are subscribed to and every
// change re-renders the controller, which rebuilds only when what the rows show has changed.

import { useMemo } from 'react';
import { createStore, useStore } from 'zustand';
import type { MachineSnapshot, SidebarSelection } from '../../model/sidebarItem.ts';
import type { SidebarMenuContext } from '../../model/sidebarMenu.ts';
import { localMachineName } from '../../model/meshName.ts';
import { meshIsAdmin } from '../../model/meshMachines.ts';
import { hostNameStore } from '../../services/hostName.ts';
import { meshActionGate } from '../../model/meshGrants.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import type { WorkspaceRegistryState } from '../../state/workspaceRegistry.ts';
import { useAppState } from '../shell/appContext.ts';
import {
  type SidebarExpansionStoreApi,
  type SidebarSelectOptions,
  SidebarOutlineViewController,
} from './SidebarOutlineViewController.tsx';
import { wireCallbacks } from './sidebarOutlineViewCallbacks.ts';

/** Stands in for the registry's store while the app has none. */
const NO_REGISTRY = createStore<WorkspaceRegistryState>()(() => ({
  workspacesByProject: {},
  activeWorkspaceId: null,
  pendingPaletteSurfaceId: null,
  layoutErrorsByProject: {},
}));

export interface SidebarOutlineViewProps {
  readonly selection: SidebarSelection | null;
  readonly onSelectionChange: (
    selection: SidebarSelection | null,
    options?: SidebarSelectOptions,
  ) => void;
  readonly expansionStore?: SidebarExpansionStoreApi;
  /** This computer's mesh (default: the app's follower): each mesh computer's effective grants. */
  readonly mesh?: Pick<MeshFollower, 'store'>;
}

export function SidebarOutlineView({
  selection,
  onSelectionChange,
  expansionStore,
  mesh = sharedMeshFollower(),
}: SidebarOutlineViewProps) {
  const app = useAppState();
  // What this computer may do on each mesh computer (C43): its menus grey out the rest.
  const grants = useStore(mesh.store, (state) => state.grants);
  const projects = useStore(app.store, (state) => state.projects);
  const machines = useStore(app.store, (state) => state.machines);
  const order = useStore(app.store, (state) => state.projectGroupOrder);
  const localHealth = useStore(app.store, (state) => state.localDaemonHealth);
  const meshRoster = useStore(app.meshStore, (state) => state.roster);
  const hostName = useStore(hostNameStore, (state) => state.hostName);
  // Any project's own state (agents, worktrees) or a layout error changing re-renders the rows.
  useStore(app.store, (state) => state.projectRevision);
  const registryStore = app.registry?.store ?? NO_REGISTRY;
  const workspacesByProject = useStore(registryStore, (state) => state.workspacesByProject);
  const activeWorkspaceId = useStore(registryStore, (state) => state.activeWorkspaceId);
  useStore(registryStore, (state) => state.layoutErrorsByProject);

  // Snapshots of the live states: what the sidebar reads from each. The controller compares what
  // they show before it rebuilds anything.
  const projectSnapshots = projects.map((project) => project.snapshot());
  const local: MachineSnapshot = {
    id: 'local',
    name: localMachineName(meshRoster, hostName),
    isLocal: true,
    localHealth,
    state: { kind: 'connected', daemon: { kind: 'running' } },
    statusText: 'This machine',
    actionError: null,
    hiddenProjectCount: 0,
    hiddenCountRevision: 0,
    hasLoadedProjects: true,
    projects: projectSnapshots,
    home: app.localHome?.snapshot() ?? null,
  };
  const machineSnapshots = [local, ...machines.map((machine) => machine.snapshot())];

  const callbacks = useMemo(
    () => wireCallbacks(app, { select: onSelectionChange }),
    [app, onSelectionChange],
  );

  const menuContext = useMemo<SidebarMenuContext>(
    () => ({
      machineName: (project) => {
        const machineId = app.projectState(project.projectId)?.machineId ?? null;
        return machines.find((machine) => machine.machine.id === machineId)?.machine.name ?? null;
      },
      meshMember: (machineId) => {
        const id = machineId ?? meshRoster?.thisMember.toLowerCase();
        const member = meshRoster?.members.find((each) => each.id.toLowerCase() === id);
        if (member === undefined) return null;
        return { id: member.id, name: member.name, byAdmin: meshIsAdmin(meshRoster) };
      },
      openAtTargets: (group) => app.openAtTargets(group),
      projectGroupIds: () => app.projectGroups.map((group) => group.id),
      meshActionGate: (machineId, action, projectKey) => {
        const machine = machines.find((candidate) => candidate.machine.id === machineId);
        if (machine === undefined) return null;
        const identity =
          projectKey === null ? null : (app.projectState(projectKey)?.snapshot().identity ?? null);
        return meshActionGate(
          grants.get(machineId) ?? null,
          action,
          machine.machine.name,
          identity?.projectId ?? null,
        );
      },
      unsavedFileNames: (project) => {
        const state = app.projectState(project.projectId);
        const machine = machines.find((m) => m.machine.id === state?.machineId);
        return state === null ? [] : (machine?.unsavedFileNamesIn?.(state) ?? []);
      },
    }),
    [app, machines, grants, meshRoster],
  );

  return (
    <SidebarOutlineViewController
      projects={[]}
      machines={machineSnapshots}
      workspacesByProject={workspacesByProject}
      activeWorkspaceId={activeWorkspaceId}
      selection={selection}
      menuContext={menuContext}
      order={order}
      {...(expansionStore === undefined ? {} : { expansionStore })}
      {...callbacks}
    />
  );
}
