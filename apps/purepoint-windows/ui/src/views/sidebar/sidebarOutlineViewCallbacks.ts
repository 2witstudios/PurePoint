// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineView+Callbacks.swift
// (WIN-7.2).
//
// The sidebar controller's callbacks: what each row action does to the app's state.
//
// Differences from Swift:
// - Callbacks address projects and machines by id; the live `ProjectState` is looked up here.
// - The terminal view cache (`viewCache.remove`) is WIN-7.3; nothing is cached yet to drop.
// - The add buttons open the command palette for the clicked row.
// - Hide on This PC (`onHideProject`) is `AppState.closeProject`, which hides a remote project on
//   this PC only. The terminal view cache drops hidden terminals on its own (WIN-7.3).
// - A remote project's removal error is shown on its machine row.
// - A machine row's add button opens the remote folder picker (WIN-8.14; the Mac adds remote
//   projects from the CLI or another device, the iPad from this picker).

import type { SidebarSelection } from '../../model/sidebarItem.ts';
import type { AppState } from '../../state/appState.ts';
import type { ProjectState } from '../../state/projectState.ts';
import { worktreeConversionNotice } from '../../model/sidebarMenu.ts';
import {
  type CommandPaletteRequest,
  openCommandPalette,
  showMachinePalette,
} from '../palette/openPalette.ts';
import { useMachineSheets } from './machineSheets.ts';
import type {
  SidebarOutlineCallbacks,
  SidebarSelectOptions,
} from './SidebarOutlineViewController.tsx';

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** A project action that failed, on the toast. */
function reportProjectFailure(
  app: AppState,
  project: ProjectState,
  verb: string,
  error: unknown,
): void {
  if (error instanceof Error && error.name === 'AbortError') return;
  // The sidebar has no computer row to hold the error (MESH-ONE): it is shown here.
  app.showError(`Could not ${verb} ${project.projectName}: ${errorMessage(error)}`);
}

export interface WireCallbacksOptions {
  /** The shell's selection binding. */
  readonly select: (selection: SidebarSelection | null, options?: SidebarSelectOptions) => void;
  /** Defaults to the app's command palette. */
  readonly showCommandPalette?: (request: CommandPaletteRequest) => void;
}

/** Swift `SidebarOutlineView.wireCallbacks`. */
export function wireCallbacks(
  app: AppState,
  options: WireCallbacksOptions,
): SidebarOutlineCallbacks {
  const machine = (machineId: string) =>
    app.machines.find((candidate) => candidate.machine.id === machineId);
  const showCommandPalette =
    options.showCommandPalette ??
    ((request: CommandPaletteRequest) => {
      openCommandPalette(app, request);
    });
  return {
    onSelectionChanged: (selection, select) => {
      options.select(selection, select);
    },

    onShowCommandPalette: (projectId, selection, includeWorktree) => {
      showCommandPalette({ projectId, selection, includeWorktree });
    },

    // Closing the row closes everything in it — agent tabs (killed via the registry's
    // onCloseAgent) and file tabs alike — so a workspace of only files can be closed too.
    onKillWorkspace: (_projectId, workspaceId) => {
      app.registry?.closeWorkspace(workspaceId);
    },

    onRenameAgent: (projectId, agentId, name) => {
      app.projectState(projectId)?.renameAgent(agentId, name);
    },

    onDeleteWorktree: (projectId, worktreeId, localOnly) => {
      app.projectState(projectId)?.deleteWorktree(worktreeId, localOnly);
    },

    // The machine's daemon forgets the project, so it leaves every device's sidebar. Its files,
    // including .pu/, stay: adding the folder again brings the project back.
    onRemoveProject: (projectId) => {
      const project = app.projectState(projectId);
      if (project === null) return;
      app.removeProject(project).catch((error: unknown) => {
        if (error instanceof Error && error.name === 'AbortError') return;
        // The sidebar has no computer row to hold the error (MESH-ONE): it is shown here.
        app.showError(`Could not remove ${project.projectName}: ${errorMessage(error)}`);
      });
    },

    // Convert…: what the project's computer would convert, for the confirmation. Already current,
    // the project just reloads.
    onPreviewWorktreeMigration: async (projectId) => {
      const project = app.projectState(projectId);
      if (project === null) return null;
      try {
        const { report } = await app.migrateWorktrees(project, false);
        if (report.alreadyMigrated) return null;
        return { worktreeCount: report.worktrees.length, backup: report.backup };
      } catch (error) {
        reportProjectFailure(app, project, 'convert', error);
        return null;
      }
    },

    onConvertWorktrees: (projectId) => {
      const project = app.projectState(projectId);
      if (project === null) return;
      app.migrateWorktrees(project, true).then(
        ({ recoveryNeeded }) => {
          const notice = worktreeConversionNotice(project.snapshot(), recoveryNeeded, {
            machineName: () => app.machine(project)?.machine.name ?? null,
          });
          if (notice !== null) app.showError(notice);
        },
        (error: unknown) => {
          reportProjectFailure(app, project, 'convert', error);
        },
      );
    },

    onShowMachinePalette: (machineId) => {
      showMachinePalette(app, machineId);
    },

    onKillWorktreeAgents: (projectId, worktreeId) => {
      app.projectState(projectId)?.killWorktreeAgents(worktreeId);
    },

    onKillAllProjectAgents: (projectId) => {
      app.projectState(projectId)?.killAllAgents();
    },

    onHideProject: (projectId) => {
      app.closeProject(projectId);
    },

    onRetryLayout: (projectId) => {
      app.projectState(projectId)?.retryRemoteLayout();
    },

    onStepProjectGroup: (groupId, step) => {
      app.stepProjectGroup(groupId, step);
    },

    onDropProjectGroup: (groupId, before) => {
      app.moveProjectGroupBefore(groupId, before);
    },

    onConnectMachine: (machineId) => {
      machine(machineId)?.connect();
    },

    onManageMachine: (sheet) => {
      useMachineSheets.getState().openMember(sheet);
    },

    onShowConnectionLog: (machineId) => {
      useMachineSheets.getState().openConnectionLog(machineId);
    },

    onPublishProject: (projectId) => {
      useMachineSheets.getState().openPublishProject(projectId);
    },

    onOpenAtComputer: (groupId, machineId) => {
      useMachineSheets.getState().openOpenAt({ groupId, machineId });
    },
  };
}
