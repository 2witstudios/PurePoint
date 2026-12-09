// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarFooter.swift (WIN-7.2).
//
// The bar under the outline: Settings, Add device, Open (a project folder) and New (the command palette),
// each with its accelerator from the key binding store.
//
// Differences from Swift:
// - New opens the command palette (views/palette/openPalette.ts) for the active project. Open runs
//   the menu's Open Project command (the folder picker, `appLifecycleHooks.openProject`, WIN-8.15).
// - Add device (the `laptopcomputer.and.iphone` button) opens `AddDeviceSheet` on pairing a phone
//   or tablet, with Computer over SSH beside it, through the machine sheets store, which
//   SidebarView renders (WIN-8.14, LANP-12).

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
import { groupPrimary } from '../../model/projectGroup.ts';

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
    case 'projectGroup': {
      const group = app.projectGroups.find((candidate) => candidate.id === selection.id);
      return (group === undefined ? null : groupPrimary(group)?.projectId) ?? null;
    }
    default:
      return app.projects[0]?.projectId ?? null;
  }
}

function isActivePointGuard(app: AppState): boolean {
  const workspace = app.registry?.activeWorkspace ?? null;
  return workspace !== null && isPointGuard(workspace);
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
        aria-label="Add device"
        title="Add device…"
        onClick={() => {
          useMachineSheets.getState().showAddDevice(true);
        }}
      >
        <Icon name="laptopcomputer.and.iphone" size={14} />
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
        title={`New (${newShortcut})`}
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
