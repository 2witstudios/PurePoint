// Tests for the WorkspacePersistence.swift port (WIN-6.3).
//
// The golden fixtures in docs/reference/fixtures/workspaces/ are JSONEncoder output with the
// options WorkspacePersistence.swift uses. The same files are checked against the real Swift
// code by purepoint-macosTests/WorkspaceFixtureTests.swift, so a byte-identical round trip here
// means the two apps write the same file.

import gridLayout from '../../../../../docs/reference/fixtures/workspaces/grid-layout.json?raw';
import gridLayoutExpected from '../../../../../docs/reference/fixtures/workspaces/grid-layout.expected.json?raw';
import v2 from '../../../../../docs/reference/fixtures/workspaces/v2.json?raw';
import v2Expected from '../../../../../docs/reference/fixtures/workspaces/v2.expected.json?raw';
import v3 from '../../../../../docs/reference/fixtures/workspaces/v3.json?raw';
import v3Expected from '../../../../../docs/reference/fixtures/workspaces/v3.expected.json?raw';
import v4 from '../../../../../docs/reference/fixtures/workspaces/v4.json?raw';
import v4Expected from '../../../../../docs/reference/fixtures/workspaces/v4.expected.json?raw';
import v5 from '../../../../../docs/reference/fixtures/workspaces/v5.json?raw';
import { compareSwiftKeys, encodeSwiftJson, swiftNumber, swiftString } from './swiftJson';
import { PROJECT_ROOT, adoptingWorkspace, browserContent, type Workspace } from './workspace';
import {
  LayoutWriteConflictError,
  decodeWorkspaceDocument,
  decodedWorkspaces,
  documentText,
  isNewerThanSupported,
  legacyGridLayoutPath,
  loadRemoteLayout,
  loadWorkspaces,
  loadWorkspacesForRegistry,
  memoryWorkspaceFileIO,
  probeDocumentVersion,
  saveLocalLayout,
  saveRemoteLayout,
  saveWorkspaces,
  workspaceFilePath,
  workspacesFromText,
  type HostFileText,
  type LayoutHostIO,
} from './workspacePersistence';
import {
  WORKSPACE_SELECTION_KEY,
  loadWorkspaceSelection,
  saveWorkspaceSelection,
} from './workspaceSelection';

const ROOT = '/tmp/project';

/** Decode a document and encode it again the way the Mac's `save` would. */
function reencode(text: string): string | null {
  const document = decodeWorkspaceDocument(text);
  return documentText(workspacesFromText(text), document?.activeWorkspaceId ?? null);
}

describe('swiftJson (JSONEncoder [.prettyPrinted, .sortedKeys])', () => {
  it('givenNestedValuesShouldIndentTwoSpacesWithASpaceBeforeEachColon', () => {
    expect(encodeSwiftJson({ b: [1, { d: true, c: null }], a: 'x' })).toBe(
      '{\n  "a" : "x",\n  "b" : [\n    1,\n    {\n      "c" : null,\n      "d" : true\n    }\n  ]\n}',
    );
  });

  it('givenEmptyContainersShouldWriteThemOnOneLine', () => {
    expect(encodeSwiftJson({ a: [], b: {} })).toBe('{\n  "a" : [],\n  "b" : {}\n}');
  });

  it('givenUndefinedMembersShouldOmitThemLikeEncodeIfPresent', () => {
    expect(encodeSwiftJson({ a: 1, b: undefined })).toBe('{\n  "a" : 1\n}');
  });

  it('givenStringsShouldEscapeSlashesQuotesAndControlCharactersOnly', () => {
    expect(swiftString('/a "b" \\ \n\t\r\b\f \u0001 – é')).toBe(
      '"\\/a \\"b\\" \\\\ \\n\\t\\r\\b\\f \\u0001 – é"',
    );
  });

  it('givenNumbersShouldPrintLikeSwiftDoubleDescriptionWithoutTrailingZero', () => {
    expect(swiftNumber(4)).toBe('4');
    expect(swiftNumber(1.0)).toBe('1');
    expect(swiftNumber(-3)).toBe('-3');
    expect(swiftNumber(0.5)).toBe('0.5');
    expect(swiftNumber(1 / 3)).toBe('0.3333333333333333');
    expect(swiftNumber(0.1 + 0.2)).toBe('0.30000000000000004');
    expect(swiftNumber(123.456)).toBe('123.456');
    expect(swiftNumber(0.0001)).toBe('0.0001');
    expect(swiftNumber(0.00001)).toBe('1e-05');
    expect(swiftNumber(-1.5e-7)).toBe('-1.5e-07');
    expect(() => swiftNumber(Number.NaN)).toThrow();
  });

  it('givenKeysShouldSortNumericallyAndIgnoringCase', () => {
    expect(['b', 'B', 'a10', 'a2', 'nextSurfaceId', 'nextLeafId'].sort(compareSwiftKeys)).toEqual([
      'a2',
      'a10',
      'B',
      'b',
      'nextLeafId',
      'nextSurfaceId',
    ]);
  });
});

describe('WorkspacePersistence golden fixtures', () => {
  it('givenVersionFiveDocumentShouldRoundTripByteIdentically', () => {
    expect(reencode(v4Expected)).toBe(v4Expected);
  });

  it('givenVersionFiveSimulatorTabsShouldRoundTripChosenAndChoosing', () => {
    expect(reencode(v5)).toBe(v5);
    const tabs = workspacesFromText(v5)[0]?.panes[1]?.tabs ?? [];
    expect(tabs.map((tab) => tab.content)).toEqual([
      { kind: 'simulator', simId: 'S1', simName: 'iPhone 17' },
      { kind: 'simulator', simId: null, simName: null },
    ]);
    expect(tabs[0]?.openedBy).toBe('ag-a');
  });

  it('givenVersionFourDocumentShouldLoadAndSaveAsVersionFiveDroppingPointGuard', () => {
    expect(reencode(v4)).toBe(v4Expected);
  });

  it('givenVersionThreeDocumentShouldLoadAndSaveAsVersionFive', () => {
    expect(reencode(v3)).toBe(v3Expected);
  });

  it('givenVersionTwoDocumentShouldMigrateToTheExpectedVersionFive', () => {
    expect(reencode(v2)).toBe(v2Expected);
  });

  it('givenLegacyGridLayoutShouldMigrateToTheExpectedVersionFive', async () => {
    const io = memoryWorkspaceFileIO(new Map([[legacyGridLayoutPath(ROOT), gridLayout]]));

    await loadWorkspaces(io, ROOT);

    expect(io.files.get(workspaceFilePath(ROOT))).toBe(gridLayoutExpected);
  });

  it('givenSavedWorkspacesShouldWriteWhatTheyDecodeBackTo', () => {
    const workspaces = workspacesFromText(v4);
    expect(decodedWorkspaces(workspaces)).toEqual(workspaces);
  });
});

describe('WorkspacePersistence', () => {
  it('givenFilePathShouldBeUnderTheProjectsPuDirectory', () => {
    expect(workspaceFilePath('/tmp/project')).toBe('/tmp/project/.pu/workspaces.json');
    expect(workspaceFilePath('/tmp/project/')).toBe('/tmp/project/.pu/workspaces.json');
    expect(legacyGridLayoutPath('C:\\dev\\project')).toBe('C:\\dev\\project/.pu/grid-layout.json');
  });

  it('givenUnknownTabKindShouldLoadItAsAnEmptyTabRatherThanFail', () => {
    const text = v3.replace('"kind" : "file"', '"kind" : "hologram"');
    const tabs = workspacesFromText(text)[0]?.panes[0]?.tabs;
    expect(tabs?.map((tab) => tab.content.kind)).toEqual(['agent', 'empty']);
  });

  it('givenFieldOfTheWrongTypeShouldRejectTheWholeDocumentLikeJSONDecoder', () => {
    expect(workspacesFromText(v3.replace('"worktreeId" : "wt-1"', '"worktreeId" : 1'))).toEqual([]);
    expect(workspacesFromText(v3.replace('"axis" : "vertical"', '"axis" : "diagonal"'))).toEqual(
      [],
    );
    expect(workspacesFromText('not json')).toEqual([]);
  });

  it('givenExplicitNullOptionalShouldDecodeAsAbsent', () => {
    const text = v3.replace('"worktreeId" : "wt-1"', '"worktreeId" : null');
    expect(workspacesFromText(text)[0]?.container).toEqual(PROJECT_ROOT);
  });

  it('givenAnyDocumentShouldProbeItsVersionBeforeDecoding', () => {
    expect(probeDocumentVersion('{"version":99,"workspaces":"something else"}')).toBe(99);
    expect(probeDocumentVersion('{"workspaces":[]}')).toBeNull();
    expect(isNewerThanSupported('{"version":6}')).toBe(true);
    expect(isNewerThanSupported('{"version":5}')).toBe(false);
    expect(isNewerThanSupported('{"version":4}')).toBe(false);
    expect(isNewerThanSupported('garbage')).toBe(false);
    expect(isNewerThanSupported(null)).toBe(false);
  });

  /** A layout with Point Guard's own workspace, and its tab among a kept workspace's panes. */
  function layoutWithPointGuard(version = 4): string {
    const pane = (leafId: number, ...tabs: { id: number; kind: string; path?: string }[]) => ({
      type: 'leaf',
      leafId,
      activeTabId: tabs[0]?.id,
      tabs,
    });
    const chat = (id: number) => ({ id, kind: 'point_guard' });
    const file = (id: number) => ({ id, kind: 'file', path: '/p/a.md' });
    const workspace = (id: string, tree: object) => ({
      id,
      focusedLeafId: 0,
      nextLeafId: 9,
      nextSurfaceId: 9,
      tree,
    });
    return JSON.stringify({
      version,
      activeWorkspaceId: 'ws-point-guard:/elsewhere',
      workspaces: [
        workspace('ws-point-guard:/elsewhere', pane(0, chat(0), file(1))),
        workspace('ws-only-chat', pane(0, chat(0))),
        workspace('ws-mixed', {
          type: 'split',
          axis: 'vertical',
          ratio: 0.5,
          first: pane(0, chat(0)),
          second: {
            type: 'split',
            axis: 'horizontal',
            ratio: 0.5,
            first: pane(1, chat(1), file(2)),
            second: pane(2, file(3)),
          },
        }),
      ],
    });
  }

  it('givenPointGuardInALayoutShouldDropItsWorkspacesTabsAndEmptiedPanesOnLoad', () => {
    const restored = workspacesFromText(layoutWithPointGuard());

    expect(restored.map((workspace) => workspace.id)).toEqual(['ws-mixed']);
    const mixed = restored[0];
    expect(mixed?.root).toMatchObject({ first: { id: 1 }, second: { id: 2 } });
    expect(mixed?.panes[1]?.tabs.map((tab) => tab.id)).toEqual([2]);
    expect(mixed?.panes[1]?.activeTabId).toBe(2);
    expect(mixed?.focusedLeafId).toBe(1);
  });

  it.each([
    { active: 1, expected: 0, why: 'its left neighbour' },
    { active: 3, expected: 2, why: 'its left neighbour past another chat' },
    { active: 2, expected: 2, why: 'a kept active tab' },
  ])('givenADroppedActiveTabShouldActivate $why', ({ active, expected }) => {
    const file = (id: number) => ({ id, kind: 'file' });
    const chat = (id: number) => ({ id, kind: 'point_guard' });
    const tabs = active === 3 ? [file(0), file(2), chat(1), chat(3)] : [file(0), chat(1), file(2)];
    const text = JSON.stringify({
      version: 4,
      workspaces: [
        {
          id: 'ws-a',
          focusedLeafId: 0,
          nextLeafId: 1,
          nextSurfaceId: 4,
          tree: { type: 'leaf', leafId: 0, activeTabId: active, tabs },
        },
      ],
    });

    expect(workspacesFromText(text)[0]?.panes[0]?.activeTabId).toBe(expected);
  });

  it('givenPointGuardInALayoutShouldWriteItBackWithoutItOnce', async () => {
    const path = workspaceFilePath(ROOT);
    const io = memoryWorkspaceFileIO(new Map([[path, layoutWithPointGuard()]]));
    const write = vi.spyOn(io, 'write');

    const restored = await loadWorkspacesForRegistry(io, ROOT);

    const written = io.files.get(path) ?? '';
    expect(written).not.toMatch(/point.guard/);
    expect(written).not.toContain('activeWorkspaceId');
    expect(await loadWorkspacesForRegistry(io, ROOT)).toEqual(restored);
    expect(write).toHaveBeenCalledTimes(1);
  });

  it('givenALayoutWithoutPointGuardShouldNotRewriteItOnLoad', async () => {
    const io = memoryWorkspaceFileIO(new Map([[workspaceFilePath(ROOT), v3]]));
    const write = vi.spyOn(io, 'write');

    await loadWorkspacesForRegistry(io, ROOT);

    expect(write).not.toHaveBeenCalled();
  });

  it('givenPointGuardInANewerDocumentShouldLoadWithoutItAndLeaveTheFile', async () => {
    const path = workspaceFilePath(ROOT);
    const newer = layoutWithPointGuard(9);
    const io = memoryWorkspaceFileIO(new Map([[path, newer]]));

    expect(await loadWorkspacesForRegistry(io, ROOT)).toHaveLength(1);
    expect(io.files.get(path)).toBe(newer);
  });

  it('givenACleanedLayoutThatCannotBeWrittenShouldStillLoad', async () => {
    const io = memoryWorkspaceFileIO(new Map([[workspaceFilePath(ROOT), layoutWithPointGuard()]]));
    io.write = () => Promise.reject(new Error('disk full'));

    expect(await loadWorkspacesForRegistry(io, ROOT)).toHaveLength(1);
  });

  it('givenUnreadableFileShouldLoadEmptyRatherThanFail', async () => {
    const io = memoryWorkspaceFileIO();
    io.read = () => Promise.reject(new Error('EACCES'));
    await expect(loadWorkspaces(io, ROOT)).resolves.toEqual([]);
  });

  it('givenLegacyLayoutWithNoAgentShouldRetireItAndLoadNothing', async () => {
    const io = memoryWorkspaceFileIO(
      new Map([[legacyGridLayoutPath(ROOT), '{"type":"leaf","leafId":0}']]),
    );

    expect(await loadWorkspaces(io, ROOT)).toEqual([]);
    expect(io.files.size).toBe(0);
  });

  it('givenBareLegacyTreeShouldAnchorOnItsFirstAgent', async () => {
    const bare =
      '{"type":"split","axis":"vertical","ratio":0.5,"first":{"type":"leaf"},"second":{"type":"leaf","agentId":"ag-b"}}';
    const io = memoryWorkspaceFileIO(new Map([[legacyGridLayoutPath(ROOT), bare]]));

    const [workspace] = await loadWorkspaces(io, ROOT);

    expect(workspace?.id).toBe('ws-ag-b');
    expect(io.files.has(legacyGridLayoutPath(ROOT))).toBe(false);
  });

  it('givenBrowserTabShouldSaveItsTabIdAndUrlAndReadThemBack', async () => {
    const io = memoryWorkspaceFileIO();
    const workspace = adoptingWorkspace('ag-a', PROJECT_ROOT);
    const withBrowser: Workspace = {
      ...workspace,
      panes: {
        ...workspace.panes,
        [workspace.focusedLeafId]: {
          tabs: [
            ...(workspace.panes[workspace.focusedLeafId]?.tabs ?? []),
            { id: 7, content: browserContent('tab-3', 'http://localhost:3000/') },
            { id: 8, content: browserContent() },
          ],
          activeTabId: 7,
        },
      },
      nextSurfaceId: 9,
    };
    await saveWorkspaces(io, ROOT, [withBrowser]);
    const text = io.files.get(workspaceFilePath(ROOT)) ?? '';
    // The Mac's field names, so either app reads the other's tabs.
    expect(text).toContain('"browserTab" : "tab-3"');
    expect(text).toContain('"kind" : "browser"');
    expect(text).toContain('"url" : "http:\\/\\/localhost:3000\\/"');
    const [restored] = await loadWorkspaces(io, ROOT);
    const tabs = restored?.panes[workspace.focusedLeafId]?.tabs.map((tab) => tab.content);
    expect(tabs?.slice(1)).toEqual([
      browserContent('tab-3', 'http://localhost:3000/'),
      browserContent(null, null),
    ]);
  });
});

// MARK: - Conditional saves

/** A host over one in-memory file with a modification clock. */
function fakeHost(initial: { text: string; modifiedMs: number } | null = null) {
  let file = initial;
  let clock = 100;
  const host: LayoutHostIO & { file: () => typeof file; touch: (text: string) => void } = {
    file: () => file,
    touch: (text) => {
      clock += 1;
      file = { text, modifiedMs: clock };
    },
    stat: () => Promise.resolve(file === null ? null : { modifiedMs: file.modifiedMs }),
    read: () =>
      Promise.resolve<HostFileText | null>(file === null ? null : { ...file, truncated: false }),
    write: (_path, text, expected) => {
      if ((file?.modifiedMs ?? null) !== expected) {
        return Promise.reject(new LayoutWriteConflictError());
      }
      clock += 1;
      file = { text, modifiedMs: clock };
      return Promise.resolve(clock);
    },
  };
  return host;
}

describe('WorkspacePersistence conditional saves', () => {
  const text = documentText([adoptingWorkspace('ag-a', PROJECT_ROOT)]) ?? '';

  for (const [name, save] of [
    ['saveLocal', saveLocalLayout],
    ['saveRemote', saveRemoteLayout],
  ] as const) {
    it(`${name}: givenNoDocumentShouldWriteOne`, async () => {
      const host = fakeHost();
      expect(await save(host, text, ROOT, null)).toEqual({ kind: 'written', modifiedMs: 101 });
      expect(host.file()?.text).toBe(text);
    });

    it(`${name}: givenUnchangedDocumentShouldOverwriteIt`, async () => {
      const host = fakeHost({ text: v3, modifiedMs: 50 });
      expect((await save(host, text, ROOT, 50)).kind).toBe('written');
    });

    it(`${name}: givenDocumentChangedElsewhereShouldReturnItInsteadOfOverwriting`, async () => {
      const host = fakeHost({ text: v3, modifiedMs: 60 });
      expect(await save(host, text, ROOT, 50)).toEqual({
        kind: 'conflict',
        text: v3,
        modifiedMs: 60,
      });
      expect(host.file()?.text).toBe(v3);
    });

    it(`${name}: givenNewerDocumentShouldSkipEvenWhenUnchanged`, async () => {
      const newer = '{"version":6,"workspaces":[]}';
      const host = fakeHost({ text: newer, modifiedMs: 50 });
      expect(await save(host, text, ROOT, 50)).toEqual({ kind: 'skipped' });
      expect(await save(host, text, ROOT, 49)).toEqual({ kind: 'skipped' });
      expect(host.file()?.text).toBe(newer);
    });

    it(`${name}: givenDocumentDeletedSinceReadShouldWriteItAgain`, async () => {
      const host = fakeHost();
      expect((await save(host, text, ROOT, 50)).kind).toBe('written');
    });

    it(`${name}: givenUnreadableDocumentShouldSkip`, async () => {
      const host = fakeHost({ text: v3, modifiedMs: 50 });
      host.stat = () => Promise.reject(new Error('EIO'));
      host.read = () => Promise.reject(new Error('EIO'));
      expect(await save(host, text, ROOT, 50)).toEqual({ kind: 'skipped' });
    });
  }

  it('saveRemote: givenDocumentChangedBetweenReadAndWriteShouldAdoptIt', async () => {
    const host = fakeHost({ text: v3, modifiedMs: 50 });
    const write = host.write.bind(host);
    host.write = (path, body, expected) => {
      host.touch(v4);
      return write(path, body, expected);
    };
    expect(await saveRemoteLayout(host, text, ROOT, 50)).toEqual({
      kind: 'conflict',
      text: v4,
      modifiedMs: 101,
    });
  });

  it('loadRemote: givenMissingDocumentShouldLoadEmptyAndTruncatedShouldFail', async () => {
    expect(await loadRemoteLayout(fakeHost(), ROOT)).toEqual({
      workspaces: [],
      modifiedMs: null,
    });
    const host = fakeHost({ text: v3, modifiedMs: 7 });
    expect((await loadRemoteLayout(host, ROOT)).workspaces).toHaveLength(1);
    host.read = () => Promise.resolve({ text: v3.slice(0, 10), modifiedMs: 7, truncated: true });
    await expect(loadRemoteLayout(host, ROOT)).rejects.toThrow('larger than 4 MB');
  });
});

// MARK: - Selection

describe('workspaceSelection', () => {
  function memoryStorage() {
    const items = new Map<string, string>();
    return {
      items,
      getItem: (key: string) => items.get(key) ?? null,
      setItem: (key: string, value: string) => void items.set(key, value),
      removeItem: (key: string) => void items.delete(key),
    };
  }

  it('givenSelectedWorkspaceShouldRestoreItFromTheAppsOwnStore', () => {
    const storage = memoryStorage();
    saveWorkspaceSelection('ws-ag-a', storage);
    expect([...storage.items.keys()]).toEqual([WORKSPACE_SELECTION_KEY]);
    expect(loadWorkspaceSelection(storage)).toBe('ws-ag-a');
  });

  it('givenNoSelectionShouldForgetTheSavedOne', () => {
    const storage = memoryStorage();
    saveWorkspaceSelection('ws-ag-a', storage);
    saveWorkspaceSelection(null, storage);
    expect(loadWorkspaceSelection(storage)).toBeNull();
  });

  it('givenBrokenOrMissingStorageShouldReadAsNothingSaved', () => {
    const storage = memoryStorage();
    storage.items.set(WORKSPACE_SELECTION_KEY, '{not json');
    expect(loadWorkspaceSelection(storage)).toBeNull();
    expect(loadWorkspaceSelection(null)).toBeNull();
    const throwing = {
      getItem: () => {
        throw new Error('SecurityError');
      },
      setItem: () => {
        throw new Error('QuotaExceededError');
      },
      removeItem: () => undefined,
    };
    expect(() => {
      saveWorkspaceSelection('ws-ag-a', throwing);
    }).not.toThrow();
    expect(loadWorkspaceSelection(throwing)).toBeNull();
  });

  it('givenSelectionShouldNeverReachTheSharedLayoutFile', () => {
    const workspace: Workspace = adoptingWorkspace('ag-a', PROJECT_ROOT);
    expect(documentText([workspace])).not.toContain('activeWorkspaceId');
  });
});
