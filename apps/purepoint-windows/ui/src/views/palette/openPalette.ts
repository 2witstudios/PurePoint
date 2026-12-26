// The palette's entry points (WIN-7.5), from apps/purepoint-macos/purepoint-macos:
// - `showNewAgentPalette` — AppCommands.swift (File › New Agent…, Ctrl+Shift+N);
// - `openCommandPalette` — SidebarFooter.swift `showCommandPalette` and
//   SidebarOutlineView+Callbacks.swift `onShowCommandPalette` (the sidebar's New and add buttons);
// - `openEmptyTabPalette` — PaneCellView.swift `EmptyTabView.openCommandPalette` (an empty tab, and
//   the tab a split or New Tab creates).
// Each loads the saved agents and swarms (and, for a tab, the files under its root), builds the
// items in the user's order and shows the palette; the choice spawns through the project.
//
// Differences from Swift:
// - The agents added in Settings › Agents (Swift `AgentVariant.addedAgents`) are the window's
//   `agentConfigStateFor(app).addedAgents` (WIN-8.11), passed to `allVariants`.
// - The app keeps `AgentDefinition` / `SwarmDefinition`; the palette items take the daemon's
//   `AgentDefInfo` / `SwarmDefInfo`, which these are converted back to.
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  type PaletteFileEntry,
  buildItems,
  builtInItem,
} from '../../model/commandPalette.ts';
import {
  type AgentVariant,
  TERMINAL,
  allVariants,
  variantsWithWorktree,
} from '../../model/agentVariant.ts';
import type { AgentDefinition, SwarmDefinition } from '../../model/library.ts';
import { canOpenProjectBrowser } from '../../model/browser.ts';
import { canOpenProjectSimulator } from '../../model/sim.ts';
import type { SpawnLocationChoice } from '../../model/locationPicker.ts';
import type { SidebarSelection } from '../../model/sidebarItem.ts';
import { leafIdOfSurface } from '../../model/workspace.ts';
import type { AgentDefInfo, SwarmDefInfo } from '../../protocol';
import { entriesFromListing, fileIndex, remoteListingLimit } from '../../services/fileIndex.ts';
import { type DefinitionsState, definitionsStateFor } from '../../state/definitionsState.ts';
import type { AppState } from '../../state/appState.ts';
import { agentConfigStateFor } from '../../state/agentConfigState.ts';
import { type SettingsFields, settingsStore } from '../../state/settingsState.ts';
import type { ProjectState } from '../../state/projectState.ts';
import type { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { refineLocation, requestPaletteOpen, shownPaletteId, showPalette } from './paletteStore.ts';

/**
 * What the command palette opens for (Swift `onShowCommandPalette`'s project, selection and
 * whether worktree variants and swarms are offered).
 */
export interface CommandPaletteRequest {
  readonly projectId: string;
  readonly selection: SidebarSelection | null;
  readonly includeWorktree: boolean;
}

// MARK: Preferences

/** Swift `settingsState`'s palette preferences: the Settings store (state/settingsState.ts). */
export function palettePreferences(): Pick<SettingsFields, 'commandPaletteOrder'> {
  return settingsStore.getState();
}

// MARK: Items

export function agentDefInfo(def: AgentDefinition): AgentDefInfo {
  return {
    name: def.name,
    agent_type: def.agentType,
    template: def.template,
    inline_prompt: def.inlinePrompt,
    tags: [...def.tags],
    scope: def.scope,
    available_in_command_dialog: def.availableInCommandDialog,
    icon: def.icon,
    command: def.command,
    ...(def.role === null ? {} : { role: def.role }),
  };
}

export function swarmDefInfo(swarm: SwarmDefinition): SwarmDefInfo {
  return {
    name: swarm.name,
    worktree_count: swarm.worktreeCount,
    worktree_template: swarm.worktreeTemplate,
    roster: swarm.roster.map((item) => ({
      agent_def: item.agentDef,
      role: item.role,
      quantity: item.quantity,
    })),
    include_terminal: swarm.includeTerminal,
    scope: swarm.scope,
  };
}

/** What the palette lists of the saved definitions. */
const PALETTE_KINDS = ['agent', 'swarm'] as const;

/** Swift `AgentVariant.addedAgents`: the agents added in Settings › Agents. */
const added = (app: AppState) => agentConfigStateFor(app).addedAgents;

/** Swift `ProjectState.worktreePaletteDestination`: where the palette's worktree actions create. */
interface WorktreePaletteDestination {
  /** Where Worktree creates, which is always the project level. */
  readonly subtitle: string;
  /** Where Child Worktree creates under; null when no worktree is selected, so it is not offered. */
  readonly childSubtitle: string | null;
}

function projectItems(
  app: AppState,
  definitions: DefinitionsState,
  includeWorktree: boolean,
  includeSwarms: boolean,
  worktreeDestination: WorktreePaletteDestination,
): CommandPaletteItem[] {
  const variants = includeWorktree ? variantsWithWorktree(added(app)) : allVariants(added(app));
  return buildItems({
    builtInVariants: variants,
    worktreeSubtitle: worktreeDestination.subtitle,
    childWorktreeSubtitle: worktreeDestination.childSubtitle,
    agents: definitions.items.agent.map(agentDefInfo),
    swarms: includeSwarms ? definitions.items.swarm.map(swarmDefInfo) : [],
    preferredOrder: palettePreferences().commandPaletteOrder,
  });
}

/** Swift `FileIndex.list(root:host:)`: local through the backend, remote through the daemon. */
async function listFiles(
  root: string | null,
  project: ProjectState | null,
): Promise<PaletteFileEntry[]> {
  if (root === null) return [];
  try {
    if (project?.isRemote === true) {
      const response = await project.client.send({
        type: 'fs_list',
        path: root,
        recursive: true,
        max_entries: remoteListingLimit(),
      });
      return response.type === 'fs_list_result' ? entriesFromListing(root, response.entries) : [];
    }
    return await fileIndex(root);
  } catch (error) {
    console.error('PurePoint: palette file index failed', error);
    return [];
  }
}

import { pickFolder } from '../../services/dialog.ts';
import { useMachineSheets } from '../sidebar/machineSheets.ts';

export function showMachinePalette(app: AppState, machineId: string): void {
  const machine = app.machines.find((candidate) => candidate.machine.id === machineId);
  if (machineId !== 'local' && machine?.discoverHome === undefined) return;
  void requestPaletteOpen(async () => {
    try {
      const home =
        machine === undefined ? await app.discoverLocalHome() : await machine.discoverHome?.();
      const info = home?.homeInfo;
      if (home === undefined || info == null) return;
      const name = machine?.machine.name ?? app.localMachineName;
      const catalog = await home.client.send({ type: 'get_config', project_root: info.scope });
      const available =
        catalog.type === 'config_report' ? catalog.agents.filter((agent) => agent.available) : [];
      const variants = allVariants([]);
      const choices = available.map<AgentVariant>(
        (agent) =>
          variants.find((variant) => variant.id === (agent.id ?? agent.name)) ?? {
            id: agent.id ?? agent.name,
            displayName: agent.name,
            icon: 'cpu',
            subtitle: 'Agent',
            promptPlaceholder: 'Enter prompt…',
            kind: 'agent' as const,
          },
      );
      showPalette({
        items: [
          ...(info.available ? [TERMINAL, ...choices].map(builtInItem) : []),
          { kind: 'addProject' },
        ],
        scopeLabel: info.available ? `${name} / Home · ${info.cwd}` : `${name} / Home unavailable`,
        onSelect: (result) => {
          if (result.kind === 'addProject') {
            if (machine !== undefined) {
              useMachineSheets.getState().openFolderPicker(machineId, info.scope);
            } else {
              void (async () => {
                try {
                  const path = await pickFolder({
                    title: 'Choose a folder to add as a Git project',
                  });
                  if (path !== null) await app.addLocalGitProject(path, info.scope);
                } catch (error) {
                  app.showError(String(error));
                }
              })();
            }
          } else {
            home.handlePaletteResult(
              result,
              { kind: 'environment', id: machineId },
              async () => {},
            );
          }
        },
      });
    } catch (error) {
      app.showError(String(error));
    }
  });
}

// MARK: Entry points

function showForProject(
  app: AppState,
  project: ProjectState,
  selection: SidebarSelection | null,
  includeWorktree: boolean,
  includeSwarms: boolean,
): void {
  const definitions = definitionsStateFor(app);
  const parent = project.worktreeParentForSelection(selection);
  // Worktree always creates at the project level; only Child Worktree uses the selected worktree.
  const branch = project.worktrees.find(({ id }) => id === parent)?.branch;
  const destination: WorktreePaletteDestination = {
    subtitle: `Create in ${project.projectName}`,
    childSubtitle: parent === null ? null : `Create under ${branch ?? parent}`,
  };
  void requestPaletteOpen(async () => {
    await definitions.loadAll(app.libraryProjectRoots, PALETTE_KINDS);
    const location = app.spawnLocationChoice(project.projectId);
    showPalette({
      items: projectItems(app, definitions, includeWorktree, includeSwarms, destination),
      location,
      roles: (at) => app.rolesAt(project, at),
      onSelect: (result, chosen) => {
        // On the computer the Location chose (MESH-FOUNDATION): here with the selection, else at
        // that computer's checkout's root.
        app.startAtLocation(project, result, chosen, (target, here) => {
          target.handlePaletteResult(
            result,
            here ? selection : null,
            async (root, name) => {
              const { error } = await definitions.runSwarm(root, name);
              if (error !== null) app.showError(error);
            },
            here ? parent : null,
          );
        });
      },
    });
    refineShown(app, location);
  });
}

/** Lays the local daemon's report over the shown palette's Location once it arrives. */
function refineShown(app: AppState, location: SpawnLocationChoice | null): void {
  const shown = shownPaletteId();
  if (location === null || shown === null) return;
  void app.refinedSpawnLocations(location).then((options) => {
    if (options !== null) refineLocation(shown, options);
  });
}

/** Swift `showNewAgentPalette()` (File › New Agent…). */
export function showNewAgentPalette(app: AppState): void {
  const selection = app.activeSidebarSelection;
  if (selection?.kind === 'environment') {
    showMachinePalette(app, selection.id);
    return;
  }
  const selectedProject =
    selection?.kind === 'workspace' ? app.projectStateForWorkspace(selection.id) : null;
  if (selectedProject?.isMachineHome === true) {
    showMachinePalette(app, selectedProject.machineId ?? 'local');
    return;
  }
  const projectId =
    (selection?.kind === 'worktree' ? selection.projectId : undefined) ?? app.activeProjectRoot;
  const project = projectId === null ? (app.projects[0] ?? null) : app.projectState(projectId);
  if (project === null) {
    showMachinePalette(app, 'local');
    return;
  }
  showForProject(app, project, selection, true, true);
}

/** The sidebar's New and add buttons; `null` opens it as New Agent does. */
export function openCommandPalette(app: AppState, request: CommandPaletteRequest | null): void {
  if (request === null) {
    showNewAgentPalette(app);
    return;
  }
  if (
    request.selection?.kind === 'worktree' &&
    request.selection.projectId !== undefined &&
    request.selection.projectId !== request.projectId
  )
    return;
  const project = app.projectState(request.projectId);
  if (project === null) return;
  showForProject(
    app,
    project,
    request.selection,
    request.includeWorktree,
    request.selection === null,
  );
}

/** Shows the tab a palette choice filled, in a focused pane. */
function focusSurface(app: AppState, workspaceId: string, surfaceId: number): void {
  const registry = app.registry;
  const workspace = registry?.workspace(workspaceId) ?? null;
  if (registry === null || workspace === null) return;
  const leafId = leafIdOfSurface(workspace, surfaceId);
  if (leafId === null) return;
  registry.selectTab(workspaceId, surfaceId);
  registry.setFocus(workspaceId, leafId);
}

/**
 * What an empty tab does with the palette's choice (Swift `PaneCellView.fillSurface`). An agent for
 * another computer opens in its own workspace there, since a tab holds only its own computer's
 * agents; the tab it was asked for in then closes, unless it is its pane's only one.
 */
export function fillSurface(
  app: AppState,
  workspaceId: string,
  surfaceId: number,
  result: CommandPaletteResult,
  location: SpawnLocationChoice | null,
): void {
  const registry = app.registry;
  const project = app.projectStateForWorkspace(workspaceId);
  if (registry === null || project === null) return;
  app.startAtLocation(project, result, location, (target, here) => {
    if (here) {
      fill(app, registry, project, workspaceId, surfaceId, result);
      return;
    }
    target.handlePaletteResult(result, null, undefined, null, () => {
      registry.closeLeftoverTab(workspaceId, surfaceId);
    });
  });
}

function fill(
  app: AppState,
  registry: WorkspaceRegistry,
  project: ProjectState,
  workspaceId: string,
  surfaceId: number,
  result: CommandPaletteResult,
): void {
  switch (result.kind) {
    case 'spawnBuiltIn':
      project.spawnAgentForSurface({
        agent: result.variant.id,
        prompt: result.prompt ?? '',
        workspaceId,
        surfaceId,
        role: result.role,
      });
      break;
    case 'spawnAgentDef':
      project.withAgentLaunch(result.def, result.prompt, (launch) => {
        project.spawnAgentForSurface({ ...launch, workspaceId, surfaceId, role: result.role });
      });
      break;
    case 'runSwarm':
    case 'addProject':
    case 'createWorktree':
      return;
    case 'openFilePane':
      registry.openFile(workspaceId, surfaceId, result.path);
      break;
    case 'openBrowserPane':
      registry.openBrowser(workspaceId, surfaceId);
      break;
    case 'openSimulatorPane':
      registry.openSimulator(workspaceId, surfaceId);
      break;
  }
  focusSurface(app, workspaceId, surfaceId);
}

/** Swift `EmptyTabView.openCommandPalette`: fill a tab with an agent, files, a browser or a simulator. */
export function openEmptyTabPalette(app: AppState, workspaceId: string, surfaceId: number): void {
  const definitions = definitionsStateFor(app);
  const rootPath = app.fileRoot(workspaceId);
  const project = app.projectStateForWorkspace(workspaceId);
  void requestPaletteOpen(async () => {
    const [, files] = await Promise.all([
      definitions.loadAll(app.paletteProjectRoots(workspaceId), PALETTE_KINDS),
      listFiles(rootPath, project),
    ]);
    const location = project === null ? null : app.spawnLocationChoice(project.projectId, true);
    showPalette({
      location,
      roles: project === null || project.isMachineHome ? null : (at) => app.rolesAt(project, at),
      items: buildItems({
        builtInVariants: allVariants(added(app)),
        agents: definitions.items.agent.map(agentDefInfo),
        swarms: [],
        includeFiles: project?.isMachineHome !== true,
        includeBrowser: canOpenProjectBrowser(project),
        includeSimulator: canOpenProjectSimulator(project),
        files,
        preferredOrder: palettePreferences().commandPaletteOrder,
      }),
      onSelect: (result, chosen) => {
        fillSurface(app, workspaceId, surfaceId, result, chosen);
      },
    });
    refineShown(app, location);
  });
}
