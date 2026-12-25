// App startup (WIN-7.1): what purepoint_macosApp.swift and ContentView start when the window
// opens — the theme following Windows, AppState's backend listeners (daemon state into the
// banner), the first daemon status, the projects subscription, the installer's state, and the
// updater's state (WIN-10.3), and the
// mesh's other machines (WIN-8.14), whose agents' terminals attach through their machine.
import { daemonStatus, type DaemonConnectionState } from '../../services/daemon.ts';
import {
  installerStatus,
  onInstallerState,
  type InstallerState,
} from '../../services/installer.ts';
import { localLayoutHostIO } from '../../services/fs.ts';
import { homeFolder } from '../../services/homeFolder.ts';
import { onUpdaterState, updaterStatus } from '../../services/updater.ts';
import { startAutomaticUpdateChecks, useUpdaterStore } from '../../state/updaterStore.ts';
import {
  AgentSignalNotifications,
  startAgentSignals,
} from '../../services/agentSignalNotifications.ts';
import { hostNameStore, loadHostName } from '../../services/hostName.ts';
import { sharedMeshFollower } from '../../services/meshStream.ts';
import { answerUnsavedWork } from '../../services/unsavedWork.ts';
import { unsavedWorkMessage } from '../../model/machineUpdate.ts';
import { localMachineName } from '../../model/meshName.ts';
import { AppState } from '../../state/appState.ts';
import { libraryStateFor } from '../../state/libraryState.ts';
import { TauriMachineDirectory } from '../../state/machineState.ts';
import { configureTerminals } from '../terminal/terminals.ts';
import { CachedWorkspacePersistence } from '../../state/cachedWorkspacePersistence.ts';
import { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { startThemeSync } from '../../theme/themeStore.ts';
import { useInstallerBannerStore } from './ShellBanners.tsx';

export interface StartAppDeps {
  startThemeSync(): () => void;
  daemonStatus(): Promise<DaemonConnectionState>;
  installerStatus(): Promise<InstallerState>;
  onInstallerState(handler: (state: InstallerState) => void): Promise<() => void>;
  setInstallerState(state: InstallerState): void;
  /** Toasts and the taskbar badge from agent signals (WIN-7.7); returns its stop. */
  startAgentSignals?(app: AppState): () => void;
  /** Follows `updater-state` into the updater store (WIN-10.3); returns its stop. */
  startUpdater?(): () => void;
  /** Says what is unsaved when another machine asks this PC to update (MESH-ADMIN). */
  answerUnsavedWork?(app: AppState): Promise<() => void>;
  /** The mesh's other machines and where remote agents' terminals attach (WIN-8.14). */
  loadMachines?(app: AppState): void;
  /** `%USERPROFILE%`, which is too broad a folder to open as a project. */
  homeFolder?(): Promise<string | null>;
}

const defaultDeps: StartAppDeps = {
  startThemeSync: () => startThemeSync(),
  daemonStatus,
  installerStatus,
  onInstallerState,
  setInstallerState: (state) => {
    useInstallerBannerStore.getState().setInstaller(state);
  },
  startAgentSignals,
  startUpdater,
  answerUnsavedWork: (app) => {
    loadHostName();
    return answerUnsavedWork(() => unsavedWork(app));
  },
  loadMachines: (app) => {
    configureTerminals({
      machineIdFor: (agentId) => app.projectStateForAgent(agentId)?.machineId ?? undefined,
      // A remote agent's `http://localhost:…` is its machine's: open it in a browser pane.
      openBrowserLink: (agentId, url) =>
        app.registry?.openBrowserBesideAgent(agentId, url) ?? false,
    });
    app.loadMachines().catch(logged('loading machines'));
  },
  homeFolder,
};

/** What updating this PC now would lose: file tabs, library items and a new mesh's recovery key. */
export function unsavedWork(app: AppState): string | null {
  const mesh = sharedMeshFollower().store.getState();
  const files =
    (app.registry?.fileTabs.unsavedCount ?? 0) + libraryStateFor(app).store.getState().unsaved.size;
  const name = localMachineName(mesh.roster, hostNameStore.getState().hostName);
  return unsavedWorkMessage(name, files, mesh.recoveryKey !== null);
}

/**
 * The updater store follows the backend (its events, then its current state), and checks for
 * updates shortly after launch and then daily.
 */
export function startUpdater(
  store = useUpdaterStore,
  startChecks: () => () => void = () => startAutomaticUpdateChecks(store),
): () => void {
  let stopped = false;
  const stopChecks = startChecks();
  let unlisten: (() => void) | null = null;
  onUpdaterState((state) => {
    store.getState().setStatus(state);
  }).then((stop) => {
    if (stopped) stop();
    else unlisten = stop;
  }, logged('listening for the updater'));
  updaterStatus().then((state) => {
    if (!stopped) store.getState().setStatus(state);
  }, logged('reading the updater status'));
  return () => {
    stopped = true;
    stopChecks();
    unlisten?.();
  };
}

function logged(what: string) {
  return (error: unknown) => {
    console.error(`PurePoint: ${what} failed`, error);
  };
}

/**
 * The window's AppState with its workspace registry (purepoint_macosApp.swift's `.onAppear`:
 * `appState.registry = registry` and `registry.onCloseAgent`). The registry gives the sidebar its
 * workspace rows; it persists each local project's layout through the cached `.pu/workspaces.json`
 * mirror.
 */
export function createAppState(): AppState {
  let registry: WorkspaceRegistry | null = null;
  const persistence = new CachedWorkspacePersistence({
    host: localLayoutHostIO,
    onConflict: (projectRoot) => {
      registry?.adoptLocalLayoutIfChanged(projectRoot);
    },
    onWriteError: (projectRoot, message) => {
      console.error(`PurePoint: saving the layout of ${projectRoot} failed: ${message}`);
    },
  });
  registry = new WorkspaceRegistry({ persistence });
  const app = new AppState({
    registry,
    persistence,
    signalNotifications: new AgentSignalNotifications(),
    machines: new TauriMachineDirectory(),
  });
  registry.onCloseAgent = (projectId, agentId) => {
    app.projectState(projectId)?.removeAndKillAgent(agentId);
  };
  // The last pane tab showing a browser tab closed: close the tab on the project's daemon.
  registry.onCloseBrowserTab = (projectId, tabId) => {
    closeBrowserTab(app, projectId, tabId);
  };
  return app;
}

/** Closes a project's browser tab (one-shot, on the project's own daemon). */
export function closeBrowserTab(app: AppState, projectId: string, tabId: string): void {
  const project = app.projectState(projectId);
  if (project === null) return;
  project.client
    .send({
      type: 'browser',
      project_root: project.projectRoot,
      op: { action: 'close', tab_id: tabId },
    })
    .catch(logged('closing a browser tab'));
}

/** Schedules were removed: delete the event colors the Schedule calendar saved. */
export function removeScheduleColors(storage: Storage): void {
  const keys = Array.from({ length: storage.length }, (_, i) => storage.key(i));
  for (const key of keys) {
    if (key?.startsWith('scheduleColor:')) storage.removeItem(key);
  }
}

/** Starts everything; returns the function that stops the listeners. */
export function startApp(app: AppState, deps: StartAppDeps = defaultDeps): () => void {
  let stopped = false;
  const stops: (() => void)[] = [deps.startThemeSync()];
  const keep = (stop: () => void) => {
    if (stopped) stop();
    else stops.push(stop);
  };

  // Listen first, so no daemon or installer change between the first reads and the
  // listeners is lost. The projects subscription starts only once the listeners are in: its
  // first `projects-changed` (the daemon's registered projects) is sent once, on subscribing,
  // and an event emitted before the webview listens is dropped, leaving the sidebar empty.
  const listening = app.connect().then(keep, logged('listening for backend events'));
  deps
    .onInstallerState((state) => {
      deps.setInstallerState(state);
    })
    .then(keep, logged('listening for the installer'));

  deps.daemonStatus().then((state) => {
    if (!stopped) app.handleDaemonState(state);
  }, logged('reading the daemon status'));
  deps.installerStatus().then((state) => {
    if (!stopped) deps.setInstallerState(state);
  }, logged('reading the installer status'));

  // The local daemon's projects, followed from here on (the projects subscription).
  void listening.then(() => {
    if (!stopped) app.restoreProjects();
  });
  // Machines: connect the registered ones and follow the registry (WIN-8.14).
  if (deps.loadMachines !== undefined) deps.loadMachines(app);
  if (deps.startAgentSignals !== undefined) keep(deps.startAgentSignals(app));
  if (deps.startUpdater !== undefined) keep(deps.startUpdater());
  deps.answerUnsavedWork?.(app).then(keep, logged('listening for what is unsaved'));
  void deps.homeFolder?.().then((path) => {
    app.setHomeDirectory(path);
  }, logged('finding the home folder'));

  return () => {
    stopped = true;
    for (const stop of stops.splice(0)) stop();
    app.stopFollowingLocalProjects();
  };
}
