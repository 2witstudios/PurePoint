// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineView.swift (WIN-7.2).
//
// Bridges the app's state (projects, machines, the workspace registry) to the outline controller:
// Swift's `NSViewControllerRepresentable`, whose `updateNSViewController` hands the controller the
// canonical workspace list and rebuilds the tree. Here the stores are subscribed to and every
// change re-renders the controller, which rebuilds only when what the rows show has changed.

import { useCallback, useMemo, useState } from 'react';
import { createStore, useStore } from 'zustand';
import type { MachineSnapshot, SidebarSelection } from '../../model/sidebarItem.ts';
import type { SidebarMenuContext } from '../../model/sidebarMenu.ts';
import { filteredGroups, resolvedLocationFilter } from '../../model/projectGroup.ts';
import { LOCAL_COMPUTER_NAME } from '../../model/sidebarOutline.ts';
import {
  meshIsAdmin,
  refusalMessage,
  rosterName,
  sidebarMachines,
} from '../../model/meshMachines.ts';
import {
  type MeshGrantDraft,
  meshActionGate,
  meshGrantDraft,
  meshGrantDraftTexts,
} from '../../model/meshGrants.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import type { WorkspaceRegistryState } from '../../state/workspaceRegistry.ts';
import { useSidebarLocationFilterStore } from '../../state/sidebarLocationFilterStore.ts';
import { useAppState } from '../shell/appContext.ts';
import {
  type SidebarExpansionStoreApi,
  type SidebarSelectOptions,
  SidebarOutlineViewController,
} from './SidebarOutlineViewController.tsx';
import { SidebarConfirmationDialog } from './SidebarOutlineViewController.tsx';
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
  /**
   * This computer's mesh (default: the app's follower): each mesh computer's effective grants, and
   * the roster and admin requests behind Grant… on a refusal.
   */
  readonly mesh?: Pick<MeshFollower, 'store' | 'adminRequests'>;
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
  const roster = useStore(mesh.store, (state) => state.roster);
  // Grant… on a refusal (ruling 17): the drafted grant, waiting for the admin's confirmation.
  const [drafting, setDrafting] = useState<{
    readonly machineId: string;
    readonly draft: MeshGrantDraft;
  } | null>(null);
  const projects = useStore(app.store, (state) => state.projects);
  const machines = useStore(app.store, (state) => state.machines);
  const order = useStore(app.store, (state) => state.projectGroupOrder);
  const localHealth = useStore(app.store, (state) => state.localDaemonHealth);
  const filter = useSidebarLocationFilterStore((state) => state.filter);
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
    name: LOCAL_COMPUTER_NAME,
    sshHost: '',
    isLocal: true,
    localHealth,
    state: { kind: 'connected', daemon: { kind: 'running' } },
    statusText: 'This computer',
    actionError: null,
    isStartingDaemon: false,
    hiddenProjectCount: 0,
    hiddenCountRevision: 0,
    hasLoadedProjects: true,
    projects: projectSnapshots,
    home: app.localHome?.snapshot() ?? null,
  };
  // R14: an SSH machine that is a listed mesh computer shows once, as the mesh computer.
  const shown = sidebarMachines(machines);
  const machineSnapshots = [local, ...shown.map((machine) => machine.snapshot())];

  // The grant a machine's refusal drafts, on an admin; null otherwise.
  const draftFor = useCallback(
    (machineId: string): MeshGrantDraft | null => {
      if (!meshIsAdmin(roster)) return null;
      const refusal = machines.find((m) => m.machine.id === machineId)?.actionRefusal ?? null;
      return refusal === null
        ? null
        : meshGrantDraft(refusal.code, refusal.detail, roster?.thisMember ?? null);
    },
    [machines, roster],
  );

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
      isPointGuardFolder: (root) => app.isPointGuardFolder(root),
      openAtTargets: (group) => app.openAtTargets(group),
      // Move Up/Down steps among the projects the location filter shows.
      projectGroupIds: () =>
        filteredGroups(
          app.projectGroups,
          resolvedLocationFilter(
            filter,
            sidebarMachines(machines).map((machine) => machine.machine.id),
          ),
        ).map((group) => group.id),
      meshActionGate: (machineId, action, projectKey) => {
        const machine = machines.find((candidate) => candidate.machine.id === machineId);
        if (machine?.machine.kind !== 'mesh') return null;
        const identity =
          projectKey === null ? null : (app.projectState(projectKey)?.snapshot().identity ?? null);
        return meshActionGate(
          grants.get(machineId) ?? null,
          action,
          machine.machine.name,
          identity?.projectId ?? null,
        );
      },
      meshGrantOffer: (machineId) => draftFor(machineId) !== null,
      unsavedFileNames: (project) => {
        const state = app.projectState(project.projectId);
        const machine = machines.find((m) => m.machine.id === state?.machineId);
        return state === null ? [] : (machine?.unsavedFileNamesIn?.(state) ?? []);
      },
    }),
    [app, machines, filter, grants, draftFor],
  );

  const draftWords =
    drafting === null
      ? null
      : meshGrantDraftTexts(
          drafting.draft,
          rosterName(roster, drafting.draft.grant.to) ??
            machines.find((m) => m.machine.id === drafting.machineId)?.machine.name ??
            drafting.draft.grant.to,
        );

  return (
    <>
      <SidebarOutlineViewController
        projects={[]}
        machines={machineSnapshots}
        workspacesByProject={workspacesByProject}
        activeWorkspaceId={activeWorkspaceId}
        selection={selection}
        menuContext={menuContext}
        order={order}
        filter={filter}
        {...(expansionStore === undefined ? {} : { expansionStore })}
        {...callbacks}
        onGrantRefusal={(machineId) => {
          const draft = draftFor(machineId);
          if (draft !== null) setDrafting({ machineId, draft });
        }}
      />
      {drafting !== null && draftWords !== null && (
        <SidebarConfirmationDialog
          confirmation={{
            title: draftWords.title,
            message: draftWords.message,
            confirmTitle: draftWords.confirm,
          }}
          onConfirm={() => {
            const { machineId, draft } = drafting;
            setDrafting(null);
            void mesh.adminRequests([draft.request]).then((refusal) => {
              const machine = machines.find((m) => m.machine.id === machineId);
              if (machine === undefined) return;
              // Signed: the refused action can be tried again; refused: say why, as the others do.
              machine.actionError =
                refusal === null
                  ? null
                  : refusalMessage(refusal, machine.machine.name, mesh.store.getState().roster);
            });
          }}
          onCancel={() => {
            setDrafting(null);
          }}
        />
      )}
    </>
  );
}
