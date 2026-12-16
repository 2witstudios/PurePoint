// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarFooter.swift (WIN-7.2).
//
// The bar under the outline: Settings, Add computer, Open (a project folder) and New (the command palette),
// each with its accelerator from the key binding store.
//
// Differences from Swift:
// - New opens the command palette (views/palette/openPalette.ts) for the active project. Open runs
//   the menu's Open Project command (the folder picker, `appLifecycleHooks.openProject`, WIN-8.15).
// - Add computer (the `laptopcomputer` button) opens the Add Machine sheet through the
//   machine sheets store, which SidebarView renders (WIN-8.14). Phones and tablets join the mesh
//   from Settings › Devices (C46); LANP pairing is gone (C47).

import { useStore } from 'zustand';
import { displayString } from '../../model/keyBinding.ts';
import type { SidebarSelection } from '../../model/sidebarItem.ts';
import type { AppState } from '../../state/appState.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { Icon } from '../../theme/Icon.tsx';
import { isPointGuard } from '../../model/workspace.ts';
import { useAppState } from '../shell/appContext.ts';
import { type CommandPaletteRequest, openCommandPalette } from '../palette/openPalette.ts';
import { appLifecycleHooks } from '../../services/appLifecycle.ts';
import { useMachineSheets } from './machineSheets.ts';

/** The project New opens the palette for (Swift `activeProject`). */
export function footerActiveProjectId(
  app: AppState,
  selection: SidebarSelection | null,
): string | null {
  switch (selection?.kind) {
    case 'workspace': {
      const root = app.registry?.projectRoot(selection.id) ?? null;
      return root === null ? null : (app.projectState(root)?.projectId ?? null);
    }
    case 'worktree':
      return app.projectStateForWorktree(selection.id, selection.projectId)?.projectId ?? null;
    case 'project':
    case 'channel':
      return app.projectState(selection.id)?.projectId ?? null;
    case 'projectGroup':
      // The checkout pinned at selection, never the project's primary now (MESH-TREE.1).
      return app.projectState(selection.checkout)?.projectId ?? null;
    default:
      return app.projects[0]?.projectId ?? null;
  }
}

function isActivePointGuard(app: AppState): boolean {
  const workspace = app.registry?.activeWorkspace ?? null;
  return workspace !== null && isPointGuard(workspace);
}

/** Why New cannot act on a project row's pinned checkout, or null. */
export function footerPinnedReason(
  app: AppState,
  selection: SidebarSelection | null,
): string | null {
  return selection?.kind === 'projectGroup'
    ? app.pinnedCheckoutUnavailableReason(selection.checkout)
    : null;
}

/** Swift `showCommandPalette()`. */
export function showFooterCommandPalette(
  app: AppState,
  selection: SidebarSelection | null,
  open: (request: CommandPaletteRequest) => void = (request) => {
    openCommandPalette(app, request);
  },
): void {
  const onDashboard = selection?.kind === 'nav' && selection.item === 'dashboard';
  if (onDashboard || isActivePointGuard(app)) {
    app.newPointGuardTab();
    return;
  }
  if (footerPinnedReason(app, selection) !== null) return;
  const projectId = footerActiveProjectId(app, selection);
  if (projectId === null) return;
  open({ projectId, selection, includeWorktree: true });
}

export function SidebarFooter({
  selection,
  openPalette,
}: {
  selection: SidebarSelection | null;
  openPalette?: (request: CommandPaletteRequest) => void;
}) {
  const app = useAppState();
  const bindings = useKeyBindingStore((state) => state.bindings);
  const openShortcut = displayString(bindings.openProject);
  const newShortcut = displayString(bindings.newAgent);
  // Re-read when a computer or project changes, so the reason follows them.
  useStore(app.store, (state) => state.projectRevision);
  useStore(app.store, (state) => state.machines);
  useStore(app.store, (state) => state.localDaemonHealth);
  const pinnedReason = footerPinnedReason(app, selection);

  return (
    <div className="sidebar-footer">
      <button
        type="button"
        className="sidebar-footer-button"
        data-action="settings"
        aria-label="Settings"
        title="Settings"
        onClick={() => {
          app.setShowSettings(true);
        }}
      >
        <Icon name="gear" size={14} />
      </button>
      <button
        type="button"
        className="sidebar-footer-button"
        data-action="machine"
        aria-label="Add computer"
        title="Add computer…"
        onClick={() => {
          useMachineSheets.getState().showAddMachine(true);
        }}
      >
        <Icon name="laptopcomputer" size={14} />
      </button>
      <button
        type="button"
        className="sidebar-footer-button"
        aria-label="Open"
        data-action="open"
        title={`Open (${openShortcut})`}
        onClick={() => {
          appLifecycleHooks.openProject(app);
        }}
      >
        <Icon name="folder" size={14} className="sidebar-footer-icon" />
        <span className="sidebar-footer-label">Open</span>
        <span className="sidebar-footer-shortcut">{openShortcut}</span>
      </button>
      <button
        type="button"
        className="sidebar-footer-button"
        aria-label="New"
        data-filled="true"
        disabled={pinnedReason !== null}
        title={pinnedReason ?? `New (${newShortcut})`}
        onClick={() => {
          showFooterCommandPalette(app, selection, openPalette);
        }}
      >
        <Icon name="plus" size={14} className="sidebar-footer-icon" />
        <span className="sidebar-footer-label">New</span>
        <span className="sidebar-footer-shortcut">{newShortcut}</span>
      </button>
    </div>
  );
}
