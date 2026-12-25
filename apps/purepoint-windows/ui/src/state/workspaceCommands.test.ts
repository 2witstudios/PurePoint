// Workspace commands an agent sends through the daemon (`workspace-event`), applied by
// `WorkspaceRegistry.applyWorkspaceCommand` and answered; the wording matches the macOS app's.
// AppState's forwarding of the event and its answer is covered in appState.test.ts.

import { describe, expect, it } from 'vitest';
import {
  agentContent,
  browserContent,
  fileContent,
  focusedSurface,
  paneCount,
  simulatorContent,
  tabCount,
  workspaceAgentIds,
  type Workspace,
} from '../model/workspace';
import { persistedSurface, surfaceFromPersisted } from '../model/workspacePersistence';
import { makeAgentModel, type AgentModel } from '../model/workspaceModel';
import type { WorkspaceAnswer, WorkspaceCommand } from '../protocol';
import { ManualScheduler, MemoryWorkspacePersistence } from './workspaceRegistry.fixtures';
import { WorkspaceRegistry } from './workspaceRegistry';
import { workspaceName } from './workspaceCommands';

const root = '/tmp/pp-workspace-commands';
const NOW = 1_700_000_000_000;

function agent(id: string): AgentModel {
  return makeAgentModel({
    id,
    name: `${id}-name`,
    agentType: 'claude',
    status: 'running',
    prompt: '',
    startedAt: '',
  });
}

/**
 * A registry showing `ws-ag-a` (one pane p0 holding ag-a as t0) in a 1600x900 area; each other
 * agent has a workspace of its own.
 */
function makeRegistry(agents: string[] = ['ag-a']): WorkspaceRegistry {
  const registry = new WorkspaceRegistry({
    persistence: new MemoryWorkspacePersistence(),
    scheduler: new ManualScheduler(),
  });
  registry.now = () => NOW;
  registry.reconcile(root, agents.map(agent), []);
  registry.activeWorkspaceId = 'ws-ag-a';
  registry.setViewportSize(1600, 900);
  return registry;
}

function ws(registry: WorkspaceRegistry, id = 'ws-ag-a'): Workspace {
  const found = registry.workspace(id);
  expect(found).not.toBeNull();
  return found as Workspace;
}

function run(
  registry: WorkspaceRegistry,
  command: WorkspaceCommand,
  caller: string | null = 'ag-a',
  workspace: string | null = null,
): WorkspaceAnswer {
  return registry.applyWorkspaceCommand(root, { caller, workspace, command });
}

const show = (browserTab: string): WorkspaceCommand => ({
  action: 'show_page',
  browser_tab: browserTab,
});

function pageTabs(workspace: Workspace, leafId: number): (string | null)[] {
  return (workspace.panes[leafId]?.tabs ?? []).map((surface) =>
    surface.content.kind === 'browser' ? surface.content.tabId : null,
  );
}

describe('show_page placement', () => {
  it('opens a page in a new pane right of the chat, keeping focus; the same page three times is one tab', () => {
    const registry = makeRegistry();

    const first = run(registry, show('T1'));
    expect(first.outcome).toBe('applied');
    expect(first.message).toBe('Opened the page as t1 in a new pane p1 to the right of your chat.');
    expect(ws(registry).focusedLeafId).toBe(0);

    for (let i = 0; i < 2; i += 1) {
      const again = run(registry, show('T1'));
      expect(again.outcome).toBe('unchanged');
      expect(again.message).toBe('Already open as t1 in p1.');
    }
    expect(paneCount(ws(registry))).toBe(2);
    expect(tabCount(ws(registry))).toBe(2);
  });

  it('brings an open page forward when another tab covers it', () => {
    const registry = makeRegistry();
    run(registry, show('T1'));
    run(registry, { action: 'open_tab', pane: 1 });

    const answer = run(registry, show('T1'));

    expect(answer.outcome).toBe('applied');
    expect(answer.message).toBe('Already open as t1 in p1; brought it forward.');
    expect(ws(registry).panes[1]?.activeTabId).toBe(1);
    expect(ws(registry).focusedLeafId).toBe(0);
  });

  it('puts four pages in one preview pane as four tabs', () => {
    const registry = makeRegistry();

    run(registry, show('T1'));
    const second = run(registry, show('T2'));
    run(registry, show('T3'));
    run(registry, show('T4'));

    expect(second.message).toBe('Opened the page as t2 in p1, beside your other pages.');
    const workspace = ws(registry);
    expect(paneCount(workspace)).toBe(2);
    expect(pageTabs(workspace, 1)).toEqual(['T1', 'T2', 'T3', 'T4']);
    expect(workspace.focusedLeafId).toBe(0);
  });

  it('with three panes adds a tab beside the chat instead of splitting, leaving the chat shown', () => {
    const registry = makeRegistry();
    registry.split('ws-ag-a', 0, 'vertical');
    registry.split('ws-ag-a', 1, 'horizontal');
    registry.setFocus('ws-ag-a', 0);

    const answer = run(registry, show('T1'));

    expect(answer.outcome).toBe('applied');
    const workspace = ws(registry);
    expect(paneCount(workspace)).toBe(3);
    const added = workspace.panes[0]?.tabs.at(-1);
    expect(added?.content).toEqual(browserContent('T1', null));
    expect(focusedSurface(workspace)?.content).toEqual(agentContent('ag-a'));
    expect(answer.message).toBe(
      `Opened the page as t${String(added?.id)} in p0, beside your chat; there is no room for another pane. Ask the person to look at it, or select it with \`pu tab select t${String(added?.id)}\`.`,
    );
  });

  it('never adds later pages to the chat’s pane as "your other pages", so the chat stays shown', () => {
    const registry = makeRegistry();
    registry.split('ws-ag-a', 0, 'vertical');
    registry.split('ws-ag-a', 1, 'horizontal');
    registry.setFocus('ws-ag-a', 0);

    run(registry, show('T1'));
    const second = run(registry, show('T2'));

    expect(second.message).not.toContain('beside your other pages');
    expect(focusedSurface(ws(registry))?.content).toEqual(agentContent('ag-a'));
    // Each goes right after the shown tab, the chat.
    expect(pageTabs(ws(registry), 0)).toEqual([null, 'T2', 'T1']);
  });

  it('in a narrow area adds a tab beside the chat instead of a pane under 480pt', () => {
    const registry = makeRegistry();
    registry.setViewportSize(800, 900);

    run(registry, show('T1'));

    expect(paneCount(ws(registry))).toBe(1);
    expect(pageTabs(ws(registry), 0)).toEqual([null, 'T1']);
  });

  it('without a caller shows the page beside the focused pane of the workspace on screen', () => {
    const registry = makeRegistry();

    const answer = run(registry, show('T1'), null);

    expect(answer.message).toBe('Opened the page as t1 in a new pane p1 to the right of p0.');
  });
});

describe('show_sim placement', () => {
  const showSim = (simId: string): WorkspaceCommand => ({ action: 'show_sim', sim_id: simId });

  it('opens a simulator beside the chat without moving focus, and reuses a pane already showing it', () => {
    const registry = makeRegistry();

    const first = run(registry, showSim('S1'));
    expect(first.outcome).toBe('applied');
    expect(first.message).toBe(
      'Opened the simulator as t1 in a new pane p1 to the right of your chat.',
    );
    expect(ws(registry).panes[1]?.tabs[0]?.content).toEqual(simulatorContent('S1', null));
    expect(ws(registry).panes[1]?.tabs[0]?.openedBy).toBe('ag-a');
    expect(ws(registry).focusedLeafId).toBe(0);

    const again = run(registry, showSim('S1'));
    expect(again.outcome).toBe('unchanged');
    expect(again.message).toBe('Already open as t1 in p1.');
    expect(paneCount(ws(registry))).toBe(2);
  });

  it('puts a second simulator beside the first', () => {
    const registry = makeRegistry();
    run(registry, showSim('S1'));

    const second = run(registry, showSim('S2'));

    expect(second.message).toBe('Opened the simulator as t2 in p1, beside your other simulators.');
  });

  it('shares one pane between the agent’s pages and simulators (APP-009)', () => {
    const registry = makeRegistry();
    run(registry, show('T1'));

    run(registry, showSim('S1'));

    expect(paneCount(ws(registry))).toBe(2);
    expect(ws(registry).panes[1]?.tabs.map((surface) => surface.content.kind)).toEqual([
      'browser',
      'simulator',
    ]);
  });

  it('never lets a page cover a simulator the person is driving', () => {
    const registry = makeRegistry();
    run(registry, showSim('S1'));
    registry.setSimDriven(root, 'S1', true);

    const added = run(registry, show('T1'));

    expect(added.message).toBe(
      'Opened the page as t2 in p1, behind the simulator the person is driving. Ask them to look at it.',
    );
    expect(ws(registry).panes[1]?.activeTabId).toBe(1);
    const again = run(registry, show('T1'));
    expect(again.outcome).toBe('unchanged');
    expect(again.message).toBe(
      'Already open as t2 in p1, behind the simulator the person is driving. Ask them to look at it.',
    );
    expect(ws(registry).panes[1]?.activeTabId).toBe(1);

    // Once the person hands it back, pages come forward again.
    registry.setSimDriven(root, 'S1', false);
    expect(run(registry, show('T1')).message).toBe('Already open as t2 in p1; brought it forward.');
    expect(ws(registry).panes[1]?.activeTabId).toBe(2);
  });

  it('tells the pane a simulator was shown again, so an ended stream attaches again', () => {
    const registry = makeRegistry();
    const shown: [string, number][] = [];
    const stop = registry.onSimShown((workspaceId, surfaceId) => {
      shown.push([workspaceId, surfaceId]);
    });
    run(registry, showSim('S1'));
    const again = run(registry, showSim('S1'));
    expect(again.message).toBe('Already open as t1 in p1.');
    expect(shown).toEqual([
      ['ws-ag-a', 1],
      ['ws-ag-a', 1],
    ]);
    stop();
    run(registry, showSim('S1'));
    expect(shown).toHaveLength(2);
  });

  it('never lets a second simulator cover one the person is driving', () => {
    const registry = makeRegistry();
    run(registry, showSim('S1'));
    registry.setSimDriven(root, 'S1', true);

    const second = run(registry, showSim('S2'));

    expect(second.message).toBe(
      'Opened the simulator as t2 in p1, behind the simulator the person is driving. Ask them to look at it.',
    );
    expect(ws(registry).panes[1]?.activeTabId).toBe(1);
  });

  it('says it connected again when a shown simulator’s stream had ended', () => {
    const registry = makeRegistry();
    run(registry, showSim('S1'));
    registry.setSimEnded(root, 'S1', true);

    const again = run(registry, showSim('S1'));

    expect(again.outcome).toBe('applied');
    expect(again.message).toBe('Already open as t1 in p1; connected to it again.');
    registry.setSimEnded(root, 'S1', false);
    expect(run(registry, showSim('S1')).outcome).toBe('unchanged');
  });

  it('lists a simulator tab in the workspace an agent reads', () => {
    const registry = makeRegistry();
    run(registry, showSim('S1'));

    const tab = run(registry, { action: 'snapshot', all: false }).snapshot?.panes[1]?.tabs[0];

    expect(tab).toMatchObject({
      content: 'simulator',
      sim_id: 'S1',
      title: 'Simulator',
    });
  });
});

describe('split guard', () => {
  it('refuses a split that leaves panes under the minimum width', () => {
    const registry = makeRegistry();
    registry.setViewportSize(800, 900);

    const answer = run(registry, { action: 'split_pane', side: 'right' });

    expect(answer.outcome).toBe('refused');
    expect(answer.message).toBe(
      'Splitting p0 would leave panes 400pt wide, under the 480pt minimum; open a tab in p0 instead.',
    );
    expect(paneCount(ws(registry))).toBe(1);
  });

  it('refuses a split below that leaves panes under the minimum height', () => {
    const registry = makeRegistry();
    registry.setViewportSize(1600, 400);

    const answer = run(registry, { action: 'split_pane', side: 'below' });

    expect(answer.message).toBe(
      'Splitting p0 would leave panes 200pt tall, under the 240pt minimum; open a tab in p0 instead.',
    );
  });

  it('refuses a fourth pane', () => {
    const registry = makeRegistry();
    run(registry, { action: 'split_pane', side: 'right' });
    run(registry, { action: 'split_pane', pane: 1, side: 'below' });

    const answer = run(registry, { action: 'open_tab', new_pane: 'right' });

    expect(answer.outcome).toBe('refused');
    expect(answer.message).toBe(
      'This workspace already has 3 panes; open a tab in one of them instead.',
    );
    expect(paneCount(ws(registry))).toBe(3);
  });

  it('applies a split with room, keeping the person’s focus', () => {
    const registry = makeRegistry();

    const answer = run(registry, { action: 'split_pane', side: 'right' });

    expect(answer.message).toBe('Split p0; new empty pane p1 is to the right.');
    expect(ws(registry).focusedLeafId).toBe(0);
  });

  it('with an unmeasured area applies only the pane-count rule', () => {
    const registry = makeRegistry();
    registry.setViewportSize(0, 0);

    expect(run(registry, { action: 'split_pane', side: 'right' }).outcome).toBe('applied');
  });
});

describe('workspace resolution', () => {
  it('acts on the caller’s own workspace, not the one on screen', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);

    const answer = run(registry, { action: 'split_pane', side: 'right' }, 'ag-b');

    expect(paneCount(ws(registry, 'ws-ag-b'))).toBe(2);
    expect(paneCount(ws(registry, 'ws-ag-a'))).toBe(1);
    expect(answer.snapshot?.id).toBe('ws-ag-b');
    expect(answer.snapshot?.name).toBe('ag-b-name');
    expect(answer.snapshot?.on_screen).toBe(false);
    expect(answer.snapshot?.person_in).toBe('ag-a-name');
    expect(registry.activeWorkspaceId).toBe('ws-ag-a');
  });

  it('a named workspace wins over the caller’s', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);

    run(registry, { action: 'split_pane', side: 'right' }, 'ag-a', 'ws-ag-b');

    expect(paneCount(ws(registry, 'ws-ag-b'))).toBe(2);
  });

  it('an unknown workspace, pane or tab is not found', () => {
    const registry = makeRegistry();

    expect(run(registry, { action: 'snapshot', all: false }, null, 'ws-nope')).toEqual({
      outcome: 'not_found',
      message: 'No workspace ws-nope.',
      snapshot: null,
      others: [],
    });
    expect(run(registry, { action: 'close_pane', pane: 9 }).message).toBe(
      'No pane p9 in ag-a-name.',
    );
    expect(run(registry, { action: 'select_tab', tab: 9 }).message).toBe('No tab t9 in ag-a-name.');
    expect(run(registry, { action: 'open_tab', agent_id: 'ag-ghost' }).message).toBe(
      'No agent ag-ghost.',
    );
  });
});

describe('snapshot', () => {
  it('lists panes in reading order with their regions as fractions', () => {
    const registry = makeRegistry();
    run(registry, { action: 'split_pane', side: 'right' });
    run(registry, { action: 'split_pane', pane: 0, side: 'below' });

    const answer = run(registry, { action: 'snapshot', all: false });

    expect(answer.outcome).toBe('unchanged');
    expect(answer.message).toBe('');
    const panes = answer.snapshot?.panes ?? [];
    expect(panes.map((pane) => pane.id)).toEqual([0, 1, 2]);
    expect(panes.map(({ x, y, width, height }) => [x, y, width, height])).toEqual([
      [0, 0, 0.5, 0.5],
      [0.5, 0, 0.5, 1],
      [0, 0.5, 0.5, 0.5],
    ]);
    expect(panes[0]?.focused).toBe(true);
    expect(panes[0]?.tabs[0]).toEqual({
      id: 0,
      shown: true,
      content: 'agent',
      title: 'ag-a-name',
      agent_id: 'ag-a',
      url: null,
      path: null,
      sim_id: null,
      opened_by: null,
      opened_at_ms: null,
    });
    expect(answer.snapshot?.on_screen).toBe(true);
    expect(answer.snapshot?.person_in).toBeNull();
  });

  it('with all lists the project’s other workspaces', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);

    const answer = run(registry, { action: 'snapshot', all: true });

    expect(answer.others).toEqual([
      { id: 'ws-ag-b', name: 'ag-b-name', on_screen: false, panes: 1, tabs: 1 },
    ]);
    expect(run(registry, { action: 'snapshot', all: false }).others).toEqual([]);
  });

  it('describes a page tab with its opener', () => {
    const registry = makeRegistry();
    run(registry, show('T1'));

    const tab = run(registry, { action: 'snapshot', all: false }).snapshot?.panes[1]?.tabs[0];

    expect(tab).toEqual({
      id: 1,
      shown: true,
      content: 'page',
      title: 'Page',
      agent_id: null,
      url: null,
      path: null,
      sim_id: null,
      opened_by: 'ag-a',
      opened_at_ms: NOW,
    });
  });
});

describe('tabs, panes and focus', () => {
  it('opens an agent’s tab without moving focus, taking it out of its own workspace', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);

    const answer = run(registry, { action: 'open_tab', agent_id: 'ag-b' });

    expect(answer.message).toBe('Opened ag-b-name as t1 in p0.');
    const workspace = ws(registry);
    expect(workspaceAgentIds(workspace)).toEqual(['ag-a', 'ag-b']);
    expect(workspace.panes[0]?.activeTabId).toBe(1);
    expect(registry.workspace('ws-ag-b')).toBeNull();
  });

  it('opens an empty tab in a new pane', () => {
    const registry = makeRegistry();

    const answer = run(registry, { action: 'open_tab', new_pane: 'below' });

    expect(answer.message).toBe('Opened an empty tab as t1 in a new pane p1 below.');
    expect(ws(registry).focusedLeafId).toBe(0);
  });

  it('focus_pane is the one command that moves focus', () => {
    const registry = makeRegistry();
    run(registry, { action: 'split_pane', side: 'right' });

    expect(run(registry, { action: 'focus_pane', direction: 'right' }).message).toBe('Focused p1.');
    expect(ws(registry).focusedLeafId).toBe(1);
    expect(run(registry, { action: 'focus_pane', pane: 1 }).message).toBe('p1 already has focus.');
    expect(run(registry, { action: 'focus_pane', direction: 'right' }).message).toBe(
      'No pane right of p1.',
    );
    // A direction starts from the person's focus, wherever the caller's chat is.
    expect(run(registry, { action: 'focus_pane', direction: 'left' }).message).toBe('Focused p0.');
  });

  it('selects a tab without moving focus', () => {
    const registry = makeRegistry();
    run(registry, { action: 'split_pane', side: 'right' });
    run(registry, { action: 'open_tab', pane: 1 });

    expect(run(registry, { action: 'select_tab', tab: 1 }).message).toBe('Showing t1 in p1.');
    expect(run(registry, { action: 'select_tab', tab: 1 }).message).toBe(
      't1 is already shown in p1.',
    );
    expect(ws(registry).focusedLeafId).toBe(0);
  });

  it('moves a tab to another pane at a 1-based position, or into a new pane', () => {
    const registry = makeRegistry();
    run(registry, { action: 'split_pane', side: 'right' });
    run(registry, { action: 'open_tab', pane: 0 });

    expect(run(registry, { action: 'move_tab', tab: 2, to_pane: 1, index: 1 }).message).toBe(
      'Moved t2 to p1.',
    );
    expect(ws(registry).panes[1]?.tabs.map((tab) => tab.id)).toEqual([2, 1]);
    expect(run(registry, { action: 'move_tab', tab: 2, new_pane: 'below' }).message).toBe(
      'Moved t2 to a new pane p2 below.',
    );
    expect(run(registry, { action: 'move_tab', tab: 0, new_pane: 'right' })).toMatchObject({
      outcome: 'unchanged',
      message: 't0 is the only tab in p0; it already has a pane of its own.',
    });
    expect(run(registry, { action: 'move_tab', tab: 0 }).message).toBe(
      'Name a pane to move t0 to, or a new pane.',
    );
  });

  it('refuses to close a tab or pane showing an agent, which would stop it', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);
    const killed: string[] = [];
    registry.onCloseAgent = (_, agentId) => killed.push(agentId);
    run(registry, { action: 'open_tab', agent_id: 'ag-b', new_pane: 'right' });

    expect(run(registry, { action: 'close_tab', tab: 1 })).toMatchObject({
      outcome: 'refused',
      message: 't1 shows ag-b-name; closing it would stop that agent.',
    });
    expect(run(registry, { action: 'close_pane', pane: 1 })).toMatchObject({
      outcome: 'refused',
      message:
        'p1 holds ag-b-name (t1); closing it would stop that agent. Move that tab to another pane first.',
    });
    expect(killed).toEqual([]);
    expect(workspaceAgentIds(ws(registry))).toEqual(['ag-a', 'ag-b']);
  });

  it('closes a tab that shows no agent', () => {
    const registry = makeRegistry();
    run(registry, { action: 'open_tab' });

    expect(run(registry, { action: 'close_tab', tab: 1 }).message).toBe('Closed t1.');
    expect(tabCount(ws(registry))).toBe(1);
  });

  it('closes a pane with its tabs, but not the only pane', () => {
    const registry = makeRegistry();
    expect(run(registry, { action: 'close_pane', pane: 0 })).toMatchObject({
      outcome: 'refused',
      message: 'p0 is the only pane; close its tabs instead.',
    });
    run(registry, { action: 'split_pane', side: 'right' });
    run(registry, { action: 'open_tab', pane: 1 });

    expect(run(registry, { action: 'close_pane', pane: 1 }).message).toBe(
      'Closed p1 and its 2 tabs.',
    );
    expect(paneCount(ws(registry))).toBe(1);
  });
});

describe('openers', () => {
  it('records who opened a tab and when, and keeps it through a save', () => {
    const registry = makeRegistry();
    run(registry, show('T1'));
    const page = ws(registry).panes[1]?.tabs[0];
    expect(page).toMatchObject({ openedBy: 'ag-a', openedAtMs: NOW });

    const persisted = persistedSurface(page as NonNullable<typeof page>);
    expect(JSON.parse(JSON.stringify(persisted))).toEqual({
      id: 1,
      kind: 'browser',
      browserTab: 'T1',
      openedBy: 'ag-a',
      openedAtMs: NOW,
    });
    expect(surfaceFromPersisted(persisted)).toEqual(page);
  });

  it('leaves a tab the person opens without an opener or time', () => {
    const registry = makeRegistry();

    const id = registry.newTab('ws-ag-a', 0) as number;

    const tab = ws(registry).panes[0]?.tabs.find((surface) => surface.id === id);
    expect(tab).toEqual({ id, content: { kind: 'empty' } });
  });

  it('keeps the opener when the tab’s content changes', () => {
    const registry = makeRegistry(['ag-a', 'ag-b']);
    run(registry, { action: 'open_tab' });

    registry.setAgent('ag-b', 'ws-ag-a', 1);

    expect(ws(registry).panes[0]?.tabs[1]).toEqual({
      id: 1,
      content: agentContent('ag-b'),
      openedBy: 'ag-a',
      openedAtMs: NOW,
    });
  });
});

describe('answers that match the macOS app', () => {
  it('compares the exact pane size, showing it in whole points', () => {
    const registry = makeRegistry();
    registry.setViewportSize(959, 900);

    const answer = run(registry, { action: 'split_pane', side: 'right' });

    expect(answer.outcome).toBe('refused');
    expect(answer.message).toBe(
      'Splitting p0 would leave panes 479pt wide, under the 480pt minimum; open a tab in p0 instead.',
    );
  });

  it('records the caller as the opener of the empty tab a split makes', () => {
    const registry = makeRegistry();

    run(registry, { action: 'split_pane', side: 'right' });

    expect(ws(registry).panes[1]?.tabs[0]).toMatchObject({ openedBy: 'ag-a', openedAtMs: NOW });
  });

  it('opens only agents the project is running', () => {
    const registry = makeRegistry();

    expect(run(registry, { action: 'open_tab', agent_id: 'ag-gone' })).toMatchObject({
      outcome: 'not_found',
      message: 'No agent ag-gone.',
    });
    expect(tabCount(ws(registry))).toBe(1);
  });

  it('adds a page beside the chat unselected even when the chat is not the shown tab', () => {
    const registry = makeRegistry();
    registry.split('ws-ag-a', 0, 'vertical');
    registry.split('ws-ag-a', 1, 'horizontal');
    registry.setFocus('ws-ag-a', 0);
    run(registry, { action: 'open_tab', pane: 0 });
    const shown = ws(registry).panes[0]?.activeTabId;

    const answer = run(registry, show('T1'));

    const added = ws(registry).panes[0]?.tabs.find((surface) => surface.content.kind === 'browser');
    expect(ws(registry).panes[0]?.activeTabId).toBe(shown);
    expect(answer.message).toBe(
      `Opened the page as t${String(added?.id)} in p0, beside your chat; there is no room for another pane. Ask the person to look at it, or select it with \`pu tab select t${String(added?.id)}\`.`,
    );
  });

  it('selects a page added where no chat of the caller is', () => {
    const registry = makeRegistry();
    registry.split('ws-ag-a', 0, 'vertical');
    registry.split('ws-ag-a', 1, 'horizontal');
    registry.setFocus('ws-ag-a', 1);

    const answer = run(registry, show('T1'), null);

    const added = ws(registry).panes[1]?.tabs.find((surface) => surface.content.kind === 'browser');
    expect(ws(registry).panes[1]?.activeTabId).toBe(added?.id);
    expect(answer.message).toBe(`Opened the page as t${String(added?.id)} in p1.`);
  });

  it('names a workspace as the sidebar does', () => {
    const names = (id: string): string | null => (id === 'ag-a' ? 'ag-a-name' : null);
    const registry = makeRegistry();
    const chat = ws(registry);
    expect(workspaceName(chat, names)).toBe('ag-a-name');
    expect(workspaceName(chat, () => null)).toBe('ag-a');
    const files: Workspace = {
      ...chat,
      panes: { 0: { tabs: [{ id: 0, content: fileContent('/p/src/main.rs') }], activeTabId: 0 } },
    };
    expect(workspaceName(files, names)).toBe('main.rs');
    const page: Workspace = {
      ...chat,
      panes: { 0: { tabs: [{ id: 0, content: browserContent() }], activeTabId: 0 } },
    };
    expect(workspaceName(page, names)).toBe(page.id);
  });

  it('names the workspace in not-found answers, and asks for an id when none is on screen', () => {
    const registry = makeRegistry();

    expect(run(registry, { action: 'close_pane', pane: 9 }).message).toBe(
      'No pane p9 in ag-a-name.',
    );
    expect(run(registry, { action: 'select_tab', tab: 9 }).message).toBe('No tab t9 in ag-a-name.');
    expect(run(registry, { action: 'snapshot' }, null, 'ws-nope').message).toBe(
      'No workspace ws-nope.',
    );
    registry.activeWorkspaceId = null;
    expect(run(registry, { action: 'snapshot' }, null).message).toBe(
      'No workspace of this project is on screen; name one with its id.',
    );
  });
});
