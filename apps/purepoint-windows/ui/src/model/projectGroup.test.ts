// The project-first sidebar (MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2). Port of
// purepoint-macosTests/ProjectGroupTests.swift and the project-first cases of
// SidebarOutlineModelTests.swift.
import { describe, expect, it } from 'vitest';
import { computerRows, makeMachine, makeProject } from './sidebarFixtures.ts';
import { makeWorktreeModel } from './workspaceModel.ts';
import {
  ALL_LOCATIONS,
  branchTitle,
  computerHues,
  filteredGroups,
  groupIndexBefore,
  groupKey,
  groupPrimary,
  stepTarget,
  identitiesByRoot,
  identityFromWire,
  repositoryName,
  machineLocation,
  appliedMigration,
  mergedOrder,
  migrateExpansion,
  movingGroup,
  parseLocationFilter,
  locationFilterRaw,
  resolvedLocationFilter,
  unreachableReason,
  type ProjectIdentity,
} from './projectGroup.ts';
import {
  checkoutRowKey,
  legacyMachineKey,
  rowKey,
  type MachineSnapshot,
  type ProjectSnapshot,
  type SidebarNode,
} from './sidebarItem.ts';
import {
  buildSidebarTree,
  isSettled,
  migrationRows,
  projectDrop,
  sidebarProjectGroups,
  sidebarRowPresentation,
} from './sidebarOutline.ts';
import { contextMenu } from './sidebarMenu.ts';
import {
  MACHINE_CHECKOUTS_KEY,
  MAX_SNAPSHOT_CHECKOUTS,
  MAX_SNAPSHOT_WORKTREES,
  MachineCheckoutSnapshotStore,
  machineCheckoutSnapshot,
  migrateMachineCheckouts,
  snapshotCheckout,
  snapshotIdentity,
  type MachineCheckoutEnvelope,
} from '../state/machineCheckoutSnapshotStore.ts';
import { MemoryStorage } from './sidebarFixtures.ts';

const RUNNING = { kind: 'connected', daemon: { kind: 'running' } } as const;

function identity(
  projectId: string | null,
  overrides: Partial<ProjectIdentity> = {},
): ProjectIdentity {
  return {
    projectId,
    remoteKey: projectId?.startsWith('p-') === true ? `github.com/o/${projectId.slice(2)}` : null,
    remoteUrl: null,
    defaultBranch: 'main',
    currentBranch: 'main',
    head: '0123456789abcdef',
    gitIdentityError: null,
    ...overrides,
  };
}

/** A checkout on this computer (projects passed to the tree directly are local). */
function local(root: string, id: ProjectIdentity | null, worktreeCount = 0): ProjectSnapshot {
  return { ...makeProject(root, { machineId: null, worktreeCount }), identity: id };
}

/** A checkout on `machine`. */
function remote(machine: string, root: string, id: ProjectIdentity | null): ProjectSnapshot {
  return { ...makeProject(root, { machineId: machine }), identity: id };
}

function computer(
  name: string,
  projects: readonly ProjectSnapshot[] = [],
  overrides: Partial<MachineSnapshot> = {},
): MachineSnapshot {
  const machine = makeMachine(name, { state: RUNNING, statusText: 'Connected', ...overrides });
  // Re-key the projects onto this machine's id, as its daemon would report them.
  return { ...machine, projects: projects.map((p) => ({ ...p, ...rekey(p, machine.id) })) };
}

function rekey(project: ProjectSnapshot, machineId: string): Pick<ProjectSnapshot, 'projectId'> {
  return { projectId: makeProject(project.projectRoot, { machineId }).projectId };
}

function groupRows(nodes: readonly SidebarNode[]) {
  return nodes.flatMap((node) => (node.kind === 'projectGroup' ? [node] : []));
}

function badge(node: SidebarNode | undefined): string | undefined {
  if (node === undefined) throw new Error('missing row');
  return sidebarRowPresentation(node, true).badge?.name;
}

describe('ProjectIdentity', () => {
  it('given wire fields, should decode them and treat an empty report as no identity', () => {
    expect(identityFromWire({})).toBeNull();
    expect(identityFromWire({ project_id: '', remote_key: null })).toBeNull();
    expect(identityFromWire({ project_id: 'p-x', current_branch: 'dev' })).toMatchObject({
      projectId: 'p-x',
      currentBranch: 'dev',
      remoteKey: null,
    });
    const map = identitiesByRoot([
      { project_root: '/a', project_id: 'p-a' },
      { project_root: '/b' },
    ]);
    expect(map.get('/a')?.projectId).toBe('p-a');
    expect(map.has('/b')).toBe(true);
    expect(map.get('/b')).toBeNull();
  });

  it('given a repo_name, should title the project in its original case', () => {
    // C1 Rev 2.1.2: `repo_name` keeps the remote path's case; `remote_key` is lowercased.
    const [entry] = (
      JSON.parse(
        '{"type":"projects_changed","projects":["/src/pp"],"identities":[{"project_root":"/src/pp","project_id":"p-purepointabcdefgh","remote_key":"github.com/2witstudios/purepoint","repo_name":"PurePoint","current_branch":"main"}]}',
      ) as { identities: { project_root: string }[] }
    ).identities;
    const decoded = identitiesByRoot(entry === undefined ? [] : [entry]).get('/src/pp') ?? null;
    expect(decoded?.repoName).toBe('PurePoint');
    expect(repositoryName(decoded)).toBe('PurePoint');
    const [group] = buildSidebarTree([local('/src/pp', decoded)], [], {});
    if (group === undefined) throw new Error('missing project');
    expect(sidebarRowPresentation(group, true).title).toBe('PurePoint');
    // An older daemon sends no repo_name: the remote key's tail, as before.
    expect(repositoryName(identity('p-purepoint'))).toBe('purepoint');
    expect(repositoryName({ ...identity('p-r'), repoName: '' })).toBe('r');
    // A computer's snapshot keeps it, so a seeded row is titled the same.
    const stored = MachineCheckoutSnapshotStore.inMemory();
    stored.save('m', machineCheckoutSnapshot([snapshotCheckout('/srv/pp', decoded, [])]));
    const seeded = stored.snapshot('m')?.checkouts[0];
    expect(seeded === undefined ? null : repositoryName(snapshotIdentity(seeded))).toBe(
      'PurePoint',
    );
  });

  it('given a detached HEAD, should title the checkout by its short SHA', () => {
    expect(branchTitle(identity('p-r', { currentBranch: null }))).toBe('detached at 0123456');
    expect(branchTitle(null)).toBeNull();
  });

  it('given no project ID (an older daemon), should group by the legacy ProjectKey', () => {
    const project = local('/repo', null);
    expect(groupKey(project)).toBe(project.projectId);
    expect(groupKey({ ...project, identity: identity('p-r') })).toBe('p-r');
  });

  it('given the same remote but no project ID, should not merge checkouts across computers', () => {
    const noId = identity(null, { remoteKey: 'github.com/o/repo' });
    const studio = computer('studio', [remote('x', '/srv/repo', noId)]);
    const groups = sidebarProjectGroups([local('/repo', noId)], [studio]);
    expect(groups.map((group) => group.checkouts.length)).toEqual([1, 1]);
    expect(groups[0]?.id).toBe('/repo');
  });
});

describe('ProjectGroupTests', () => {
  it('given one repo on two computers, should show one project with both checkouts, Local first', () => {
    const studio = computer('studio', [remote('x', '/srv/repo', identity('p-repo'))]);
    const groups = sidebarProjectGroups([local('/repo', identity('p-repo'))], [studio]);
    expect(groups.map((group) => group.id)).toEqual(['p-repo']);
    expect(groups[0]?.name).toBe('repo');
    expect(groups[0]?.checkouts.map((checkout) => checkout.location.machineId)).toEqual([
      null,
      studio.id,
    ]);
  });

  it('given one repo on two computers, should show one project row and no main rows', () => {
    const studio = computer('studio', [remote('x', '/srv/repo', identity('p-repo'))]);
    const nodes = buildSidebarTree([local('/repo', identity('p-repo'))], [studio], {});
    const [group] = groupRows(nodes);
    if (group === undefined) throw new Error('missing project');
    // The project folder is its main checkout: no row of its own on either computer.
    expect(group.children).toEqual([]);
    // Projects are universal: the row names no computer.
    expect(badge(group)).toBeUndefined();
    expect(sidebarRowPresentation(group, true).accessibilityLabel).toContain('on 2 computers');
  });

  it('given worktrees on two computers, should mark only those on the other computer', () => {
    const worktree = (id: string, branch: string) =>
      makeWorktreeModel({ id, name: id, path: `/w/${id}`, branch, status: 'active', agents: [] });
    const here = {
      ...local('/repo', identity('p-repo')),
      worktrees: [worktree('wt-shared', 'pu/shared'), worktree('wt-mine', 'pu/mine')],
    };
    const there = {
      ...remote('x', '/srv/repo', identity('p-repo', { currentBranch: 'dev' })),
      worktrees: [worktree('wt-shared-2', 'pu/shared')],
    };
    const nodes = buildSidebarTree([here], [computer('studio', [there])], {});
    const [group] = groupRows(nodes);
    const rows = group?.children ?? [];
    expect(rows.map((row) => sidebarRowPresentation(row, true).title)).toEqual([
      'shared',
      'mine',
      'shared',
    ]);
    // Nothing on this computer's rows; the icon, named on hover, on the other computer's.
    expect(rows.map((row) => badge(row))).toEqual([undefined, undefined, 'studio']);
    const there2 = rows[2];
    if (there2 === undefined) throw new Error('missing remote row');
    const shown = sidebarRowPresentation(there2, true);
    expect(shown.tooltip).toContain('On studio');
    expect(shown.accessibilityLabel).toContain(', on studio');
    // Its icon takes its computer's color, the same as the computer's own row.
    const studioRow = nodes.find((node) => node.kind === 'computer');
    if (studioRow === undefined) throw new Error('missing computer row');
    expect(shown.badge?.hue).toBe(sidebarRowPresentation(studioRow, true).hue);
  });

  it('given computer names, should give each its place among them, case ignored', () => {
    expect([...computerHues(['Studio', '2014mini', 'desktop', 'studio'])]).toEqual([
      ['2014mini', 0],
      ['desktop', 1],
      ['studio', 2],
    ]);
  });

  it('given an offline computer, should grey its computer row and say why on the project', () => {
    const offline = computer('laptop', [remote('x', '/l/repo', identity('p-repo'))], {
      state: { kind: 'offline', reason: 'timed out' },
      statusText: 'Offline',
    });
    const nodes = buildSidebarTree([local('/repo', identity('p-repo'))], [offline], {});
    const laptop = computerRows(nodes).find((row) => row.location?.name === 'laptop');
    if (laptop === undefined) throw new Error('missing computer row');
    expect(sidebarRowPresentation(laptop, true).isDimmed).toBe(true);
    const [group] = groupRows(nodes);
    if (group === undefined) throw new Error('missing project');
    const presentation = sidebarRowPresentation(group, true);
    // Another checkout is reachable: the project stays bright and says why on hover.
    expect(presentation.isDimmed === true).toBe(false);
    expect(presentation.tooltip).toContain('laptop is offline: timed out');
    expect(presentation.accessibilityLabel).toContain('laptop is offline');
    // The laptop checkout's actions are disabled under a first line that says why.
    const menu = contextMenu(group, {});
    const reason = menu.find(
      (entry) => entry.type === 'action' && entry.title.includes('laptop is offline'),
    );
    expect(reason).toMatchObject({ type: 'action', isEnabled: false });
    // The local checkout stays the project's primary.
    expect(groupPrimary(group.group)?.projectRoot).toBe('/repo');
  });

  it('given nested worktrees, should keep each child under its parent', () => {
    const base = local('/repo', identity('p-repo'));
    const parent = makeWorktreeModel({
      id: 'wt-parent',
      name: 'parent',
      path: '/w/p',
      branch: 'pu/parent',
      status: 'active',
      agents: [],
    });
    const child = { ...parent, id: 'wt-child', name: 'child', parentWorktreeId: 'wt-parent' };
    const nodes = buildSidebarTree([{ ...base, worktrees: [parent, child] }], [], {});
    const [group] = groupRows(nodes);
    expect(group?.children.map((row) => row.id)).toEqual(['wt-parent']);
    const parentRow = group?.children[0];
    expect(parentRow?.children.map((row) => row.id)).toEqual(['wt-child']);
    expect(parentRow?.children[0]?.rowKey).toBe(
      rowKey('worktree', 'wt-child', checkoutRowKey(base.projectId)),
    );
  });

  it('given no project IDs, should fall back to one project per ProjectKey', () => {
    const groups = sidebarProjectGroups([local('/a', null), local('/b', null)], []);
    expect(groups.map((group) => group.id)).toEqual([
      local('/a', null).projectId,
      local('/b', null).projectId,
    ]);
  });

  it('given a checkout whose origin changes, should split it out and keep its worktree keys', () => {
    const a = local('/a', identity('p-repo'));
    const b = { ...local('/b', identity('p-repo'), 1) };
    const before = groupRows(buildSidebarTree([a, b], [], {}));
    expect(before).toHaveLength(1);
    const after = groupRows(buildSidebarTree([a, { ...b, identity: identity('p-fork') }], [], {}));
    expect(after.map((row) => row.group.id)).toEqual(['p-repo', 'p-fork']);
    const keyOf = (rows: typeof before) =>
      rows.flatMap((row) => row.children).find((row) => row.kind === 'worktree')?.rowKey;
    expect(keyOf(after)).toBeDefined();
    expect(keyOf(after)).toBe(keyOf(before));
  });

  it('given a saved order, should rank projects by ID or by a legacy key', () => {
    const a = local('/a', identity('p-a'));
    const b = local('/b', identity('p-b'));
    const c = local('/c', null);
    expect(sidebarProjectGroups([a, b, c], [], ['p-b']).map((g) => g.id)).toEqual([
      'p-b',
      'p-a',
      c.projectId,
    ]);
    // An order saved before the migration names the checkouts' legacy keys.
    expect(
      sidebarProjectGroups([a, b, c], [], [c.projectId, a.projectId]).map((g) => g.id),
    ).toEqual([c.projectId, 'p-a', 'p-b']);
  });

  it('given headings, should head the machines and the projects and drop only among the projects', () => {
    const studio = computer('studio', []);
    const projects = [local('/a', identity('p-a')), local('/b', identity('p-b'))];
    const nodes = buildSidebarTree(projects, [studio], {}, Date.now(), [], undefined, true);
    expect(nodes.map((node) => node.id)).toEqual([
      'section:machines',
      nodes[1]?.id,
      'section:projects',
      'project-group:p-a',
      'project-group:p-b',
    ]);
    expect(nodes[1]?.kind).toBe('computer');
    // Before a, past b; above the Projects heading is not among the projects.
    expect(projectDrop('p-b', null, 3, nodes)).toEqual({ groupId: 'p-b', before: 'p-a' });
    expect(projectDrop('p-a', null, 5, nodes)).toEqual({ groupId: 'p-a', before: null });
    expect(projectDrop('p-b', null, 2, nodes)).toBeNull();
    // Without headings (the default), none.
    const bare = buildSidebarTree(projects, [studio], {});
    expect(bare.some((node) => node.kind === 'section')).toBe(false);
  });

  it('given no computer rows, should show only the Projects heading', () => {
    const nodes = buildSidebarTree([], [], {}, Date.now(), [], undefined, true);
    expect(nodes.map((node) => node.kind)).toEqual(['section', 'addProjectPrompt']);
  });

  it('given a move or drop while a filter hides some projects, should keep the hidden in place', () => {
    const studio = computer('studio', [remote('x', '/s/hidden', identity('p-hidden'))]);
    const projects = [local('/a', identity('p-a')), local('/b', identity('p-b'))];
    const all = sidebarProjectGroups(projects, [studio], ['p-a', 'p-hidden', 'p-b']);
    expect(all.map((g) => g.id)).toEqual(['p-a', 'p-hidden', 'p-b']);

    // Filtered to Local, the tree shows a and b; dropping b before a works on the full list.
    const nodes = buildSidebarTree(projects, [studio], {}, Date.now(), ['p-a', 'p-hidden', 'p-b'], {
      kind: 'local',
    });
    expect(groupRows(nodes).map((row) => row.group.id)).toEqual(['p-a', 'p-b']);
    const drop = projectDrop('p-b', null, 0, nodes);
    expect(drop).toEqual({ groupId: 'p-b', before: 'p-a' });
    if (drop === null) throw new Error('no drop');
    const index = groupIndexBefore(all, drop.groupId, drop.before);
    expect(movingGroup([], 'p-b', index, all)).toEqual(['p-b', 'p-a', 'p-hidden']);

    // Move Up on a by ID: the hidden project keeps its place relative to the rest.
    expect(movingGroup(['p-a', 'p-hidden', 'p-b'], 'p-a', 2, all)).toEqual([
      'p-hidden',
      'p-b',
      'p-a',
    ]);
    // A key of a project not on screen at all keeps its slot; projects never saved go after.
    expect(movingGroup(['p-gone'], 'p-b', 0, all)).toEqual(['p-gone', 'p-b', 'p-a', 'p-hidden']);
    expect(movingGroup([], 'p-a', 0, all)).toBeNull();
  });

  it('given a location filter, should hide projects with no checkout there', () => {
    const studio = computer('studio', [
      remote('x', '/s/both', identity('p-both')),
      remote('x', '/s/only', identity('p-only')),
    ]);
    const groups = sidebarProjectGroups([local('/both', identity('p-both'))], [studio]);
    expect(filteredGroups(groups, { kind: 'local' }).map((g) => g.id)).toEqual(['p-both']);
    const onStudio = filteredGroups(groups, { kind: 'machine', id: studio.id });
    expect(onStudio.map((g) => g.id)).toEqual(['p-both', 'p-only']);
    expect(onStudio[0]?.checkouts).toHaveLength(1);
    // A filter naming a removed computer shows everything.
    expect(resolvedLocationFilter({ kind: 'machine', id: 'gone' }, [studio.id])).toEqual(
      ALL_LOCATIONS,
    );
    expect(parseLocationFilter(locationFilterRaw({ kind: 'machine', id: studio.id }))).toEqual({
      kind: 'machine',
      id: studio.id,
    });
    expect(parseLocationFilter('nonsense')).toEqual(ALL_LOCATIONS);
  });

  it('given a mesh computer chosen or saved as the filter, should keep it (C41)', () => {
    expect(parseLocationFilter(locationFilterRaw({ kind: 'machine', id: 'm-studio' }))).toEqual({
      kind: 'machine',
      id: 'm-studio',
    });
    expect(parseLocationFilter('m-')).toEqual(ALL_LOCATIONS);
  });

  it('given computers, should list them by name above the projects', () => {
    const here: MachineSnapshot = {
      ...makeMachine('Windows', { state: RUNNING }),
      id: 'local',
      isLocal: true,
    };
    const zed = computer('zed', [remote('x', '/z/repo', identity('p-repo'))]);
    const alpha = computer('alpha');
    const nodes = buildSidebarTree([], [zed, here, alpha], {});
    expect(nodes.map((node) => node.kind)).toEqual([
      'computer',
      'computer',
      'computer',
      'projectGroup',
    ]);
    // This computer first, then the others by name; no "Home".
    expect(computerRows(nodes).map((row) => sidebarRowPresentation(row, true).title)).toEqual([
      'Windows',
      'alpha',
      'zed',
    ]);
    expect(groupRows(nodes).map((row) => row.group.id)).toEqual(['p-repo']);
  });

  it('given no projects, should show the add-project prompt', () => {
    const nodes = buildSidebarTree([], [], {});
    expect(nodes.map((node) => node.kind)).toEqual(['addProjectPrompt']);
    expect(isSettled(nodes)).toBe(true);
    const node = nodes[0];
    if (node === undefined) throw new Error('missing prompt');
    expect(sidebarRowPresentation(node, true).title).toBe('No projects yet');
    expect(contextMenu(node, {})).toEqual([]);
  });

  it('given a machine that is reachable, should place its checkout in the same project', () => {
    const machine = computer('studio');
    expect(machineLocation(machine).health).toEqual({ kind: 'online' });
    const stopped = computer('studio', [], {
      state: { kind: 'connected', daemon: { kind: 'stopped' } },
      statusText: 'Daemon stopped',
    });
    expect(machineLocation(stopped).health).toEqual({
      kind: 'unavailable',
      reason: 'Daemon stopped',
    });
  });
});

describe('Move Up and Down among the shown projects', () => {
  const all = ['a', 'hidden', 'b', 'c'];
  const shown = ['a', 'b', 'c'];

  it('given a filter hiding a project, should step past the shown neighbour only', () => {
    // Up: before the shown neighbour.
    expect(stepTarget('b', -1, shown, all)).toEqual({ before: 'a' });
    // Down: before whatever follows the shown neighbour in the full order (null: the end).
    expect(stepTarget('a', 1, shown, all)).toEqual({ before: 'c' });
    expect(stepTarget('b', 1, shown, all)).toEqual({ before: null });
    // No shown neighbour that way: no move.
    expect(stepTarget('a', -1, shown, all)).toBeNull();
    expect(stepTarget('c', 1, shown, all)).toBeNull();
    expect(stepTarget('hidden', 1, shown, all)).toBeNull();
  });

  it('given a step, should leave hidden projects where they were', () => {
    const groups = all.map((id) => ({ id, name: id, remoteKey: null, checkouts: [] }));
    const place = (groupId: string, step: number) => {
      const target = stepTarget(groupId, step, shown, all);
      if (target === null) throw new Error('no step');
      return movingGroup([], groupId, groupIndexBefore(groups, groupId, target.before), groups);
    };
    expect(place('a', 1)).toEqual(['hidden', 'b', 'a', 'c']);
    expect(place('b', -1)).toEqual(['b', 'a', 'hidden', 'c']);
  });

  it('given the shown list, should enable Move Up and Down from it', () => {
    const studio = computer('studio', [remote('x', '/s/h', identity('p-hidden'))]);
    const projects = [local('/a', identity('p-a')), local('/b', identity('p-b'))];
    const nodes = buildSidebarTree(projects, [studio], {}, Date.now(), ['p-hidden', 'p-a', 'p-b'], {
      kind: 'local',
    });
    const [first, second] = groupRows(nodes);
    if (first === undefined || second === undefined) throw new Error('missing rows');
    const context = { projectGroupIds: () => ['p-a', 'p-b'] };
    const state = (node: SidebarNode) =>
      contextMenu(node, context)
        .flatMap((entry) => (entry.type === 'action' ? [entry] : []))
        .filter((entry) => entry.title.startsWith('Move '))
        .map((entry) => `${entry.title}:${String(entry.isEnabled)}`);
    // p-a is first among the shown projects even though a hidden one precedes it in the order.
    expect(state(first)).toEqual(['Move Up:false', 'Move Down:true']);
    expect(state(second)).toEqual(['Move Up:true', 'Move Down:false']);
  });
});

describe('Expansion migration', () => {
  it('given closed rows in the machine-first tree, should carry them over once', () => {
    const project = local('/repo', identity('p-repo'), 1);
    const nodes = buildSidebarTree([project], [], {});
    const rows = migrationRows(nodes);
    const legacyProject = rowKey('project', project.projectId, legacyMachineKey(null));
    const legacyWorktree = rowKey('worktree', 'wt-0', legacyProject);
    const first = migrateExpansion(rows, new Set([legacyProject, legacyWorktree]), new Set());
    const [group] = groupRows(nodes);
    const worktreeRow = group?.children.find((row) => row.kind === 'worktree');
    expect(first.closed).toEqual(new Set([group?.rowKey, worktreeRow?.rowKey]));

    // Run again with its own output: nothing changes, so the user's later choice stands.
    const again = migrateExpansion(rows, new Set([legacyProject, legacyWorktree]), first.migrated);
    expect(again.closed).toEqual(new Set());
    expect(again.migrated).toEqual(new Set());
  });
});

describe('Review fixes (#449)', () => {
  it('given a move while a computer is offline, should keep its projects in their saved slots', () => {
    const groups = sidebarProjectGroups(
      [local('/a', identity('p-a')), local('/b', identity('p-b')), local('/c', identity('p-c'))],
      [],
      ['p-a', 'p-offline', 'p-b', 'p-c'],
    );
    expect(mergedOrder(['p-c', 'p-a', 'p-b'], ['p-a', 'p-offline', 'p-b', 'p-c'], groups)).toEqual([
      'p-c',
      'p-offline',
      'p-a',
      'p-b',
    ]);
    // A project saved under a legacy key takes that slot; one never saved goes last.
    const a = groups.find((group) => group.id === 'p-a');
    const legacyA = a?.checkouts[0]?.project.projectId ?? '';
    expect(mergedOrder(['p-b', 'p-a', 'p-new'], [legacyA, 'p-offline', 'p-b'], groups)).toEqual([
      'p-b',
      'p-offline',
      'p-a',
      'p-new',
    ]);
  });

  it('given a checkout joining its project later, should still apply its closed legacy state', () => {
    const localKey = 'machine:local/project:%2Fa';
    const remoteKey = 'machine:m/project:%2Fa';
    const first = migrateExpansion(
      [{ rowKey: 'project:p-a', legacyRowKeys: [localKey] }],
      new Set([remoteKey]),
      new Set(),
    );
    expect(first.closed).toEqual(new Set());
    expect(first.migrated).toEqual(new Set());
    const joined = migrateExpansion(
      [{ rowKey: 'project:p-a', legacyRowKeys: [localKey, remoteKey] }],
      new Set([remoteKey]),
      first.migrated,
    );
    expect(joined.closed).toEqual(new Set(['project:p-a']));
    expect(joined.migrated).toEqual(new Set([appliedMigration('project:p-a', remoteKey)]));
  });

  it('given every checkout unreachable, should grey the project row and say why', () => {
    const offline = computer('laptop', [remote('x', '/l/repo', identity('p-repo'))], {
      state: { kind: 'offline', reason: 'timed out' },
      statusText: 'Offline',
    });
    const [group] = groupRows(buildSidebarTree([], [offline], {}));
    if (group === undefined) throw new Error('missing project');
    const row = sidebarRowPresentation(group, true);
    expect(row.isDimmed).toBe(true);
    expect(row.tooltip).toContain('laptop is offline: timed out');
    expect(row.accessibilityLabel).toContain('laptop is offline');
  });

  it('given a daemon reporting no identity, should not claim the project has no remote', () => {
    const [group] = groupRows(buildSidebarTree([local('/app', null)], [], {}));
    if (group === undefined) throw new Error('missing project');
    const row = sidebarRowPresentation(group, true);
    expect(row.tooltip).toBeUndefined();
    expect(row.notes).toEqual([]);
  });

  it('given no other computer, should ignore a stored Local filter', () => {
    expect(resolvedLocationFilter({ kind: 'local' }, [])).toEqual(ALL_LOCATIONS);
    expect(resolvedLocationFilter({ kind: 'local' }, ['m-1'])).toEqual({ kind: 'local' });
  });
});

describe('Offline is never hidden (#449 ruling)', () => {
  function remoteRow(machine: MachineSnapshot) {
    const nodes = buildSidebarTree([local('/repo', identity('p-repo'))], [machine], {});
    const row = computerRows(nodes).find((node) => node.location?.name === machine.name);
    if (row === undefined) throw new Error('missing computer row');
    return row;
  }

  it('given a stopped or outdated daemon, should grey its computer row with the reason', () => {
    for (const [daemon, reason] of [
      [{ kind: 'stopped' }, 'Daemon stopped'],
      [{ kind: 'incompatible', version: 1 }, 'Needs update'],
    ] as const) {
      const studio = computer('studio', [remote('x', '/srv/repo', identity('p-repo'))], {
        state: { kind: 'connected', daemon },
      });
      const shown = sidebarRowPresentation(remoteRow(studio), true);
      expect(shown.isDimmed).toBe(true);
      expect(shown.accessibilityLabel).toContain(`studio: ${reason}`);
    }
  });

  it('given a computer the user disconnected, should grey its computer row with a Connect action', () => {
    const studio = computer('studio', [remote('x', '/srv/repo', identity('p-repo'))], {
      state: { kind: 'disconnected' },
      statusText: 'Disconnected',
    });
    const row = remoteRow(studio);
    const shown = sidebarRowPresentation(row, true);
    expect(shown.isDimmed).toBe(true);
    expect(shown.accessibilityLabel).toContain('studio: Disconnected');
    expect(contextMenu(row, {})).toContainEqual(
      expect.objectContaining({
        type: 'action',
        title: 'Connect studio',
        action: { kind: 'connectMachine', machineId: studio.id },
      }),
    );
  });

  it('given a computer seeded from its snapshot at launch, should show it greyed as not connected yet', () => {
    for (const state of [
      { kind: 'connecting' },
      { kind: 'offline', reason: 'timed out' },
      { kind: 'connected', daemon: { kind: 'running' } },
    ] as const) {
      const studio = computer('studio', [remote('x', '/srv/repo', identity('p-repo'))], {
        state,
        showsSnapshot: true,
      });
      const shown = sidebarRowPresentation(remoteRow(studio), true);
      expect(shown.isDimmed).toBe(true);
      expect(shown.accessibilityLabel).toContain('studio: Not connected yet');
    }
  });

  it('given a stored snapshot, should read its version and ignore one it does not know', () => {
    const current: MachineCheckoutEnvelope = {
      version: 1,
      machines: {
        m: {
          checkouts: [
            {
              root: '/srv/repo',
              project_id: null,
              remote_key: null,
              current_branch: null,
              head: null,
              worktrees: [],
            },
          ],
        },
      },
    };
    expect(migrateMachineCheckouts(JSON.stringify(current))).toEqual(current);
    expect(migrateMachineCheckouts(JSON.stringify({ ...current, version: 2 }))).toBeNull();
    expect(migrateMachineCheckouts(null)).toBeNull();
    expect(migrateMachineCheckouts('not json')).toBeNull();

    // A store over the same storage reads back what was saved; remove forgets it.
    const storage = new MemoryStorage();
    const store = new MachineCheckoutSnapshotStore(storage);
    store.save(
      'M-1',
      machineCheckoutSnapshot([
        snapshotCheckout('/srv/repo', identity('p-repo'), [
          { id: 'wt-1', branch: 'b', parent_worktree_id: 'wt-0', path: '/p' },
        ]),
      ]),
    );
    const relaunched = new MachineCheckoutSnapshotStore(storage);
    expect(relaunched.snapshot('m-1')?.checkouts[0]?.worktrees[0]?.parent_worktree_id).toBe('wt-0');
    relaunched.remove('m-1');
    expect(new MachineCheckoutSnapshotStore(storage).snapshot('m-1')).toBeNull();
  });

  it('given each connection state, should give its own reason with and without a snapshot', () => {
    const states: [MachineSnapshot['state'], string | null, string][] = [
      [{ kind: 'connecting' }, 'studio is connecting', 'studio: Not connected yet'],
      [
        { kind: 'offline', reason: 'ssh', waitingForNetwork: true },
        'studio is connecting',
        'studio: Not connected yet',
      ],
      [
        { kind: 'offline', reason: 'Connection refused' },
        'studio is offline: Connection refused',
        'studio: Not connected yet',
      ],
      [RUNNING, null, 'studio: Not connected yet'],
      [
        { kind: 'connected', daemon: { kind: 'stopped' } },
        'studio: Daemon stopped',
        'studio: Daemon stopped',
      ],
      [
        { kind: 'connected', daemon: { kind: 'incompatible', version: 1 } },
        'studio: Needs update',
        'studio: Needs update',
      ],
      [{ kind: 'disconnected' }, 'studio: Disconnected', 'studio: Disconnected'],
    ];
    for (const [state, live, seeded] of states) {
      const checkouts = [remote('x', '/srv/pp', identity('p-pp'))];
      const liveMachine = computer('studio', checkouts, { state });
      expect(unreachableReason(machineLocation(liveMachine)), `live ${state.kind}`).toBe(live);
      const seededMachine = computer('studio', checkouts, { state, showsSnapshot: true });
      expect(unreachableReason(machineLocation(seededMachine)), `seeded ${state.kind}`).toBe(
        seeded,
      );
    }
  });

  it('given a huge report, should keep a bounded snapshot without the remote URL', () => {
    const worktrees = Array.from({ length: 250 }, (_, index) => ({
      id: `wt-${String(index)}`,
      branch: `b${String(index)}`,
      parent_worktree_id: null,
      path: `/w/${String(index)}`,
    }));
    const repo = identity('p-repo', { remoteUrl: 'https://github.com/o/repo.git' });
    const snapshot = machineCheckoutSnapshot(
      Array.from({ length: 600 }, (_, index) =>
        snapshotCheckout(`/r/${String(index)}`, repo, worktrees),
      ),
    );
    expect(snapshot.checkouts).toHaveLength(MAX_SNAPSHOT_CHECKOUTS);
    expect(snapshot.checkouts[0]?.root).toBe('/r/0');
    expect(snapshot.checkouts.at(-1)?.root).toBe('/r/499');
    expect(
      snapshot.checkouts.every((checkout) => checkout.worktrees.length === MAX_SNAPSHOT_WORKTREES),
    ).toBe(true);
    const json = JSON.stringify(snapshot.checkouts[0]);
    expect(json).not.toContain('remote_url');
    expect(json).not.toContain('https://');
    expect(json).not.toContain('default_branch');
    expect(json).not.toContain('git_identity_error');
    expect(json).toContain('"project_id"');
    // Only what the rows need comes back.
    const first = snapshot.checkouts[0];
    if (first === undefined) throw new Error('missing checkout');
    expect(snapshotIdentity(first)).toEqual({
      ...identity(null),
      projectId: 'p-repo',
      remoteKey: 'github.com/o/repo',
      defaultBranch: null,
    });
    // A store saving an unbounded report keeps it bounded too.
    const store = MachineCheckoutSnapshotStore.inMemory();
    store.save('m', { checkouts: Array.from({ length: 600 }, () => first) });
    expect(store.snapshot('m')?.checkouts).toHaveLength(MAX_SNAPSHOT_CHECKOUTS);
  });

  it('given a newer stored snapshot, should read it as absent and never overwrite it', () => {
    const storage = new MemoryStorage();
    const newer = '{"version":2,"machines":{"x":{"checkouts":[],"future":true}}}';
    storage.setItem(MACHINE_CHECKOUTS_KEY, newer);
    const store = new MachineCheckoutSnapshotStore(storage);
    expect(store.snapshot('x')).toBeNull();
    store.save('m', machineCheckoutSnapshot([snapshotCheckout('/a', null, [])]));
    store.remove('m');
    store.retain([]);
    expect(storage.getItem(MACHINE_CHECKOUTS_KEY)).toBe(newer);
  });

  it('given computers no longer registered, should forget their snapshots', () => {
    const store = MachineCheckoutSnapshotStore.inMemory();
    const snapshot = machineCheckoutSnapshot([snapshotCheckout('/a', null, [])]);
    store.save('KEPT', snapshot);
    store.save('gone', snapshot);
    store.retain(['kept']);
    expect(store.snapshot('kept')).toEqual(snapshot);
    expect(store.snapshot('gone')).toBeNull();
  });

  it('given a malformed stored entry, should drop it and keep the others', () => {
    const good = { checkouts: [{ root: '/a', project_id: 'p-a', worktrees: [] }] };
    const envelope = migrateMachineCheckouts(
      JSON.stringify({
        version: 1,
        machines: {
          good,
          notAnObject: 'x',
          noCheckouts: {},
          badCheckout: { checkouts: [{ root: 7, worktrees: [] }] },
          badWorktree: { checkouts: [{ root: '/b', worktrees: [{ id: 'w' }] }] },
          badIdentity: { checkouts: [{ root: '/c', head: 3, worktrees: [] }] },
        },
      }),
    );
    expect(Object.keys(envelope?.machines ?? {})).toEqual(['good']);
    expect(envelope?.machines['good']?.checkouts[0]).toEqual({
      root: '/a',
      project_id: 'p-a',
      remote_key: null,
      current_branch: null,
      head: null,
      worktrees: [],
    });
  });
});
