// The command palette's view (WIN-7.5): rows, filtering, keyboard navigation and the naming and
// prompt steps, as CommandPalettePanel.swift and CommandPaletteRowView.swift behave.
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  FILES_ITEM,
  agentDefItem,
  buildItems,
  builtInItem,
  fileItem,
  swarmItem,
} from '../../model/commandPalette.ts';
import { agentDef, swarmDef } from '../../model/commandPaletteFixtures.ts';
import { CLAUDE, TERMINAL, WORKTREE, variantsWithWorktree } from '../../model/agentVariant.ts';
import { selection as sidebarSelection } from '../../model/sidebarItem.ts';
import {
  PROJECT_ROOT,
  adoptingWorkspace,
  agentContent,
  browserContent,
  focusedSurface,
  surfaceById,
} from '../../model/workspace.ts';
import { makeWorktreeModel } from '../../model/workspaceModel.ts';
import type { AgentStatusReport, Request, Response } from '../../protocol';
import { AppState } from '../../state/appState.ts';
import { ProjectState } from '../../state/projectState.ts';
import { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import {
  ManualScheduler,
  MemoryWorkspacePersistence,
} from '../../state/workspaceRegistry.fixtures.ts';
import { makeTestApp } from '../shell/testApp.ts';
import { CommandPaletteHost, CommandPalettePanel, PROMPT_HINT } from './CommandPalettePanel.tsx';
import { fillSurface, openCommandPalette, showNewAgentPalette } from './openPalette.ts';
import { MAX_FILE_RESULTS, filterPaletteItems, isSubsequence } from './paletteFilter.ts';
import {
  dismissPalette,
  isPaletteVisible,
  refineLocation,
  requestPaletteOpen,
  showPalette,
  shownPaletteId,
} from './paletteStore.ts';

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

afterEach(() => {
  act(() => {
    dismissPalette();
  });
});

const reviewer = agentDef('reviewer', { tags: ['review'], template: 'review-pr' });
const quick = agentDef('quick-fix', { inline_prompt: 'Fix the build' });
const hidden = agentDef('hidden', { available_in_command_dialog: false });
const fleet = swarmDef('fleet', { worktree_count: 2, roster: [{ agent_def: 'a', role: 'r' }] });

function projectItems(): CommandPaletteItem[] {
  return buildItems({
    builtInVariants: variantsWithWorktree(),
    agents: [reviewer, quick, hidden],
    swarms: [fleet],
  });
}

function setup(
  options: {
    items?: CommandPaletteItem[];
    initialItem?: CommandPaletteItem | null;
  } = {},
) {
  const onSelect = vi.fn<(result: CommandPaletteResult) => void>();
  const onDismiss = vi.fn();
  render(
    <CommandPalettePanel
      items={options.items ?? projectItems()}
      initialItem={options.initialItem ?? null}
      onSelect={onSelect}
      onDismiss={onDismiss}
    />,
  );
  return { onSelect, onDismiss };
}

const rowNames = () =>
  screen
    .queryAllByTestId('palette-row')
    .map((row) => row.querySelector('.palette-row-name')?.textContent);
const highlighted = () =>
  screen
    .queryAllByTestId('palette-row')
    .find((row) => row.dataset.highlighted === 'true')
    ?.querySelector('.palette-row-name')?.textContent;
const search = () => screen.getByRole('combobox', { name: 'Filter' });
const key = (target: HTMLElement, name: string, init: KeyboardEventInit = {}) => {
  fireEvent.keyDown(target, { key: name, ...init });
};

describe('CommandPalettePanel rows', () => {
  it('lists built-ins, then the dialog agents, then swarms, with subtitles and badges', () => {
    setup();
    expect(rowNames()).toEqual([
      'Claude',
      'Codex',
      'OpenCode',
      'Terminal',
      'Worktree',
      'reviewer',
      'quick-fix',
      'fleet',
    ]);
    const rows = screen.getAllByTestId('palette-row');
    expect(rows[3]).toHaveTextContent('Shell session');
    expect(rows[5]).toHaveTextContent('Template: review-pr');
    expect(rows[5]?.querySelector('.palette-row-badge')).toHaveTextContent('Agent');
    expect(rows[6]).toHaveTextContent('Inline prompt');
    expect(rows[7]).toHaveTextContent('2 agents across 2 worktrees');
    expect(rows[7]?.querySelector('.palette-row-badge')).toHaveTextContent('Swarm');
    expect(rows[0]?.querySelector('.palette-row-badge')).toBeNull();
    // Icons: the variant's, then cpu for a definition without one, person.3 for a swarm.
    expect(rows[3]?.querySelector('svg')?.dataset.symbol).toBe('terminal');
    expect(rows[5]?.querySelector('svg')?.dataset.symbol).toBe('cpu');
    expect(rows[7]?.querySelector('svg')?.dataset.symbol).toBe('person.3');
  });

  it('opens with the search field focused and the first row highlighted', () => {
    setup();
    expect(search()).toHaveFocus();
    expect(search()).toHaveAttribute('placeholder', 'Type to filter...');
    expect(highlighted()).toBe('Claude');
  });

  it('shows file rows only for a query, with the language icon', () => {
    const items = [
      builtInItem(CLAUDE),
      FILES_ITEM,
      fileItem({ relativePath: 'src/EditorState.swift', absolutePath: '/p/src/EditorState.swift' }),
    ];
    setup({ items });
    expect(rowNames()).toEqual(['Claude', 'Files']);
    fireEvent.change(search(), { target: { value: 'edst' } });
    expect(rowNames()).toEqual(['EditorState.swift']);
    const row = screen.getByTestId('palette-row');
    expect(row).toHaveTextContent('src/EditorState.swift');
    expect(row.querySelector('.palette-row-badge')).toHaveTextContent('File');
    expect(row.querySelector('svg')?.dataset.symbol).toBe('swift');
  });
});

describe('CommandPalettePanel filtering', () => {
  it('ranks name prefixes, then name matches, then other text', () => {
    setup();
    fireEvent.change(search(), { target: { value: 'co' } });
    expect(rowNames()).toEqual(['Codex', 'OpenCode', 'Claude']);
    fireEvent.change(search(), { target: { value: 'review' } });
    expect(rowNames()).toEqual(['reviewer']);
  });

  it('highlights the first match, and nothing when nothing matches', () => {
    setup();
    fireEvent.change(search(), { target: { value: 'term' } });
    expect(rowNames()).toEqual(['Terminal']);
    expect(highlighted()).toBe('Terminal');
    fireEvent.change(search(), { target: { value: 'zzz' } });
    expect(rowNames()).toEqual([]);
    key(search(), 'Enter');
    // It covers the whole window: a chat's question behind it isn't being read.
    expect(screen.getByTestId('command-palette')).toHaveAttribute('aria-modal', 'true');
    expect(screen.getByTestId('command-palette')).toHaveAttribute('data-phase', 'selection');
  });

  it('keeps at most 30 files', () => {
    const files = Array.from({ length: 40 }, (_, i) =>
      fileItem({ relativePath: `a/file${String(i)}.ts`, absolutePath: `/p/a/file${String(i)}.ts` }),
    );
    const shown = filterPaletteItems([builtInItem(CLAUDE), ...files], 'file');
    expect(shown).toHaveLength(MAX_FILE_RESULTS);
    expect(filterPaletteItems(files, '')).toEqual([]);
  });

  it('matches subsequences in order only', () => {
    expect(isSubsequence('edst', 'editorstate')).toBe(true);
    expect(isSubsequence('tsde', 'editorstate')).toBe(false);
  });
});

describe('CommandPalettePanel keyboard', () => {
  it('moves the highlight with the arrows, stopping at the ends', () => {
    setup();
    key(search(), 'ArrowUp');
    expect(highlighted()).toBe('Claude');
    key(search(), 'ArrowDown');
    key(search(), 'ArrowDown');
    expect(highlighted()).toBe('OpenCode');
    for (let i = 0; i < 10; i += 1) key(search(), 'ArrowDown');
    expect(highlighted()).toBe('fleet');
    key(search(), 'ArrowUp');
    expect(highlighted()).toBe('quick-fix');
  });

  it('Enter on a built-in asks for the prompt, and Enter there spawns it', () => {
    const { onSelect } = setup();
    fireEvent.change(search(), { target: { value: 'term' } });
    key(search(), 'Enter');
    expect(screen.getByTestId('command-palette')).toHaveAttribute('data-phase', 'prompt');
    expect(screen.getByTestId('palette-item-header')).toHaveTextContent('Terminal');
    const prompt = screen.getByRole('textbox', { name: 'Prompt' });
    expect(prompt).toHaveFocus();
    expect(prompt).toHaveAttribute('placeholder', 'Enter initial command (optional)...');
    expect(screen.getByText(PROMPT_HINT)).toBeInTheDocument();
    fireEvent.change(prompt, { target: { value: '  ls -la  ' } });
    key(prompt, 'Enter', { shiftKey: true });
    expect(onSelect).not.toHaveBeenCalled();
    key(prompt, 'Enter');
    expect(onSelect).toHaveBeenCalledWith({
      kind: 'spawnBuiltIn',
      variant: TERMINAL,
      prompt: 'ls -la',
    });
  });

  it('an empty prompt spawns with no prompt', () => {
    const { onSelect } = setup();
    key(search(), 'Enter');
    key(screen.getByRole('textbox', { name: 'Prompt' }), 'Enter');
    expect(onSelect).toHaveBeenCalledWith({
      kind: 'spawnBuiltIn',
      variant: CLAUDE,
      prompt: null,
    });
  });

  it('Escape steps back to the full list, then dismisses', () => {
    const { onDismiss } = setup();
    fireEvent.change(search(), { target: { value: 'cod' } });
    key(search(), 'Enter');
    key(screen.getByRole('textbox', { name: 'Prompt' }), 'Escape');
    expect(screen.getByTestId('command-palette')).toHaveAttribute('data-phase', 'selection');
    expect(search()).toHaveValue('');
    expect(search()).toHaveFocus();
    expect(rowNames()).toHaveLength(8);
    expect(onDismiss).not.toHaveBeenCalled();
    key(search(), 'Escape');
    expect(onDismiss).toHaveBeenCalledOnce();
  });

  it('a definition with an inline prompt and a swarm run at once', () => {
    const { onSelect } = setup();
    fireEvent.change(search(), { target: { value: 'quick' } });
    key(search(), 'Enter');
    expect(onSelect).toHaveBeenLastCalledWith({
      kind: 'spawnAgentDef',
      def: quick,
      prompt: null,
    });
  });

  it('a click highlights a row and a double click chooses it', () => {
    const { onSelect } = setup({ items: [builtInItem(CLAUDE), swarmItem(fleet)] });
    const rows = screen.getAllByTestId('palette-row');
    const swarmRow = rows[1];
    if (swarmRow === undefined) throw new Error('no swarm row');
    fireEvent.mouseDown(swarmRow);
    expect(highlighted()).toBe('fleet');
    expect(search()).toHaveFocus();
    expect(onSelect).not.toHaveBeenCalled();
    fireEvent.doubleClick(swarmRow);
    expect(onSelect).toHaveBeenCalledWith({ kind: 'runSwarm', def: fleet });
  });

  it('a file row opens the file pane on it', () => {
    const file = { relativePath: 'README.md', absolutePath: '/p/README.md' };
    const { onSelect } = setup({ items: [FILES_ITEM, fileItem(file)] });
    fireEvent.change(search(), { target: { value: 'readme' } });
    key(search(), 'Enter');
    expect(onSelect).toHaveBeenCalledWith({ kind: 'openFilePane', path: '/p/README.md' });
  });

  it('lists Browser beside Files and opens it immediately as the top match for browser', () => {
    const items = buildItems({
      builtInVariants: [],
      agents: [],
      swarms: [],
      includeFiles: true,
      includeBrowser: true,
    });
    const { onSelect } = setup({ items });
    expect(rowNames()).toEqual(['Files', 'Browser']);
    expect(
      screen.getAllByTestId('palette-row')[1]?.querySelector('[data-symbol="globe"]'),
    ).not.toBeNull();
    for (const query of ['web', 'url', 'page', 'site']) {
      expect(filterPaletteItems(items, query).map((item) => item.kind)).toEqual(['browser']);
    }

    fireEvent.change(search(), { target: { value: 'browser' } });
    expect(rowNames()).toEqual(['Browser', 'Files']);
    key(search(), 'Enter');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith({ kind: 'openBrowserPane' });
  });

  it('fills the chosen pane, new tab, or split in the remote workspace that opened the palette', () => {
    const registry = new WorkspaceRegistry({
      persistence: new MemoryWorkspacePersistence(),
      scheduler: new ManualScheduler(),
    });
    const client = { send: () => Promise.resolve({ type: 'ok' } as const) };
    const app = new AppState({ registry, client, storage: null });
    const project = new ProjectState({ projectRoot: '/srv/project', machineId: 'studio', client });
    app.store.setState({ projects: [project], activeProjectRoot: 'C:\\another\\project' });
    const workspace = adoptingWorkspace('ag-terminal', PROJECT_ROOT);
    const id = workspace.id;
    registry.registerRemoteProject(project.projectId, [workspace], () => {});
    const layout = () => {
      const current = registry.workspace(id);
      if (current === null) throw new Error('Expected a workspace');
      return current;
    };

    registry.split(id, 0, 'vertical');
    const emptyPane = layout().focusedLeafId;
    const empty = focusedSurface(layout())?.id;
    const newTab = registry.newTab(id, 0);
    registry.split(id, 0, 'horizontal');
    const splitPane = layout().focusedLeafId;
    const split = focusedSurface(layout())?.id;
    for (const target of [empty, newTab, split]) {
      if (target == null) throw new Error('Expected an empty surface');
      fillSurface(app, id, target, { kind: 'openBrowserPane' }, null);
    }

    const browser = browserContent();
    expect(layout().panes[emptyPane]?.tabs).toEqual([{ id: empty, content: browser }]);
    expect(layout().panes[0]?.tabs).toEqual([
      { id: 0, content: agentContent('ag-terminal') },
      { id: newTab, content: browser },
    ]);
    expect(layout().panes[splitPane]?.tabs).toEqual([{ id: split, content: browser }]);
    expect(app.projectStateForWorkspace(id)).toBe(project);
  });
});

describe('CommandPalettePanel naming', () => {
  it('goes from an agent straight to its prompt, and back to the list, keeping the draft', () => {
    const { onSelect } = setup();
    key(search(), 'Enter');
    expect(screen.getByTestId('command-palette')).toHaveAttribute('data-phase', 'prompt');
    expect(screen.getByTestId('palette-item-header')).toHaveTextContent('Claude');
    expect(screen.queryByRole('textbox', { name: 'Name' })).toBeNull();
    const prompt = screen.getByRole('textbox', { name: 'Prompt' });
    expect(prompt).toHaveFocus();
    fireEvent.change(prompt, { target: { value: 'go' } });
    key(prompt, 'Escape');
    expect(search()).toHaveFocus();
    key(search(), 'Enter');
    expect(screen.getByRole('textbox', { name: 'Prompt' })).toHaveValue('go');
    key(screen.getByRole('textbox', { name: 'Prompt' }), 'Enter');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith({
      kind: 'spawnBuiltIn',
      variant: CLAUDE,
      prompt: 'go',
    });
  });

  it('a worktree takes a name with its branch preview and creates the worktree', () => {
    const { onSelect } = setup();
    fireEvent.change(search(), { target: { value: 'worktree' } });
    key(search(), 'Enter');
    const name = screen.getByRole('textbox', { name: 'Name' });
    expect(name).toHaveFocus();
    expect(name).toHaveAttribute('placeholder', 'e.g., fix-auth-bug');
    expect(screen.queryByRole('textbox', { name: 'Prompt' })).toBeNull();
    fireEvent.change(name, { target: { value: 'Fix Auth_Bug' } });
    expect(screen.getByTestId('palette-name-note')).toHaveTextContent('pu/fix-auth-bug');
    key(name, 'Enter');
    expect(onSelect).toHaveBeenCalledWith({
      kind: 'createWorktree',
      name: 'Fix Auth_Bug',
      nested: false,
    });
  });

  /** The project palette with a worktree selected; without one there is no child to offer. */
  function projectPalette(childWorktreeSubtitle: string | null): CommandPaletteItem[] {
    return buildItems({
      builtInVariants: variantsWithWorktree(),
      agents: [],
      swarms: [],
      worktreeSubtitle: 'Create in PurePoint',
      childWorktreeSubtitle,
    });
  }

  it('typing worktree inside a worktree takes the top-level action first', () => {
    const { onSelect } = setup({ items: projectPalette('Create under pu/integration') });
    fireEvent.change(search(), { target: { value: 'worktree' } });
    // Both worktree actions match. Enter takes Worktree, which creates at the project level
    // wherever the selection is, so creating several in a row never nests them.
    expect(rowNames()).toEqual(['Worktree', 'Child Worktree']);
    expect(highlighted()).toBe('Worktree');
    key(search(), 'Enter');
    const name = screen.getByRole('textbox', { name: 'Name' });
    expect(name).toHaveFocus();
    fireEvent.change(name, { target: { value: 'slice' } });
    key(name, 'Enter');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith({
      kind: 'createWorktree',
      name: 'slice',
      nested: false,
    });
  });

  it('a child worktree takes a name and says which branch it creates under', () => {
    const { onSelect } = setup({ items: projectPalette('Create under pu/integration') });
    fireEvent.change(search(), { target: { value: 'child' } });
    expect(rowNames()).toEqual(['Child Worktree']);
    expect(screen.getAllByTestId('palette-row')[0]).toHaveTextContent(
      'Create under pu/integration',
    );
    key(search(), 'Enter');
    const name = screen.getByRole('textbox', { name: 'Name' });
    expect(name).toHaveFocus();
    expect(screen.queryByRole('textbox', { name: 'Prompt' })).toBeNull();
    fireEvent.change(name, { target: { value: 'Part 2' } });
    expect(screen.getByTestId('palette-name-note')).toHaveTextContent('pu/part-2');
    key(name, 'Enter');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith({
      kind: 'createWorktree',
      name: 'Part 2',
      nested: true,
    });
  });

  it('the palette offers no child worktree while nothing in a worktree is selected', () => {
    setup({ items: projectPalette(null) });
    expect(rowNames()).toEqual(['Claude', 'Codex', 'OpenCode', 'Terminal', 'Worktree']);
  });

  it('an initial item goes straight to its step', () => {
    setup({ items: [builtInItem(TERMINAL)], initialItem: builtInItem(TERMINAL) });
    expect(screen.getByTestId('command-palette')).toHaveAttribute('data-phase', 'prompt');
    expect(screen.getByRole('textbox', { name: 'Prompt' })).toHaveFocus();
  });

  it('a definition with an inline prompt spawns at once', () => {
    const { onSelect } = setup({ items: [agentDefItem(quick)] });
    key(search(), 'Enter');
    expect(onSelect).toHaveBeenCalledExactlyOnceWith({
      kind: 'spawnAgentDef',
      def: quick,
      prompt: null,
    });
  });
});

describe('CommandPaletteHost', () => {
  it.each(['New Agent', 'sidebar New'])(
    '%s launches separately from the workspace that opened the palette',
    async (entryPoint) => {
      const root = '/fixture/project';
      const persistence = new MemoryWorkspacePersistence();
      const registry = new WorkspaceRegistry({ persistence, scheduler: new ManualScheduler() });
      const terminal: AgentStatusReport = {
        id: 'ag-terminal',
        name: 'Existing terminal',
        agent_type: 'terminal',
        mode: 'terminal',
        status: 'running',
        pid: null,
        exit_code: null,
        idle_seconds: null,
        worktree_id: null,
        started_at: '',
        suspended: false,
      };
      const otherTerminal = { ...terminal, id: 'ag-other', name: 'Other workspace' };
      const spawned = vi.fn<(request: Extract<Request, { type: 'spawn' }>) => void>();
      const client = {
        send(request: Request): Promise<Response> {
          if (request.type !== 'spawn') return Promise.resolve({ type: 'ok' });
          spawned(request);
          return Promise.resolve({
            type: 'spawn_result',
            worktree_id: null,
            agent_id: 'ag-chat',
            status: 'running',
          });
        },
      };
      const app = new AppState({ registry, client, startProject: () => {}, storage: null });
      app.openProject(root);
      const project = app.projectState(root);
      if (project === null) throw new Error('Expected an open project');
      project.applyStatusEvent([], [terminal, otherTerminal]);
      const id = 'ws-ag-terminal';
      await waitFor(() => {
        expect(registry.workspace(id)).not.toBeNull();
      });
      registry.activate(id);
      registry.split(id, 0, 'vertical');
      const split = registry.workspace(id);
      const originalSplitTab = split === null ? null : focusedSurface(split);
      if (split === null || originalSplitTab === null) throw new Error('Expected an empty split');
      const selection = { kind: 'workspace', id } as const;
      const otherSelection = { kind: 'workspace', id: 'ws-ag-other' } as const;
      app.updateActiveProject(selection);
      render(<CommandPaletteHost />);
      if (entryPoint === 'New Agent') showNewAgentPalette(app);
      else openCommandPalette(app, null);
      await screen.findByRole('combobox', { name: 'Filter' });
      fireEvent.change(search(), { target: { value: 'Claude' } });
      key(search(), 'Enter');
      registry.activate(otherSelection.id);
      app.updateActiveProject(otherSelection);
      key(screen.getByRole('textbox', { name: 'Prompt' }), 'Enter');

      await waitFor(() => {
        expect(spawned).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ root: true }));
        expect(spawned.mock.calls[0]?.[0]).not.toHaveProperty('placement');
      });
      const chat = {
        ...terminal,
        id: 'ag-chat',
        agent_type: 'claude',
        mode: 'chat',
      } as const;
      project.applyStatusEvent([], [terminal, otherTerminal, chat]);
      await waitFor(() => {
        expect(project.agent('ag-chat')?.isChat).toBe(true);
        expect(registry.workspaceIdForAgent('ag-chat')).toBe('ws-ag-chat');
      });
      expect(registry.activeWorkspaceId).toBe(otherSelection.id);
      registry.activate(id);
      registry.saveNow(root);
      const restored = new WorkspaceRegistry({ persistence, scheduler: new ManualScheduler() });
      restored.reconcile(root, project.rootAgents, []);
      expect(restored.workspaces(root).map((workspace) => workspace.id)).toEqual([
        id,
        otherSelection.id,
        'ws-ag-chat',
      ]);
      const workspace = restored.workspace(id);
      if (workspace === null) throw new Error('Expected to restore the original workspace');
      expect(workspace.panes[split.focusedLeafId]?.tabs).toEqual([originalSplitTab]);
      expect(surfaceById(workspace, 0)?.content).toEqual(agentContent('ag-terminal'));
    },
  );

  it('uses local Home for New Agent when no project is open', async () => {
    const app = new AppState({
      client: {
        send(request): Promise<Response> {
          if (request.type === 'open_machine_home') {
            return Promise.resolve({
              type: 'machine_home',
              scope: '/private/machine-home',
              cwd: '/users/example',
              available: true,
            });
          }
          return Promise.resolve({ type: 'ok' });
        },
      },
      startProject: () => {},
      storage: null,
    });
    render(<CommandPaletteHost />);

    showNewAgentPalette(app);

    await screen.findByText('This PC / Home · /users/example');
    expect(screen.getByText('Terminal', { exact: true })).toBeInTheDocument();
    expect(screen.getByText('Add Project…')).toBeInTheDocument();
    expect(screen.queryByText('Worktree', { exact: true })).toBeNull();
  });

  it('opens New Agent for the open project when nothing is selected', async () => {
    const app = new AppState({
      client: { send: (): Promise<Response> => Promise.resolve({ type: 'ok' }) },
      startProject: () => {},
      storage: null,
    });
    app.openProject('/fixture/project');
    app.updateActiveProject(null);
    render(<CommandPaletteHost />);

    showNewAgentPalette(app);

    expect(await screen.findByText('Create in project')).toBeInTheDocument();
    expect(screen.queryByText(/This machine/)).toBeNull();
  });

  it('says where each worktree action creates, from the selection it opened with', async () => {
    const root = 'C:\\work\\purepoint';
    const app = makeTestApp();
    app.openProject(root);
    const project = app.projectState(root);
    if (project === null) throw new Error('Expected an open project');
    project.store.setState({
      worktrees: [
        makeWorktreeModel({
          id: 'wt-1',
          name: 'integration',
          path: `${root}\\.pu\\worktrees\\wt-1`,
          branch: 'pu/integration',
          status: 'active',
          agents: [],
        }),
      ],
    });
    render(<CommandPaletteHost />);
    const subtitleOf = (name: string): string | undefined =>
      screen
        .getAllByTestId('palette-row')
        .find((row) => row.querySelector('.palette-row-name')?.textContent === name)
        ?.querySelector('.palette-row-subtitle')?.textContent;

    app.updateActiveProject(sidebarSelection.worktree('wt-1', root));
    showNewAgentPalette(app);
    await screen.findByRole('combobox', { name: 'Filter' });
    // Worktree stays a top-level action; Child Worktree names the branch it creates under.
    expect(subtitleOf('Worktree')).toBe('Create in purepoint');
    expect(subtitleOf('Child Worktree')).toBe('Create under pu/integration');
    act(() => {
      dismissPalette();
    });

    app.updateActiveProject(sidebarSelection.project(root));
    showNewAgentPalette(app);
    await screen.findByRole('combobox', { name: 'Filter' });
    expect(subtitleOf('Worktree')).toBe('Create in purepoint');
    expect(screen.queryByText('Child Worktree')).toBeNull();
  });

  it('shows the presented palette, dismisses it on a click outside and after a choice', () => {
    const onSelect = vi.fn();
    render(<CommandPaletteHost />);
    expect(screen.queryByTestId('command-palette')).toBeNull();
    act(() => {
      showPalette({ items: [builtInItem(WORKTREE)], onSelect });
    });
    expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    fireEvent.pointerDown(screen.getByTestId('palette-backdrop'));
    expect(screen.queryByTestId('command-palette')).toBeNull();

    act(() => {
      showPalette({ items: [builtInItem(WORKTREE)], onSelect });
    });
    key(search(), 'Enter');
    key(screen.getByRole('textbox', { name: 'Name' }), 'Enter');
    expect(onSelect).toHaveBeenCalledWith(
      { kind: 'createWorktree', name: null, nested: false },
      null,
    );
    expect(isPaletteVisible()).toBe(false);
    expect(screen.queryByTestId('command-palette')).toBeNull();
  });

  it('shows the Location from the start, says where each item goes, and starts nothing on a computer it cannot use', () => {
    const onSelect = vi.fn();
    const computer = (id: string, name: string, reason: string | null = null) => ({
      id,
      machineId: id === 'local' ? null : id,
      name,
      checkoutId: `${id}|/r`,
      reason,
      warning: null,
    });
    const saved: CommandPaletteItem = {
      kind: 'agentDef',
      def: {
        name: 'Reviewer',
        agent_type: 'claude',
        template: null,
        inline_prompt: 'Review it',
        tags: [],
        scope: 'local',
        available_in_command_dialog: true,
        icon: null,
        command: null,
      },
    };
    render(<CommandPaletteHost />);
    act(() => {
      showPalette({
        items: [saved, { kind: 'files' }],
        location: {
          projectId: 'p-abcdefghijklmnop',
          options: [computer('local', 'Windows'), computer('s1', 'studio')],
          selectedId: 's1',
          openedFromId: 's1',
          fillsTab: true,
        },
        onSelect,
      });
    });
    // Before anything is picked, on the tab's own computer.
    const menu = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Location' });
    expect(menu.value).toBe('s1');
    expect(screen.queryByRole('status')).toBeNull();

    fireEvent.keyDown(search(), { key: 'Tab', ctrlKey: true });
    expect(menu.value).toBe('local');
    expect(screen.getByRole('status')).toHaveTextContent(
      'Opens in its own workspace on Windows, not in this tab.',
    );
    key(search(), 'ArrowDown');
    expect(screen.getByRole('status')).toHaveTextContent('Files stays on studio.');

    act(() => {
      refineLocation(shownPaletteId() ?? -1, [
        computer('local', 'Windows', 'Windows is offline'),
        computer('s1', 'studio'),
      ]);
    });
    key(search(), 'ArrowUp');
    expect(screen.getByRole('status')).toHaveTextContent(
      'Windows is offline. Choose another location, or try again later.',
    );
    // The reason once: the chosen computer shows only its name.
    expect(menu.selectedOptions[0]?.text).toBe('Windows');
    // It would start at once; it stays open instead.
    key(search(), 'Enter');
    expect(onSelect).not.toHaveBeenCalled();
    expect(isPaletteVisible()).toBe(true);

    // Chosen with the mouse, typing goes back to the filter.
    menu.focus();
    fireEvent.pointerDown(menu);
    fireEvent.change(menu, { target: { value: 's1' } });
    expect(document.activeElement).toBe(search());
    key(search(), 'Enter');
    expect(onSelect).toHaveBeenCalledWith(
      expect.objectContaining({ kind: 'spawnAgentDef' }),
      expect.objectContaining({ selectedId: 's1' }),
    );
  });

  it('shows the Location for a new worktree, steps it with Ctrl+Tab, and answers with the computer chosen', () => {
    const onSelect = vi.fn();
    const location = {
      projectId: 'p-abcdefghijklmnop',
      options: [
        {
          id: 'local',
          machineId: null,
          name: 'Windows',
          checkoutId: '/r',
          reason: null,
          warning: null,
        },
        {
          id: 'a1',
          machineId: 'a1',
          name: 'attic',
          checkoutId: 'a1|/r',
          reason: 'attic is offline',
          warning: null,
        },
        { id: 'l1', machineId: 'l1', name: 'lab', checkoutId: null, reason: null, warning: null },
      ],
      selectedId: 'local',
      openedFromId: 'local',
      fillsTab: false,
    };
    render(<CommandPaletteHost />);
    act(() => {
      showPalette({ items: [builtInItem(WORKTREE)], location, onSelect });
    });
    key(search(), 'Enter');
    const menu = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Location' });
    expect(menu.value).toBe('local');
    expect([...menu.options].map((option) => [option.text, option.disabled])).toEqual([
      ['Windows', false],
      ['attic — attic is offline', true],
      ['lab (clones first)', false],
    ]);
    // Ctrl+Tab skips the computer that can't be used.
    fireEvent.keyDown(screen.getByRole('textbox', { name: 'Name' }), { key: 'Tab', ctrlKey: true });
    expect(screen.getByRole<HTMLSelectElement>('combobox', { name: 'Location' }).value).toBe('l1');
    key(screen.getByRole('textbox', { name: 'Name' }), 'Enter');
    expect(onSelect).toHaveBeenCalledWith(
      { kind: 'createWorktree', name: null, nested: false },
      expect.objectContaining({ selectedId: 'l1' }),
    );
  });

  it('stays on a computer that stops being available, says why, and starts nothing', () => {
    const onSelect = vi.fn();
    const option = (id: string, name: string, reason: string | null) => ({
      id,
      machineId: id === 'local' ? null : id,
      name,
      checkoutId: `${id}|/r`,
      reason,
      warning: null,
    });
    const local = option('local', 'Windows', null);
    const location = {
      projectId: 'p-abcdefghijklmnop',
      options: [local, option('s1', 'studio', null)],
      selectedId: 's1',
      openedFromId: 's1',
      fillsTab: false,
    };
    render(<CommandPaletteHost />);
    act(() => {
      showPalette({ items: [builtInItem(WORKTREE)], location, onSelect });
    });
    key(search(), 'Enter');
    act(() => {
      refineLocation(shownPaletteId() ?? -1, [
        local,
        option('s1', 'studio', "studio didn't answer in time"),
      ]);
    });
    const menu = () => screen.getByRole<HTMLSelectElement>('combobox', { name: 'Location' });
    expect(menu().value).toBe('s1');
    expect(screen.getByRole('status')).toHaveTextContent("studio didn't answer in time");
    key(screen.getByRole('textbox', { name: 'Name' }), 'Enter');
    expect(onSelect).not.toHaveBeenCalled();
    expect(isPaletteVisible()).toBe(true);

    // Only the person moves it.
    fireEvent.change(menu(), { target: { value: 'local' } });
    expect(screen.getByRole('status')).toHaveTextContent('Starts on Windows.');
    key(screen.getByRole('textbox', { name: 'Name' }), 'Enter');
    expect(onSelect).toHaveBeenCalledWith(
      { kind: 'createWorktree', name: null, nested: false },
      expect.objectContaining({ selectedId: 'local' }),
    );
  });

  it('a second open request toggles a shown palette closed without loading', async () => {
    const load = vi.fn(() => {
      showPalette({ items: [builtInItem(CLAUDE)], onSelect: vi.fn() });
    });
    await act(async () => {
      await requestPaletteOpen(load);
    });
    expect(isPaletteVisible()).toBe(true);
    act(() => {
      expect(requestPaletteOpen(load)).toBeNull();
    });
    expect(isPaletteVisible()).toBe(false);
    expect(load).toHaveBeenCalledOnce();
  });
});
