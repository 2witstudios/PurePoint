// Port of apps/purepoint-macos/purepoint-macos/ContentView.swift (WIN-7.1).
//
// The window: a flush sidebar column and the detail, both running the full window height under a
// transparent title bar band (WindowChrome) that holds the menu bar, the sidebar toggle and the
// caption buttons. The sidebar is resizable (its width persists, sidebarWidth.ts); the banners
// overlay the top; Settings overlays everything. Layout is CSS (layout.css), which replaces the
// Mac's Auto Layout helper (Services/NSView+Constraints.swift).
//
// Differences from Swift:
// - Point Guard's working directory (`pointGuardService`) is WIN-9.x, and the session's workspace
//   restore (`pendingSelectWorkspaceId`) is not selected here yet. A spawn's workspace is selected
//   once the manifest delivers it (`pendingSelectAgentId`), as on the Mac.
// - Agent signals (WIN-7.7) are projected by `startAgentSignals` (bootstrap), not a view task;
//   the shell only consumes `pendingSignalDestination`.
// - Every shortcut runs through `startHotkeyMonitor` (services/hotkeys.ts, WIN-7.6), menu
//   commands included: the Mac's menus handle theirs and `HotkeyMonitor` the rest.
import { type CSSProperties, useCallback, useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import { type SidebarSelection, selection as sidebarSelection } from '../../model/sidebarItem.ts';
import { isPointGuard } from '../../model/workspace.ts';
import type { AppState } from '../../state/appState.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { SIDEBAR_KEY, useSidebarVisibilityStore } from '../../state/sidebarVisibilityStore.ts';
import { Icon } from '../../theme/Icon.tsx';
import { startHotkeyMonitor } from '../../services/hotkeys.ts';
import { runWindowAction } from '../../services/windowChrome.ts';
import { DetailView } from '../detail/DetailView.tsx';
import { SettingsView } from '../settings/SettingsView.tsx';
import { SidebarView } from '../sidebar/SidebarView.tsx';
import { createPaneActions } from '../panegrid/paneCommands.ts';
import {
  TabCloseConfirmationDialog,
  closeConfirmationSource,
} from '../panegrid/tabCloseConfirmation.tsx';
import { useAppState } from './appContext.ts';
import { type AppCommand, createAppActions } from './appCommands.ts';
import { appLifecycleHooks } from '../../services/appLifecycle.ts';
import { MenuBar } from './MenuBar.tsx';
import { CommandPaletteHost } from '../palette/CommandPalettePanel.tsx';
import { showNewAgentPalette } from '../palette/openPalette.ts';
import { ShellBanners } from './ShellBanners.tsx';
import { UpdateDialog } from './UpdateDialog.tsx';
import { canCheckForUpdates } from '../../services/updater.ts';
import { checkForUpdates, useUpdaterStore } from '../../state/updaterStore.ts';
import {
  SIDEBAR_IDEAL_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  useSidebarWidthStore,
} from './sidebarWidth.ts';
import {
  CAPTION_BUTTONS_WIDTH,
  TITLE_BAR_HEIGHT,
  type TitlebarClearance,
  TitlebarClearanceProvider,
} from './TitlebarClearance.tsx';
import { WindowChrome } from './WindowChrome.tsx';
import './layout.css';

const CLEARANCE: TitlebarClearance = { trailing: CAPTION_BUTTONS_WIDTH, height: TITLE_BAR_HEIGHT };
/** Arrow keys on the resize handle move the sidebar edge this far. */
const KEYBOARD_RESIZE_STEP = 10;

/** Keeps a drag's pointer on the handle; jsdom (tests) has no pointer capture. */
function capturePointer(element: Element, pointerId: number, capture: boolean): void {
  try {
    if (capture) element.setPointerCapture(pointerId);
    else element.releasePointerCapture(pointerId);
  } catch {
    // Not supported, or the pointer is already gone.
  }
}

/** Swift `.onChange(of: selection)`: the active project, and the workspace on screen. */
function followSelection(app: AppState, selection: SidebarSelection | null): void {
  app.updateActiveProject(selection);
  const registry = app.registry;
  if (selection?.kind === 'nav' && selection.item === 'dashboard') {
    app.activatePointGuardWorkspace();
  } else if (registry !== null) {
    if (selection?.kind === 'workspace') registry.activate(selection.id);
    else registry.activeWorkspaceId = null;
  }
}

/** The drag handle between the sidebar and the detail. */
export function SidebarResizer({ store = useSidebarWidthStore }) {
  const width = useStore(store, (state) => state.width);
  const drag = useRef<{ startX: number; startWidth: number } | null>(null);

  return (
    <div
      className="sidebar-resizer"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      aria-valuemin={SIDEBAR_MIN_WIDTH}
      aria-valuemax={SIDEBAR_MAX_WIDTH}
      aria-valuenow={width}
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        drag.current = { startX: event.clientX, startWidth: store.getState().width };
        capturePointer(event.currentTarget, event.pointerId, true);
      }}
      onPointerMove={(event) => {
        const start = drag.current;
        if (start === null) return;
        store.getState().preview(start.startWidth + event.clientX - start.startX);
      }}
      onPointerUp={(event) => {
        const start = drag.current;
        if (start === null) return;
        drag.current = null;
        capturePointer(event.currentTarget, event.pointerId, false);
        store.getState().commit(start.startWidth + event.clientX - start.startX);
      }}
      onPointerCancel={() => {
        if (drag.current === null) return;
        drag.current = null;
        store.getState().commit(store.getState().width);
      }}
      onDoubleClick={() => {
        store.getState().commit(SIDEBAR_IDEAL_WIDTH);
      }}
      onKeyDown={(event) => {
        const current = store.getState().width;
        const next =
          event.key === 'ArrowLeft'
            ? current - KEYBOARD_RESIZE_STEP
            : event.key === 'ArrowRight'
              ? current + KEYBOARD_RESIZE_STEP
              : event.key === 'Home'
                ? SIDEBAR_MIN_WIDTH
                : event.key === 'End'
                  ? SIDEBAR_MAX_WIDTH
                  : null;
        if (next === null) return;
        event.preventDefault();
        store.getState().commit(next);
      }}
    />
  );
}

/** Settings as an overlay (Swift `appState.showSettings`); the screen is views/settings (WIN-8.11). */
function SettingsOverlay({ app, onClose }: { app: AppState; onClose: () => void }) {
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    panel.current?.focus();
  }, []);
  // Esc closes Settings wherever focus is (a saving field can drop it to the body). The hotkey
  // recorder takes its keys in the capture phase first, so Esc there only cancels the recording.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.stopPropagation();
      onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [onClose]);
  return (
    <div
      className="settings-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        className="settings-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        tabIndex={-1}
        ref={panel}
      >
        <SettingsView app={app} />
      </div>
    </div>
  );
}

function closeWindow(): void {
  try {
    runWindowAction('close');
  } catch (error) {
    console.error('PurePoint: window close failed', error);
  }
}

export function ContentView() {
  const app = useAppState();
  const sidebarShown = useSidebarVisibilityStore((state) => state.sidebarShown);
  const sidebarWidth = useSidebarWidthStore((state) => state.width);
  const showSettings = useStore(app.store, (state) => state.showSettings);
  const updatesCanCheck = useUpdaterStore((state) => canCheckForUpdates(state.status));
  const [selection, setSelection] = useState<SidebarSelection | null>(() =>
    sidebarSelection.nav('dashboard'),
  );
  const sidebarRef = useRef<HTMLElement>(null);
  const detailRef = useRef<HTMLElement>(null);
  /** A focus request that arrived while the sidebar was hidden. */
  const sidebarFocusPending = useRef(false);

  useEffect(() => {
    if (sidebarShown && sidebarFocusPending.current) {
      sidebarFocusPending.current = false;
      sidebarRef.current?.focus();
    }
  }, [sidebarShown]);

  useEffect(() => {
    followSelection(app, selection);
  }, [app, selection]);

  // A workspace row picks that workspace's pane grid; Ctrl+click has nothing to add to it.
  const select = useCallback(
    (next: SidebarSelection | null) => {
      app.rememberWorktreeSelection(next);
      setSelection(next);
    },
    [app],
  );

  // A workspace that closed (its last tab went) falls back to the dashboard, as the Mac's
  // `workspacesByProject` observer does.
  useEffect(() => {
    const registry = app.registry;
    if (registry === null || selection?.kind !== 'workspace') return;
    const check = () => {
      if (registry.workspace(selection.id) === null) select(sidebarSelection.nav('dashboard'));
    };
    return registry.store.subscribe(check);
  }, [app, select, selection]);

  useEffect(() => {
    const selectPending = () => {
      const pending = app.store.getState().pendingWorktreeDestination;
      const destination = pending ?? app.takeRestorableWorktreeDestination();
      if (destination === null) return;
      select(sidebarSelection.worktree(destination.worktreeId, destination.projectId));
      if (pending !== null) app.setPendingWorktreeDestination(null);
    };
    const unsubscribe = app.store.subscribe(selectPending);
    selectPending();
    return unsubscribe;
  }, [app, select]);

  // Swift `selectPendingAgentIfReady`: a just-spawned agent's workspace becomes the selection
  // once the manifest lands and reconcile gives it one.
  useEffect(() => {
    let clearFocus: ReturnType<typeof setTimeout> | undefined;
    const check = () => {
      const agentId = app.store.getState().pendingSelectAgentId;
      const registry = app.registry;
      if (agentId === null || registry === null) return;
      const workspaceId = registry.workspaceIdForAgent(agentId);
      if (workspaceId === null) return;
      app.setPendingSelectAgentId(null);
      app.setPendingFocusAgentId(agentId);
      const workspace = registry.workspace(workspaceId);
      select(
        workspace !== null && isPointGuard(workspace)
          ? sidebarSelection.nav('dashboard')
          : sidebarSelection.workspace(workspaceId),
      );
      clearTimeout(clearFocus);
      clearFocus = setTimeout(() => {
        app.setPendingFocusAgentId(null);
      }, 500);
    };
    const unsubscribeApp = app.store.subscribe(check);
    const unsubscribeRegistry = app.registry?.store.subscribe(check);
    return () => {
      clearTimeout(clearFocus);
      unsubscribeApp();
      unsubscribeRegistry?.();
    };
  }, [app, select]);

  // Swift `.onChange(of: appState.pendingSignalDestination)` → `selectSignalDestination` (WIN-7.7):
  // a notification's agent becomes the selection, its tab selected and its pane focused.
  useEffect(
    () =>
      app.store.subscribe((state) => {
        if (state.pendingSignalDestination === null) return;
        const target = app.takeSignalDestination();
        if (target === null) return;
        const workspace = app.registry?.workspace(target.workspaceId) ?? null;
        const next =
          workspace !== null && isPointGuard(workspace)
            ? sidebarSelection.nav('dashboard')
            : sidebarSelection.workspace(target.workspaceId);
        // takeSignalDestination already selected the agent's tab and focused its pane.
        select(next);
      }),
    [app, select],
  );

  const runCommand = useCallback(
    (command: AppCommand) => {
      const actions = createAppActions({
        selectNav: (item) => {
          select(sidebarSelection.nav(item));
        },
        toggleSidebar: (action) => {
          useSidebarVisibilityStore.getState().toggleFor(action);
        },
        showSettings: () => {
          app.setShowSettings(true);
        },
        openProject: () => {
          appLifecycleHooks.openProject(app);
        },
        focusSidebar: () => {
          const visibility = useSidebarVisibilityStore.getState();
          if (visibility.sidebarShown) {
            sidebarRef.current?.focus();
          } else {
            // The column mounts when it reappears; focus it then.
            sidebarFocusPending.current = true;
            visibility.toggle(SIDEBAR_KEY);
          }
        },
        focusContent: () => {
          detailRef.current?.focus();
        },
        closeWindow,
        newAgent: () => {
          showNewAgentPalette(app);
        },
        checkForUpdates: () => {
          void checkForUpdates();
        },
        ...(app.registry === null
          ? {}
          : { pane: createPaneActions(app.registry, closeConfirmationSource(app)) }),
      });
      actions[command]();
    },
    [app, select],
  );

  // Every shortcut, from the key binding store (Swift `HotkeyMonitor`, services/hotkeys.ts).
  useEffect(
    () =>
      startHotkeyMonitor({
        bindings: () => useKeyBindingStore.getState(),
        run: runCommand,
      }),
    [runCommand],
  );

  const style = { '--sidebar-width': `${String(sidebarWidth)}px` } as CSSProperties;

  return (
    <TitlebarClearanceProvider value={CLEARANCE}>
      <div className="shell" style={style} data-sidebar-shown={sidebarShown}>
        {sidebarShown && (
          <>
            <aside className="sidebar-column" ref={sidebarRef} tabIndex={-1}>
              <SidebarView selection={selection} onSelectionChange={select} />
            </aside>
            <SidebarResizer />
          </>
        )}
        <main className="detail-column" ref={detailRef} tabIndex={-1}>
          <DetailView selection={selection} />
        </main>
        <WindowChrome>
          <MenuBar
            onCommand={runCommand}
            isDisabled={(command) => command === 'checkForUpdates' && !updatesCanCheck}
          />
          <button
            type="button"
            className="title-bar-button"
            data-chrome-interactive
            aria-label={sidebarShown ? 'Hide Sidebar' : 'Show Sidebar'}
            title={sidebarShown ? 'Hide Sidebar' : 'Show Sidebar'}
            onClick={() => {
              runCommand('toggleSidebar');
            }}
          >
            <Icon name="sidebar.left" />
          </button>
        </WindowChrome>
        <ShellBanners />
        <TabCloseConfirmationDialog />
        <CommandPaletteHost />
        {showSettings && (
          <SettingsOverlay
            app={app}
            onClose={() => {
              app.setShowSettings(false);
            }}
          />
        )}
        <UpdateDialog />
      </div>
    </TitlebarClearanceProvider>
  );
}
