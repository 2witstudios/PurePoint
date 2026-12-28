// Port of apps/purepoint-macos/purepoint-macos/ContentView.swift (WIN-7.1).
//
// The window: a flush sidebar column and the detail, both running the full window height under a
// transparent title bar band (WindowChrome) that holds the menu bar, the sidebar toggle and the
// caption buttons. The sidebar is resizable (its width persists, sidebarWidth.ts); the banners
// overlay the top; Settings is a dialog over the window, and the Agents & skills page is drawn over
// the detail. What they cover stays mounted (and inert), so terminals keep their size and state and
// never take the focus. Layout is CSS (layout.css), which
// replaces the Mac's Auto Layout helper (Services/NSView+Constraints.swift).
//
// Differences from Swift:
// - The session's workspace restore (`pendingSelectWorkspaceId`) is not selected here yet. A spawn's workspace is selected
//   once the manifest delivers it (`pendingSelectAgentId`), as on the Mac.
// - Agent signals (WIN-7.7) are projected by `startAgentSignals` (bootstrap), not a view task;
//   the shell only consumes `pendingSignalDestination`.
// - Every shortcut runs through `startHotkeyMonitor` (services/hotkeys.ts, WIN-7.6), menu
//   commands included: the Mac's menus handle theirs and `HotkeyMonitor` the rest.
import { type CSSProperties, useCallback, useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import { type SidebarSelection, selection as sidebarSelection } from '../../model/sidebarItem.ts';
import { parseProjectKey } from '../../model/projectKey.ts';
import type { AppState } from '../../state/appState.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { SIDEBAR_KEY, useSidebarVisibilityStore } from '../../state/sidebarVisibilityStore.ts';
import { Icon } from '../../theme/Icon.tsx';
import { startHotkeyMonitor } from '../../services/hotkeys.ts';
import { runWindowAction } from '../../services/windowChrome.ts';
import { DetailView } from '../detail/DetailView.tsx';
import { RecoveryKeySheet } from '../settings/MeshJoinSheets.tsx';
import { WhoseQuestion } from '../settings/WhoseQuestion.tsx';
import { sharedMeshFollower } from '../../services/meshStream.ts';
import { LibraryPageView } from '../library/LibraryPageView.tsx';
import { SettingsView } from '../settings/SettingsView.tsx';
import { SidebarView } from '../sidebar/SidebarView.tsx';
import { NewWorktreeLocationDialog } from '../sidebar/NewWorktreeLocationDialog.tsx';
import { useNewWorktreeDialog } from '../../state/newWorktreeDialog.ts';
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
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_MIN_EXPANDED_WIDTH,
  clampSidebarWidth,
  sidebarCapacity,
  visibleSidebarWidth,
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
  if (registry === null) return;
  if (selection?.kind === 'workspace') registry.activate(selection.id);
  else registry.activeWorkspaceId = null;
}

/** The other machine a selected machine, project or worktree is on; else null. */
function selectedMachine(selection: SidebarSelection | null): string | null {
  switch (selection?.kind) {
    case 'environment':
      return selection.id === 'local' ? null : selection.id;
    case 'projectGroup':
      return parseProjectKey(selection.checkout).machineId;
    case 'project':
      return parseProjectKey(selection.id).machineId;
    case 'worktree':
      return selection.projectId === undefined
        ? null
        : parseProjectKey(selection.projectId).machineId;
    default:
      return null;
  }
}

/** The drag handle between the sidebar and the detail. */
export function SidebarResizer({
  store = useSidebarWidthStore,
  maximum = SIDEBAR_MAX_WIDTH,
  inert = false,
}) {
  const width = useStore(
    store,
    (state) => state.previewWidth ?? visibleSidebarWidth(state.width, maximum),
  );
  const drag = useRef<{ pointerId: number; startX: number; startWidth: number } | null>(null);

  useEffect(
    () => () => {
      if (drag.current !== null) store.getState().preview(null);
    },
    [store],
  );

  function toggleRail() {
    const state = store.getState();
    if (maximum >= SIDEBAR_MIN_EXPANDED_WIDTH)
      state.commit(width === SIDEBAR_MIN_WIDTH ? state.expandedWidth : SIDEBAR_MIN_WIDTH);
  }

  function cancel(pointerId: number) {
    if (drag.current?.pointerId !== pointerId) return;
    drag.current = null;
    store.getState().preview(null);
  }

  return (
    <div
      className="sidebar-resizer"
      inert={inert}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      aria-valuemin={SIDEBAR_MIN_WIDTH}
      aria-valuemax={maximum >= SIDEBAR_MIN_EXPANDED_WIDTH ? maximum : SIDEBAR_MIN_WIDTH}
      aria-valuenow={width}
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0 || drag.current !== null || maximum < SIDEBAR_MIN_EXPANDED_WIDTH)
          return;
        event.preventDefault();
        event.currentTarget.focus({ preventScroll: true });
        drag.current = { pointerId: event.pointerId, startX: event.clientX, startWidth: width };
        capturePointer(event.currentTarget, event.pointerId, true);
      }}
      onPointerMove={(event) => {
        const start = drag.current;
        if (start?.pointerId !== event.pointerId) return;
        const offset = event.clientX - start.startX;
        if (Math.abs(offset) < 2 && store.getState().previewWidth === null) return;
        store.getState().preview(clampSidebarWidth(start.startWidth + offset, maximum));
      }}
      onPointerUp={(event) => {
        const start = drag.current;
        if (start?.pointerId !== event.pointerId) return;
        const offset = event.clientX - start.startX;
        const state = store.getState();
        drag.current = null;
        if (Math.abs(offset) >= 2 || state.previewWidth !== null) {
          state.commit(clampSidebarWidth(start.startWidth + offset, maximum));
        }
        capturePointer(event.currentTarget, event.pointerId, false);
      }}
      onPointerCancel={(event) => {
        cancel(event.pointerId);
      }}
      onLostPointerCapture={(event) => {
        cancel(event.pointerId);
      }}
      onDoubleClick={toggleRail}
      onKeyDown={(event) => {
        const step = event.shiftKey ? 32 : KEYBOARD_RESIZE_STEP;
        const widths: Readonly<Record<string, number>> = {
          ArrowLeft:
            width <= SIDEBAR_MIN_EXPANDED_WIDTH
              ? SIDEBAR_MIN_WIDTH
              : Math.max(SIDEBAR_MIN_EXPANDED_WIDTH, width - step),
          ArrowRight: Math.max(SIDEBAR_MIN_EXPANDED_WIDTH, width + step),
          Home: SIDEBAR_MIN_WIDTH,
          End: maximum,
        };
        if (event.key === 'Enter') toggleRail();
        else if (Object.hasOwn(widths, event.key) && maximum >= SIDEBAR_MIN_EXPANDED_WIDTH) {
          store.getState().commit(clampSidebarWidth(widths[event.key] ?? width, maximum));
        } else return;
        event.preventDefault();
      }}
    />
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
  const shellRef = useRef<HTMLDivElement>(null);
  const [maximum, setMaximum] = useState(SIDEBAR_MAX_WIDTH);
  const sidebarWidth = useSidebarWidthStore(
    (state) => state.previewWidth ?? visibleSidebarWidth(state.width, maximum),
  );
  const isResizing = useSidebarWidthStore((state) => state.previewWidth !== null);
  const sidebarRail = sidebarWidth < 86;
  useEffect(() => {
    const shell = shellRef.current;
    if (shell === null || typeof ResizeObserver === 'undefined') return;
    const update = () => {
      setMaximum(sidebarCapacity(shell.clientWidth));
    };
    const observer = new ResizeObserver(update);
    observer.observe(shell);
    update();
    return () => {
      observer.disconnect();
    };
  }, []);
  const showSettings = useStore(app.store, (state) => state.showSettings);
  const showLibrary = useStore(app.store, (state) => state.showLibrary);
  const updatesCanCheck = useUpdaterStore((state) => canCheckForUpdates(state.status));
  const [selection, setSelection] = useState<SidebarSelection | null>(null);
  const sidebarRef = useRef<HTMLElement>(null);
  const detailRef = useRef<HTMLElement>(null);
  const libraryRef = useRef<HTMLElement>(null);
  /** A focus request that arrived while the sidebar was hidden. */
  const sidebarFocusPending = useRef(false);

  const focusSidebar = useCallback(() => {
    const column = sidebarRef.current;
    (
      column?.querySelector<HTMLElement>('[role="tree"], .sidebar-projects-button') ?? column
    )?.focus();
  }, []);

  const openProjects = useCallback(() => {
    if (maximum < SIDEBAR_MIN_EXPANDED_WIDTH) return;
    sidebarFocusPending.current = true;
    const width = useSidebarWidthStore.getState();
    width.commit(Math.max(200, width.expandedWidth));
  }, [maximum]);

  useEffect(() => {
    if (sidebarShown && sidebarFocusPending.current) {
      sidebarFocusPending.current = false;
      focusSidebar();
    }
  }, [focusSidebar, sidebarShown, sidebarRail]);

  useEffect(() => {
    followSelection(app, selection);
  }, [app, selection]);

  // A selected project row whose project changed ID (published, MESH-PROJ.3) follows it, keeping
  // its pinned checkout: AppState moves its own selection, and this one takes it.
  useEffect(
    () =>
      app.store.subscribe((state) => {
        const moved = state.activeSidebarSelection;
        if (moved?.kind !== 'projectGroup') return;
        setSelection((current) =>
          current?.kind === 'projectGroup' &&
          current.checkout === moved.checkout &&
          current.id !== moved.id
            ? moved
            : current,
        );
      }),
    [app],
  );

  // A workspace row picks that workspace's pane grid; Ctrl+click has nothing to add to it.
  const select = useCallback(
    (next: SidebarSelection | null) => {
      app.rememberWorktreeSelection(next);
      setSelection(next);
    },
    [app],
  );

  // Choosing in the sidebar leaves the Agents & skills page, the row selected behind it included.
  const choose = useCallback(
    (next: SidebarSelection | null) => {
      if (next !== null) app.closeLibrary();
      select(next);
    },
    [app, select],
  );

  // The page takes the keyboard from the workspaces it covers and gives it back to them. Opened
  // from the sidebar, it leaves the keyboard there, on the icon that closes it.
  const libraryWasShown = useRef(showLibrary);
  useEffect(() => {
    if (libraryWasShown.current === showLibrary) return;
    libraryWasShown.current = showLibrary;
    if (sidebarRef.current?.contains(document.activeElement) === true) return;
    (showLibrary ? libraryRef : detailRef).current?.focus();
  }, [showLibrary]);

  // A workspace that closed (its last tab went) leaves nothing selected, as the Mac's
  // `workspacesByProject` observer does.
  useEffect(() => {
    const registry = app.registry;
    if (registry === null || selection?.kind !== 'workspace') return;
    const check = () => {
      if (registry.workspace(selection.id) === null) select(null);
    };
    return registry.store.subscribe(check);
  }, [app, select, selection]);

  // So does a machine that left the mesh, for its own row and for a project or worktree there. (A
  // workspace with unsaved files stays in the registry, and selected.)
  useEffect(
    () =>
      app.store.subscribe((state, before) => {
        if (state.machines === before.machines) return;
        const machineId = selectedMachine(selection);
        if (machineId === null) return;
        if (!state.machines.some(({ machine }) => machine.id === machineId)) select(null);
      }),
    [app, select, selection],
  );

  useEffect(() => {
    const selectPending = () => {
      const pending = app.store.getState().pendingWorktreeDestination;
      const destination = pending ?? app.takeRestorableWorktreeDestination();
      if (destination === null) return;
      select(sidebarSelection.worktree(destination.worktreeId, destination.projectId));
      if (pending === null) return;
      // Cleared first: each store change below runs this again.
      app.setPendingWorktreeDestination(null);
      app.closeSettings();
      app.closeLibrary();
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
      app.closeSettings();
      app.closeLibrary();
      select(sidebarSelection.workspace(workspaceId));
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
        app.closeSettings();
        app.closeLibrary();
        // takeSignalDestination already selected the agent's tab and focused its pane.
        select(sidebarSelection.workspace(target.workspaceId));
      }),
    [app, select],
  );

  const runCommand = useCallback(
    (command: AppCommand) => {
      const { showLibrary: libraryShown, showSettings: settingsShown } = app.store.getState();
      const actions = createAppActions({
        showAgents: () => {
          app.openLibrary();
        },
        toggleSidebar: (action) => {
          useSidebarVisibilityStore.getState().toggleFor(action);
        },
        showSettings: () => {
          app.openSettings();
        },
        openProject: () => {
          appLifecycleHooks.openProject(app);
        },
        focusSidebar: () => {
          const visibility = useSidebarVisibilityStore.getState();
          if (visibility.sidebarShown) {
            focusSidebar();
          } else {
            // The column mounts when it reappears; focus it then.
            sidebarFocusPending.current = true;
            visibility.toggle(SIDEBAR_KEY);
          }
        },
        focusContent: () => {
          (libraryShown ? libraryRef : detailRef).current?.focus();
        },
        closeWindow,
        newAgent: () => {
          showNewAgentPalette(app);
        },
        checkForUpdates: () => {
          void checkForUpdates();
        },
        // The workspaces behind the page are out of reach; Close Tab closes the page itself.
        ...(app.registry === null || libraryShown
          ? {}
          : { pane: createPaneActions(app.registry, closeConfirmationSource(app)) }),
      });
      if (command === 'closeAgent' && libraryShown) {
        if (!settingsShown) app.closeLibrary();
        return;
      }
      actions[command]();
    },
    [app, focusSidebar],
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

  const savingKey = useStore(sharedMeshFollower().store, (state) => state.recoveryKey !== null);
  const covered = showSettings || savingKey;

  const style = { '--sidebar-width': `${String(sidebarWidth)}px` } as CSSProperties;

  return (
    <TitlebarClearanceProvider value={CLEARANCE}>
      <div
        className="shell"
        ref={shellRef}
        style={style}
        data-sidebar-shown={sidebarShown}
        data-sidebar-resizing={isResizing}
      >
        {sidebarShown && (
          <>
            <aside className="sidebar-column" ref={sidebarRef} tabIndex={-1} inert={covered}>
              <SidebarView
                selection={selection}
                libraryShown={showLibrary}
                onSelectionChange={choose}
                rail={sidebarRail}
                onOpenProjects={openProjects}
              />
            </aside>
            <SidebarResizer maximum={maximum} inert={covered} />
          </>
        )}
        <div className="content-column">
          <main
            className="detail-column"
            ref={detailRef}
            tabIndex={-1}
            inert={covered || showLibrary}
          >
            <DetailView selection={selection} />
          </main>
          {showLibrary && (
            <main
              className="library-column"
              ref={libraryRef}
              tabIndex={-1}
              inert={covered}
              aria-label="Agents &amp; skills"
            >
              <LibraryPageView app={app} />
            </main>
          )}
        </div>
        <WindowChrome covered={covered}>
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
        <ShellBanners inert={covered} />
        <TabCloseConfirmationDialog />
        <CommandPaletteHost />
        <NewWorktreeLocationHost />
        {showSettings && <SettingsView app={app} inert={savingKey} />}
        {/* Install and Relaunch quits: it waits until the key is saved. */}
        {!savingKey && <WhoseQuestion app={app} />}
        {!savingKey && <UpdateDialog />}
        <RecoveryKeyHost />
      </div>
    </TitlebarClearanceProvider>
  );
}

/**
 * A new mesh's recovery key, above everything until it is saved: PurePoint can't show it again, so
 * no section change, new agent or notification may take it away.
 */
function RecoveryKeyHost() {
  const mesh = sharedMeshFollower();
  const recoveryKey = useStore(mesh.store, (state) => state.recoveryKey);
  if (recoveryKey === null) return null;
  return (
    <RecoveryKeySheet
      recoveryKey={recoveryKey}
      onSaved={() => {
        mesh.recoveryKeySaved();
      }}
    />
  );
}

/** The New worktree location dialog (MESH-PROJ.5), above everything while it is up. */
function NewWorktreeLocationHost() {
  const target = useNewWorktreeDialog((state) => state.target);
  const serial = useNewWorktreeDialog((state) => state.serial);
  if (target === null) return null;
  return (
    <NewWorktreeLocationDialog
      key={serial}
      target={target}
      onDismiss={() => {
        useNewWorktreeDialog.getState().open(null);
      }}
    />
  );
}
