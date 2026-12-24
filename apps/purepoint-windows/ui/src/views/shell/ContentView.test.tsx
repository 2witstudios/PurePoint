import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { sharedMeshFollower } from '../../services/meshStream.ts';
import * as windowChrome from '../../services/windowChrome.ts';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MachineState } from '../../state/appState.ts';
import { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { MemoryWorkspacePersistence } from '../../state/workspaceRegistry.fixtures.ts';
import { useKeyBindingStore } from '../../state/keyBindingStore.ts';
import { useSidebarVisibilityStore } from '../../state/sidebarVisibilityStore.ts';
import { useUpdaterStore } from '../../state/updaterStore.ts';
import { AppStateContext } from './appContext.ts';
import { ContentView, SidebarResizer } from './ContentView.tsx';
import {
  SIDEBAR_IDEAL_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  SIDEBAR_WIDTH_KEY,
  createSidebarWidthStore,
  sidebarCapacity,
  useSidebarWidthStore,
  visibleSidebarWidth,
} from './sidebarWidth.ts';
import { makeTestApp, memoryStorage } from './testApp.ts';

Element.prototype.scrollIntoView = () => undefined;

describe('SidebarResizer', () => {
  it('drags the sidebar edge and persists the width across a relaunch', () => {
    const storage = memoryStorage();
    const store = createSidebarWidthStore(storage);
    render(<SidebarResizer store={store} />);
    const handle = screen.getByRole('separator', { name: 'Resize sidebar' });
    expect(handle).toHaveAttribute('aria-valuenow', String(SIDEBAR_IDEAL_WIDTH));

    fireEvent.pointerDown(handle, { button: 0, clientX: 240, pointerId: 1 });
    fireEvent.pointerMove(handle, { clientX: 270, pointerId: 1 });
    // A drag in progress resizes live but saves nothing yet.
    expect(store.getState().previewWidth).toBe(270);
    expect(store.getState().width).toBe(240);
    expect(storage.getItem(SIDEBAR_WIDTH_KEY)).toBeNull();
    fireEvent.pointerUp(handle, { clientX: 290, pointerId: 1 });
    expect(store.getState().width).toBe(290);
    expect(storage.getItem(SIDEBAR_WIDTH_KEY)).toBe('290');

    // The next launch reads it back.
    expect(createSidebarWidthStore(storage).getState().width).toBe(290);
  });

  it('cancels a live drag when the sidebar is hidden and reopened', () => {
    const storage = memoryStorage();
    const store = createSidebarWidthStore(storage);
    const view = render(<SidebarResizer store={store} />);
    const divider = screen.getByRole('separator');
    fireEvent.pointerDown(divider, { button: 0, clientX: 240, pointerId: 1 });
    fireEvent.pointerMove(divider, { clientX: 96, pointerId: 1 });
    expect(store.getState().previewWidth).toBe(96);
    view.unmount();
    expect(store.getState().previewWidth).toBeNull();
    render(<SidebarResizer store={store} />);
    expect(screen.getByRole('separator')).toHaveAttribute('aria-valuenow', '240');
    expect(storage.getItem(SIDEBAR_WIDTH_KEY)).toBeNull();
  });

  it('testWindowConstraintDoesNotRequireThePreferenceToBeOverwritten', () => {
    expect(sidebarCapacity(501)).toBe(200);
    expect(visibleSidebarWidth(320, 200)).toBe(200);
    expect(visibleSidebarWidth(320, 100)).toBe(52);
    expect(visibleSidebarWidth(320, 360)).toBe(320);
  });

  it('testDragTracksThePointerBeforeSettling', () => {
    const store = createSidebarWidthStore(memoryStorage());
    render(<SidebarResizer store={store} />);
    const divider = screen.getByRole('separator');
    fireEvent.pointerDown(divider, { button: 0, clientX: 240, pointerId: 1 });
    fireEvent.pointerMove(divider, { clientX: 93, pointerId: 1 });
    expect(store.getState().previewWidth).toBe(93);
    fireEvent.pointerUp(divider, { clientX: 93, pointerId: 1 });
    expect(store.getState().width).toBe(52);
    fireEvent.pointerDown(divider, { button: 0, clientX: 52, pointerId: 1 });
    fireEvent.pointerUp(divider, { clientX: 115, pointerId: 1 });
    expect(store.getState().width).toBe(120);
  });

  it('clamps to the theme widths', () => {
    const storage = memoryStorage();
    const store = createSidebarWidthStore(storage);
    render(<SidebarResizer store={store} />);
    const handle = screen.getByRole('separator');
    fireEvent.pointerDown(handle, { button: 0, clientX: 240, pointerId: 1 });
    fireEvent.pointerUp(handle, { clientX: 900, pointerId: 1 });
    expect(store.getState().width).toBe(SIDEBAR_MAX_WIDTH);
    fireEvent.pointerDown(handle, { button: 0, clientX: 300, pointerId: 1 });
    fireEvent.pointerUp(handle, { clientX: 0, pointerId: 1 });
    expect(store.getState().width).toBe(SIDEBAR_MIN_WIDTH);
    storage.setItem(SIDEBAR_WIDTH_KEY, 'not a number');
    expect(createSidebarWidthStore(storage).getState().width).toBe(SIDEBAR_IDEAL_WIDTH);
  });

  it('restores the previous expanded width when toggled from the rail', () => {
    const storage = memoryStorage();
    const store = createSidebarWidthStore(storage);
    render(<SidebarResizer store={store} />);
    const handle = screen.getByRole('separator');
    fireEvent.keyDown(handle, { key: 'ArrowRight' });
    expect(store.getState().width).toBe(SIDEBAR_IDEAL_WIDTH + 10);
    expect(storage.getItem(SIDEBAR_WIDTH_KEY)).toBe(String(SIDEBAR_IDEAL_WIDTH + 10));
    fireEvent.keyDown(handle, { key: 'Home' });
    expect(store.getState().width).toBe(SIDEBAR_MIN_WIDTH);
    fireEvent.doubleClick(handle);
    expect(store.getState().width).toBe(SIDEBAR_IDEAL_WIDTH + 10);
    fireEvent.doubleClick(handle);
    expect(store.getState().width).toBe(52);
    expect(createSidebarWidthStore(storage).getState().width).toBe(52);
  });
});

describe('ContentView', () => {
  beforeEach(() => {
    localStorage.clear();
    if (!useSidebarVisibilityStore.getState().sidebarShown) {
      useSidebarVisibilityStore.getState().toggleFor('toggleSidebar');
    }
    useKeyBindingStore.getState().resetAllBindings();
  });

  afterEach(() => {
    useSidebarWidthStore.getState().commit(SIDEBAR_IDEAL_WIDTH);
    localStorage.clear();
  });

  function renderShell(app = makeTestApp()) {
    render(
      <AppStateContext.Provider value={app}>
        <ContentView />
      </AppStateContext.Provider>,
    );
    return app;
  }

  function runMenu(menu: string, item: RegExp) {
    fireEvent.click(screen.getByRole('button', { name: menu }));
    const dropdown = screen.getByRole('menu', { name: menu });
    fireEvent.click(within(dropdown).getByRole('menuitem', { name: item }));
  }

  it('lays out the sidebar, the detail and the title bar, starting with nothing selected', () => {
    renderShell();
    expect(screen.getByRole('navigation', { name: 'Sidebar' })).toBeInTheDocument();
    expect(screen.getByRole('separator', { name: 'Resize sidebar' })).toBeInTheDocument();
    expect(screen.getByText('Select an item')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Hide Sidebar' })).toBeInTheDocument();
  });

  it('keeps the rail when the title-bar control hides and shows the sidebar', () => {
    renderShell();
    fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize sidebar' }), { key: 'Home' });
    expect(screen.getByRole('button', { name: 'Open Projects' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Hide Sidebar' }));
    expect(screen.queryByRole('navigation', { name: 'Sidebar' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Show Sidebar' }));
    expect(screen.getByRole('separator', { name: 'Resize sidebar' })).toHaveAttribute(
      'aria-valuenow',
      '52',
    );
    fireEvent.click(screen.getByRole('button', { name: 'Open Projects' }));
    expect(screen.getByRole('separator', { name: 'Resize sidebar' })).toHaveAttribute(
      'aria-valuenow',
      '240',
    );
  });

  it('shows menu accelerators from the key binding store', () => {
    renderShell();
    fireEvent.click(screen.getByRole('button', { name: 'File' }));
    const file = screen.getByRole('menu', { name: 'File' });
    expect(within(file).getByRole('menuitem', { name: /New Agent/ })).toHaveTextContent(
      'Ctrl+Shift+N',
    );
    expect(within(file).getByRole('menuitem', { name: /Exit/ })).toHaveTextContent('Alt+F4');
  });

  it('dispatches menu commands and their accelerators', () => {
    const app = renderShell();
    runMenu('View', /^Toggle Sidebar/);
    expect(screen.queryByRole('navigation', { name: 'Sidebar' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Show Sidebar' })).toBeInTheDocument();

    // Ctrl+Shift+\ is Toggle Sidebar (DEC-8).
    fireEvent.keyDown(window, { code: 'Backslash', ctrlKey: true, shiftKey: true });
    expect(screen.getByRole('navigation', { name: 'Sidebar' })).toBeInTheDocument();

    // Alt+Shift+2 is Agents: the Agents & skills page.
    fireEvent.keyDown(window, { code: 'Digit2', altKey: true, shiftKey: true });
    expect(screen.getByRole('main', { name: 'Agents & skills' })).toBeInTheDocument();

    // Ctrl+, opens Settings; Escape closes it.
    fireEvent.keyDown(window, { code: 'Comma', ctrlKey: true });
    expect(app.store.getState().showSettings).toBe(true);
    fireEvent.keyDown(screen.getByRole('dialog', { name: 'Settings' }), { key: 'Escape' });
    expect(app.store.getState().showSettings).toBe(false);
  });

  /** Minimize and Close act on the window; the rest of the title bar is out of reach. */
  function expectOnlyCaptionButtons() {
    const action = vi.spyOn(windowChrome, 'runWindowAction').mockReturnValue();
    for (const name of ['Minimize', 'Close']) {
      const button = screen.getByRole('button', { name });
      expect(button.closest('[inert]')).toBeNull();
      // Pressing it leaves the keyboard focus in the dialog.
      expect(button).toHaveAttribute('tabindex', '-1');
      expect(fireEvent.mouseDown(button)).toBe(false);
      fireEvent.pointerDown(button);
      fireEvent.click(button);
    }
    expect(action.mock.calls).toEqual([['minimize'], ['close']]);
    action.mockRestore();
    for (const covered of [
      screen.getByRole('menubar', { hidden: true }),
      screen.getByRole('button', { name: 'Hide Sidebar', hidden: true }),
    ]) {
      expect(covered.closest('[inert]')).not.toBeNull();
    }
  }

  describe('Settings', () => {
    function opened() {
      const app = renderShell();
      act(() => {
        app.openSettings();
      });
      return { app, dialog: screen.getByRole('dialog', { name: 'Settings' }) };
    }
    const shown = (app: ReturnType<typeof makeTestApp>) => app.store.getState().showSettings;

    it('should be a modal dialog with the focus, the window under it mounted and out of reach', () => {
      const { dialog } = opened();
      expect(dialog).toHaveAttribute('aria-modal', 'true');
      expect(dialog).toHaveFocus();
      expect(within(dialog).getByRole('heading', { level: 1 })).toHaveTextContent('General');
      for (const behind of ['aside.sidebar-column', 'main.detail-column', '.title-bar-leading']) {
        expect(document.querySelector(behind)).toHaveAttribute('inert');
      }
    });

    it('should leave the window its Minimize and Close, and stay open', () => {
      const { app } = opened();
      expectOnlyCaptionButtons();
      expect(shown(app)).toBe(true);
    });

    it('should close from its close button and a click outside, not a click inside', () => {
      const { app, dialog } = opened();
      fireEvent.pointerDown(dialog);
      expect(shown(app)).toBe(true);
      fireEvent.pointerDown(dialog.parentElement as HTMLElement);
      expect(shown(app)).toBe(false);
      act(() => {
        app.openSettings();
      });
      fireEvent.click(screen.getByRole('button', { name: 'Close Settings' }));
      expect(shown(app)).toBe(false);
    });

    it('given a dialog opened from it, Escape and a click outside should close only that one', () => {
      const mesh = sharedMeshFollower();
      vi.spyOn(mesh, 'start').mockReturnValue();
      vi.spyOn(mesh, 'refreshRoster').mockResolvedValue(true);
      const { app } = opened();
      act(() => {
        mesh.store.setState({ roster: null, loaded: true, live: true });
        app.openSettings('machines');
      });
      const create = () => screen.queryByTestId('machines-create');
      const open = () => {
        fireEvent.click(screen.getByRole('button', { name: /^Add a machine/ }));
        return create() as HTMLElement;
      };
      fireEvent.keyDown(open(), { key: 'Escape' });
      expect(create()).toBeNull();
      expect(shown(app)).toBe(true);
      fireEvent.pointerDown(open().closest('.sidebar-confirm-backdrop') as HTMLElement);
      expect(create()).toBeNull();
      expect(shown(app)).toBe(true);
      // Focus that left the dialog must not turn its Escape into Settings'.
      open();
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(shown(app)).toBe(true);
      vi.restoreAllMocks();
    });
  });

  it('given a machine leaves the mesh, should drop a selection on it and keep any other', () => {
    const app = makeTestApp();
    const machine = (id: string, name: string) =>
      ({
        machine: { id, name },
        projects: [],
        snapshot: () => ({
          id,
          name,
          state: { kind: 'connected', daemon: { kind: 'running' } },
          statusText: 'Connected',
          actionError: null,
          hiddenProjectCount: 0,
          hiddenCountRevision: 0,
          hasLoadedProjects: true,
          projects: [],
        }),
      }) as unknown as MachineState;
    const studio = machine('m-studio', 'studio');
    const attic = machine('m-attic', 'attic');
    app.store.setState({ machines: [studio, attic] });
    renderShell(app);
    fireEvent.mouseDown(screen.getByTestId('sidebar-row-computer-studio'), { button: 0 });
    expect(app.activeSidebarSelection).toEqual({ kind: 'environment', id: 'm-studio' });
    act(() => {
      app.store.setState({ machines: [studio] });
    });
    expect(app.activeSidebarSelection).toEqual({ kind: 'environment', id: 'm-studio' });
    act(() => {
      app.store.setState({ machines: [] });
    });
    expect(app.activeSidebarSelection).toBeNull();
    expect(screen.getByText('Select an item')).toBeInTheDocument();

    // A worktree there goes too.
    act(() => {
      app.store.setState({ machines: [studio] });
      app.setPendingWorktreeDestination({
        projectId: 'machine:m-studio:/srv/app',
        worktreeId: 'wt-1',
      });
    });
    expect(app.activeSidebarSelection).toMatchObject({ kind: 'worktree', id: 'wt-1' });
    act(() => {
      app.store.setState({ machines: [] });
    });
    expect(app.activeSidebarSelection).toBeNull();
  });

  describe("a new mesh's recovery key", () => {
    const mesh = sharedMeshFollower();
    const key = () => screen.queryByTestId('machines-recovery-key');

    afterEach(() => {
      vi.restoreAllMocks();
      act(() => {
        mesh.recoveryKeySaved();
      });
    });

    /** Settings › Machines & devices in no mesh; `answer` sends the daemon's reply to making one. */
    function creating() {
      vi.spyOn(mesh, 'start').mockReturnValue();
      vi.spyOn(mesh, 'refreshRoster').mockResolvedValue(true);
      let answer = () => {};
      vi.spyOn(mesh as unknown as { send: () => Promise<unknown> }, 'send').mockReturnValue(
        new Promise((resolve) => {
          answer = () => {
            resolve({
              response: { type: 'mesh_result', mesh: null, recovery_key: 'paper-key' },
              refusal: null,
            });
          };
        }),
      );
      const app = renderShell(makeTestApp(null, mesh));
      act(() => {
        mesh.store.setState({ roster: null, loaded: true, live: true });
        app.openSettings('machines');
      });
      fireEvent.click(screen.getByRole('button', { name: /^Add a machine/ }));
      fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
      return {
        app,
        land: async () => {
          await act(async () => {
            answer();
            await Promise.resolve();
          });
          await waitFor(() => {
            expect(key()).toHaveTextContent('paper-key');
          });
        },
      };
    }

    it('should keep itself and Settings up through everything that closes Settings, until saved', async () => {
      const { app, land } = creating();
      await land();
      const dialog = screen.getByRole('dialog', { name: 'Save your recovery key' });
      expect(screen.getByTestId('settings-view')).toHaveAttribute('inert');
      fireEvent.pointerDown(dialog.parentElement as HTMLElement);
      fireEvent.keyDown(dialog, { key: 'Escape' });
      // Escape with focus outside the dialog.
      fireEvent.keyDown(document.body, { key: 'Escape' });
      // Settings' own ways to close.
      fireEvent.pointerDown(document.querySelector('.settings-backdrop') as HTMLElement);
      fireEvent.click(screen.getByRole('button', { name: 'Close Settings' }));
      expect(app.store.getState().showSettings).toBe(true);
      expect(key()).toBeVisible();
      act(() => {
        app.openSettings('agents');
      });
      expect(key()).toBeVisible();
      act(() => {
        app.setPendingWorktreeDestination({ projectId: 'p-1', worktreeId: 'wt-1' });
      });
      expect(app.store.getState().showSettings).toBe(true);
      expect(key()).toBeVisible();
      expect(document.querySelector('main.detail-column')).toHaveAttribute('inert');

      const next = within(dialog).getByRole('button', { name: 'Continue' });
      expect(next).toBeDisabled();
      fireEvent.click(within(dialog).getByRole('checkbox'));
      fireEvent.click(next);
      expect(key()).toBeNull();
      fireEvent.click(screen.getByRole('button', { name: 'Close Settings' }));
      expect(app.store.getState().showSettings).toBe(false);
      expect(document.querySelector('main.detail-column')).not.toHaveAttribute('inert');
    });

    it('should leave the window its Minimize and Close, and stay up with Settings', async () => {
      const { app, land } = creating();
      await land();
      expectOnlyCaptionButtons();
      expect(app.store.getState().showSettings).toBe(true);
      expect(key()).toBeVisible();
    });

    it('given a new agent, worktree or notification, should show it behind Settings, which stays', async () => {
      const { app, land } = creating();
      const registry = new WorkspaceRegistry({ persistence: new MemoryWorkspacePersistence() });
      vi.spyOn(registry, 'workspaceIdForAgent').mockReturnValue('ws-agent');
      app.registry = registry;
      await land();
      const selected = vi.spyOn(app, 'rememberWorktreeSelection');
      const arrives = (arrive: () => void) => {
        selected.mockClear();
        act(arrive);
        expect(app.store.getState().showSettings).toBe(true);
        expect(key()).toBeVisible();
        return expect(selected.mock.calls[0]?.[0]);
      };

      arrives(() => {
        app.setPendingWorktreeDestination({ projectId: 'p-1', worktreeId: 'wt-1' });
      }).toEqual({ kind: 'worktree', id: 'wt-1', projectId: 'p-1' });
      arrives(() => {
        app.setPendingSelectAgentId('agent-1');
      }).toEqual({ kind: 'workspace', id: 'ws-agent' });
      expect(app.store.getState().pendingSelectAgentId).toBeNull();

      vi.spyOn(app, 'takeSignalDestination').mockImplementationOnce(() => {
        app.setPendingSignalDestination(null);
        return {
          projectId: 'p-1',
          worktreeId: null,
          agentId: 'agent-2',
          workspaceId: 'ws-signal',
          surfaceId: 1,
          leafId: 1,
          workspaceOrdinal: 0,
        };
      });
      arrives(() => {
        app.setPendingSignalDestination({
          projectId: 'p-1',
          worktreeId: null,
          agentId: 'agent-2',
          launchId: 'l',
          generation: 1,
          nativeSessionId: 'n',
          eventId: 'e',
        });
      }).toEqual({ kind: 'workspace', id: 'ws-signal' });
    });

    it('given PurePoint is closed before it is saved, should ask first', async () => {
      let close = () => {};
      const stop = vi.fn();
      const quit = vi.spyOn(windowChrome, 'quitWindow').mockReturnValue();
      vi.spyOn(windowChrome, 'onCloseHeld').mockImplementation((handler) => {
        close = handler;
        return Promise.resolve(stop);
      });
      const { land } = creating();
      expect(windowChrome.onCloseHeld).not.toHaveBeenCalled();
      await land();
      act(() => {
        close();
      });
      const asked = screen.getByRole('dialog', { name: 'Quit without saving the recovery key?' });
      const goBack = within(asked).getByRole('button', { name: 'Go Back' });
      expect(goBack).toHaveFocus();
      fireEvent.click(goBack);
      expect(quit).not.toHaveBeenCalled();
      expect(key()).toHaveTextContent('paper-key');
      expect(screen.getByTestId('machines-recovery')).toHaveTextContent(
        "You haven't confirmed saving this key.",
      );
      act(() => {
        close();
      });
      fireEvent.click(screen.getByRole('button', { name: 'Quit Anyway' }));
      expect(quit).toHaveBeenCalledOnce();

      // Once saved, closing no longer asks.
      act(() => {
        mesh.recoveryKeySaved();
      });
      await waitFor(() => {
        expect(stop).toHaveBeenCalledOnce();
      });
    });

    it('given an update ready to install, which quits, should hide it until the key is saved', async () => {
      const update = () => screen.queryByRole('dialog', { name: 'Software Update' });
      const { land } = creating();
      act(() => {
        useUpdaterStore.setState({
          status: { state: 'readyToRestart', version: '9.9.9' },
          dialogOpen: true,
        });
      });
      expect(update()).toBeVisible();
      await land();
      expect(update()).toBeNull();
      act(() => {
        mesh.recoveryKeySaved();
      });
      expect(update()).toBeVisible();
      act(() => {
        useUpdaterStore.setState(useUpdaterStore.getInitialState());
      });
    });

    it('given Settings closes while the mesh is being made, should still show', async () => {
      const { app, land } = creating();
      act(() => {
        app.closeSettings();
      });
      expect(screen.queryByTestId('machines-create')).toBeNull();
      await land();
    });
  });

  describe('the Agents & skills page', () => {
    const page = () => screen.queryByRole('main', { name: 'Agents & skills' });
    const icon = () => screen.getByRole('button', { name: 'Agents & skills' });
    const closeTab = () => {
      fireEvent.keyDown(window, { code: 'KeyW', ctrlKey: true, shiftKey: true });
    };
    const behind = () => document.querySelector('main.detail-column');

    it('should open and close from its icon, in the place of the workspaces', () => {
      const app = renderShell();
      expect(page()).toBeNull();
      expect(icon()).toHaveAttribute('title', 'Agents & skills');
      expect(icon()).not.toHaveAttribute('aria-current');
      icon().focus();
      fireEvent.click(icon());
      expect(page()).toBeInTheDocument();
      expect(icon()).toHaveAttribute('aria-current', 'page');
      // The keyboard stays on the icon, and the workspaces stay mounted, out of reach.
      expect(icon()).toHaveFocus();
      expect(behind()).toHaveAttribute('inert');
      expect(document.querySelector('aside.sidebar-column')).not.toHaveAttribute('inert');
      fireEvent.click(icon());
      expect(page()).toBeNull();
      expect(behind()).not.toHaveAttribute('inert');
      expect(app.store.getState().showLibrary).toBe(false);
    });

    it('should stay open on Escape, and under Settings', () => {
      const app = renderShell();
      fireEvent.click(icon());
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(page()).toBeInTheDocument();
      act(() => {
        app.openSettings();
      });
      expect(document.querySelector('main.library-column')).toHaveAttribute('inert');
      // Close Tab acts on nothing behind Settings.
      closeTab();
      act(() => {
        app.closeSettings();
      });
      expect(page()).toBeInTheDocument();
      expect(document.querySelector('main.library-column')).not.toHaveAttribute('inert');
    });

    it('should close on Close Tab, and keep every tab and pane behind it', () => {
      const app = makeTestApp();
      const registry = new WorkspaceRegistry({ persistence: new MemoryWorkspacePersistence() });
      app.registry = registry;
      const touched = [
        vi.spyOn(registry, 'closeTab'),
        vi.spyOn(registry, 'closePane'),
        vi.spyOn(registry, 'split'),
      ];
      renderShell(app);
      fireEvent.click(icon());
      fireEvent.keyDown(window, { code: 'Minus', altKey: true, shiftKey: true });
      expect(page()).toBeInTheDocument();
      closeTab();
      expect(page()).toBeNull();
      for (const call of touched) expect(call).not.toHaveBeenCalled();
    });

    it('should take the keyboard when a shortcut opens it, and for Focus Content', () => {
      renderShell();
      fireEvent.keyDown(window, { code: 'Digit2', altKey: true, shiftKey: true });
      expect(page()).toHaveFocus();
      icon().focus();
      runMenu('Navigation', /^Focus Content/);
      expect(page()).toHaveFocus();
    });

    it('should leave no sidebar row selected, and close on choosing any, the selected one too', () => {
      const app = renderShell();
      act(() => {
        app.openProject('C:\\work\\purepoint');
      });
      const row = () => screen.getByRole('treeitem', { name: 'purepoint, project' });
      fireEvent.mouseDown(row(), { button: 0 });
      expect(row()).toHaveAttribute('aria-selected', 'true');
      fireEvent.click(icon());
      expect(row()).toHaveAttribute('aria-selected', 'false');
      fireEvent.mouseDown(row(), { button: 0 });
      expect(page()).toBeNull();
      expect(row()).toHaveAttribute('aria-selected', 'true');
    });

    it('should be reachable from the rail, whose Projects button is not marked as well', () => {
      const app = renderShell();
      act(() => {
        app.openProject('C:\\work\\purepoint');
      });
      fireEvent.mouseDown(screen.getByRole('treeitem', { name: 'purepoint, project' }), {
        button: 0,
      });
      fireEvent.keyDown(screen.getByRole('separator', { name: 'Resize sidebar' }), { key: 'Home' });
      const projects = screen.getByRole('button', { name: 'Open Projects' });
      expect(projects).toHaveAttribute('data-current', 'true');
      fireEvent.click(icon());
      expect(page()).toBeInTheDocument();
      expect(projects).toHaveAttribute('data-current', 'false');
    });

    it('should close Settings when it is opened from there', () => {
      const app = renderShell();
      act(() => {
        app.openSettings('agents');
      });
      act(() => {
        app.openLibrary();
      });
      expect(app.store.getState().showSettings).toBe(false);
      expect(page()).toBeInTheDocument();
    });

    it('given a new agent to show, should close and show its chat', () => {
      const app = makeTestApp();
      const registry = new WorkspaceRegistry({ persistence: new MemoryWorkspacePersistence() });
      vi.spyOn(registry, 'workspaceIdForAgent').mockReturnValue('ws-agent');
      app.registry = registry;
      renderShell(app);
      fireEvent.click(icon());
      const selected = vi.spyOn(app, 'rememberWorktreeSelection');
      act(() => {
        app.setPendingSelectAgentId('agent-1');
      });
      expect(selected).toHaveBeenCalledWith({ kind: 'workspace', id: 'ws-agent' });
      expect(page()).toBeNull();
    });
  });

  it('given a new worktree to show, should close Settings and the page and show it', () => {
    const app = renderShell();
    act(() => {
      app.openLibrary();
      app.openSettings();
      app.setPendingWorktreeDestination({ projectId: 'p-1', worktreeId: 'wt-1' });
    });
    expect(app.store.getState().showSettings).toBe(false);
    expect(app.store.getState().showLibrary).toBe(false);
    expect(app.store.getState().pendingWorktreeDestination).toBeNull();
  });

  it('follows rebound accelerators', () => {
    renderShell();
    useKeyBindingStore.getState().setBinding({ code: 'KeyY', modifiers: ['alt'] }, 'navAgents');
    fireEvent.keyDown(window, { code: 'KeyY', altKey: true });
    expect(screen.getByRole('main', { name: 'Agents & skills' })).toBeInTheDocument();
  });

  it('runs pending commands as no-ops', () => {
    renderShell();
    runMenu('Panes', /^Split Right/);
    runMenu('Help', /^Check for Updates/);
    expect(screen.getByText('Select an item')).toBeInTheDocument();
  });

  it('shows the daemon banner over the shell', () => {
    const app = renderShell();
    act(() => {
      app.setDaemonError('pu-engine stopped');
    });
    expect(screen.getByRole('alert')).toHaveTextContent('pu-engine stopped');
  });

  it('closes an open menu on Escape and on a click elsewhere', () => {
    renderShell();
    fireEvent.click(screen.getByRole('button', { name: 'Tabs' }));
    const tabs = screen.getByRole('menu', { name: 'Tabs' });
    fireEvent.keyDown(tabs, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Tabs' }));
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole('menu')).toBeNull();
  });
});
