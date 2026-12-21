// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineViewController.swift
// (WIN-7.2).
//
// The project tree: projects by project ID, their checkouts (main checkout and worktrees, each by
// branch), and the workspaces (agents) in each. The Mac hosts an `NSOutlineView`; here it is a
// virtualized list of 26px rows drawn from
// the outline model (`model/sidebarOutline.ts`), which already holds everything platform-free —
// the tree, which rows are open, what a row's selection means. This file only draws it and turns
// clicks and keys into the model's operations.
//
// Differences from Swift:
// - Rows are windowed by hand (only the rows in view, plus a margin, are in the DOM), as
//   `NSOutlineView` reuses its cell views; the tree itself is never virtualized.
// - Expansion is not held by a view: a row is open unless the expansion store records it closed,
//   so the Mac's replay after `reloadData()` and its collapse-cascade filtering are not needed.
//   Closing a row that holds the selection selects that row, as `NSOutlineView` does.
// - The keyboard is the outline's own: arrows (the `SidebarKeyNavigation` rules the iPad port
//   wrote down from `NSOutlineView`), Enter, F2 (rename) and Delete. Delete runs the destructive
//   item of the row's menu — Kill Agent / Close Workspace, Delete Worktree, Remove Project,
//   Remove Machine — with the confirmation that menu item asks for.
// - Context menus (right-click, the menu key or Shift+F10) and the worktree add menu are in-page
//   menus (SidebarContextMenu.tsx) offering exactly `SidebarMenuModel`'s entries; what each does
//   is sidebarOutlineViewControllerActions.ts (WIN-7.8). Project rows drag to reorder with HTML5
//   drag and drop (sidebarOutlineViewControllerProjectDrag.ts). A machine row also shows its two
//   actions inline (WIN-8.14): Start Daemon while its daemon is stopped, and an add button (Open
//   Remote Project) while it runs.

import {
  type CSSProperties,
  type DragEvent as ReactDragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { useStore } from 'zustand';
import {
  type MachineSnapshot,
  type ProjectSnapshot,
  type SidebarNode,
  type SidebarSelection,
  isExpandable,
  projectAllAgents,
  selectionsEqual,
  sidebarSectionTitle,
} from '../../model/sidebarItem.ts';
import {
  type SidebarConfirmation,
  type SidebarMenuAction,
  type SidebarMenuContext,
  type SidebarMenuEntry,
  type WorktreeMigrationPreview,
  contextMenu,
} from '../../model/sidebarMenu.ts';
import {
  ALL_LOCATIONS,
  type SidebarLocationFilter,
  groupPrimary,
  isReachable,
  resolvedLocationFilter,
} from '../../model/projectGroup.ts';
import {
  hasDisclosure,
  type WorkspacesByProject,
  buildSidebarTree,
  isSelectable,
  isSettled,
  machinesSettled,
  makeSidebarRenderState,
  migrationRows,
  selectionFor,
  selectionMatches,
  sidebarAncestors,
  sidebarExpansion,
  sidebarRowPresentation,
  targetId,
} from '../../model/sidebarOutline.ts';
import { primaryAgentId } from '../../model/workspace.ts';
import { structurallyEqual } from '../../model/workspaceModel.ts';
import {
  type createSidebarExpansionStore,
  useSidebarExpansionStore,
} from '../../state/sidebarExpansionStore.ts';
import { Icon } from '../../theme/Icon.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import { type SidebarMenuPosition, SidebarContextMenu } from './SidebarContextMenu.tsx';
import {
  type SidebarActionContext,
  destructiveAction,
  findWorkspace,
  performSidebarMenuAction,
} from './sidebarOutlineViewControllerActions.ts';
import {
  type ProjectDropTarget,
  dropPositionAt,
  draggedProjectId,
  isProjectDrag,
  projectDropTarget,
  startProjectDrag,
} from './sidebarOutlineViewControllerProjectDrag.ts';
import { SidebarGlyphView, useSidebarMotion } from './SidebarRowStyle.tsx';
import './sidebar.css';

/** `PurePointTheme.sidebarRowHeight`. */
export const SIDEBAR_ROW_HEIGHT = 26;
/** Rows drawn above and below the visible ones, so a scroll never shows a gap. */
const OVERSCAN_ROWS = 8;
/** The viewport assumed before one has been measured (tests have no layout). */
const FALLBACK_VIEWPORT_HEIGHT = 800;

export type SidebarExpansionStoreApi = ReturnType<typeof createSidebarExpansionStore>;

function sidebarTime(): number {
  return Date.now();
}

function useSidebarSignalRefresh(
  projects: readonly ProjectSnapshot[],
  machines: readonly MachineSnapshot[],
): void {
  const [, refresh] = useState(0);
  useEffect(() => {
    const transitions = [...projects, ...machines.flatMap((machine) => machine.projects)]
      .filter((project) => !project.isUnavailable)
      .flatMap(projectAllAgents)
      .flatMap((agent) => {
        const observation = agent.signal?.observation;
        return observation?.state === 'current'
          ? [observation.last_received_at_ms, observation.expires_at_ms]
          : [];
      });
    let timer: number | undefined;
    const schedule = () => {
      const now = sidebarTime();
      const next = transitions.reduce<number>(
        (earliest, time) =>
          typeof time === 'number' && time > now ? Math.min(earliest, time) : earliest,
        Infinity,
      );
      if (next < Infinity) {
        timer = window.setTimeout(
          () => {
            refresh((revision) => revision + 1);
            schedule();
          },
          Math.min(next - now, 2_147_483_647),
        );
      }
    };
    schedule();
    return () => {
      window.clearTimeout(timer);
    };
  }, [projects, machines]);
}

/** How a row was chosen. */
export interface SidebarSelectOptions {
  readonly additive?: boolean;
}

/** What the controller reports (Swift's `on…` callbacks), addressed by ids. */
export interface SidebarOutlineCallbacks {
  /**
   * A row was chosen; null clears the selection. `additive` is a Ctrl+click, which adds a
   * workspace's agents to the terminals on screen rather than replacing them.
   */
  readonly onSelectionChanged?: (
    selection: SidebarSelection | null,
    options?: SidebarSelectOptions,
  ) => void;
  /** An add button: (project, selection context, whether worktree variants are offered). */
  readonly onShowCommandPalette?: (
    projectId: string,
    selection: SidebarSelection | null,
    includeWorktree: boolean,
  ) => void;
  /** Kill every agent in a workspace and close it: (project, workspace). */
  readonly onKillWorkspace?: (projectId: string, workspaceId: string) => void;
  /** Rename a workspace's primary agent: (project, agent, new name). */
  readonly onRenameAgent?: (projectId: string, agentId: string, name: string) => void;
  readonly onDeleteWorktree?: (projectId: string, worktreeId: string, localOnly: boolean) => void;
  readonly onRemoveProject?: (projectId: string) => void;
  /**
   * Convert…: preview `migrate_worktrees` on the project's computer. Null when there is nothing to
   * confirm (already converted, or it failed and said so).
   */
  readonly onPreviewWorktreeMigration?: (
    projectId: string,
  ) => Promise<WorktreeMigrationPreview | null>;
  /** Convert… confirmed: convert the project's worktrees, then reload it. */
  readonly onConvertWorktrees?: (projectId: string) => void;
  /** The empty state's and the Home group's add buttons open this computer's Home palette. */
  readonly onShowMachinePalette?: (machineId: string) => void;
  readonly onKillWorktreeAgents?: (projectId: string, worktreeId: string) => void;
  readonly onKillAllProjectAgents?: (projectId: string) => void;
  /** Hide on This PC: a remote project leaves this PC's sidebar only. */
  readonly onHideProject?: (projectId: string) => void;
  readonly onRetryLayout?: (projectId: string) => void;
  /**
   * Move Up (`step` -1) / Move Down (+1): a whole project, by project ID, one place among the
   * projects `shown` (the ones the location filter leaves).
   */
  readonly onStepProjectGroup?: (groupId: string, step: number, shown: readonly string[]) => void;
  /** A drag dropped a project just before another (null: at the end), by project ID. */
  readonly onDropProjectGroup?: (groupId: string, before: string | null) => void;
  readonly onConnectMachine?: (machineId: string) => void;
  /** A machine's Connection Log… (MACH-018). */
  readonly onShowConnectionLog?: (machineId: string) => void;
  /** Publish… on a checkout with no remote: the Publish sheet (MESH-PROJ.3). */
  readonly onPublishProject?: (projectId: string) => void;
  /** Open at <computer>… on a project row: the Open at dialog (MESH-PROJ.4). */
  readonly onOpenAtComputer?: (groupId: string, machineId: string | null) => void;
}

export interface SidebarOutlineViewControllerProps extends SidebarOutlineCallbacks {
  readonly projects: readonly ProjectSnapshot[];
  readonly machines?: readonly MachineSnapshot[];
  /** Canonical workspaces per project key: the sidebar renders these and nothing else. */
  readonly workspacesByProject?: WorkspacesByProject;
  /** The workspace whose grid is on screen. */
  readonly activeWorkspaceId?: string | null;
  /** The shell's selection; the row it names is selected (programmatic selection). */
  readonly selection?: SidebarSelection | null;
  readonly expansionStore?: SidebarExpansionStoreApi;
  /** What the confirmations read beyond the row (machine names, Point Guard folders). */
  readonly menuContext?: SidebarMenuContext;
  /** Project order by project ID on this client (D-H18). */
  readonly order?: readonly string[];
  /** The sidebar header's location filter. */
  readonly filter?: SidebarLocationFilter;
}

/** One visible row. */
export interface SidebarRow {
  readonly node: SidebarNode;
  readonly depth: number;
  /** Index of the parent among the visible rows. */
  readonly parent: number | null;
  readonly isExpanded: boolean;
}

/** The rows on screen, top to bottom: every row whose ancestors are all open. */
export function visibleRows(
  nodes: readonly SidebarNode[],
  closedRowKeys: ReadonlySet<string>,
): SidebarRow[] {
  const rows: SidebarRow[] = [];
  const walk = (level: readonly SidebarNode[], depth: number, parent: number | null) => {
    for (const node of level) {
      const isExpanded = isExpandable(node) && !closedRowKeys.has(node.rowKey);
      const index = rows.length;
      rows.push({ node, depth, parent, isExpanded });
      if (isExpanded) walk(node.children, depth + 1, index);
    }
  };
  walk(nodes, 0, null);
  return rows;
}

// MARK: - Keyboard navigation (Swift `SidebarKeyNavigation`)

export type SidebarKey = 'up' | 'down' | 'left' | 'right';

export type SidebarKeyCommand =
  | { readonly kind: 'select'; readonly index: number }
  | { readonly kind: 'expand'; readonly index: number }
  | { readonly kind: 'collapse'; readonly index: number }
  | { readonly kind: 'none' };

/**
 * Arrow-key movement through the visible rows, as `NSOutlineView` moves its selection: up and down
 * step over rows that cannot be selected, right opens a closed row, and left closes an open row or
 * moves to the row's parent.
 */
export function sidebarKeyCommand(
  key: SidebarKey,
  rows: readonly SidebarRow[],
  selected: number | null,
): SidebarKeyCommand {
  const current = selected !== null && selected >= 0 && selected < rows.length ? selected : null;
  const selectable = (index: number) => {
    const row = rows[index];
    return row !== undefined && isSelectable(row.node);
  };
  switch (key) {
    case 'down': {
      for (let index = current === null ? 0 : current + 1; index < rows.length; index++) {
        if (selectable(index)) return { kind: 'select', index };
      }
      return { kind: 'none' };
    }
    case 'up': {
      for (let index = (current ?? rows.length) - 1; index >= 0; index--) {
        if (selectable(index)) return { kind: 'select', index };
      }
      return { kind: 'none' };
    }
    case 'left': {
      if (current === null) return { kind: 'none' };
      const row = rows[current];
      if (row === undefined) return { kind: 'none' };
      if (hasDisclosure(row.node) && row.isExpanded) return { kind: 'collapse', index: current };
      if (row.parent !== null && selectable(row.parent)) {
        return { kind: 'select', index: row.parent };
      }
      return { kind: 'none' };
    }
    case 'right': {
      if (current === null) return { kind: 'none' };
      const row = rows[current];
      if (row === undefined) return { kind: 'none' };
      return hasDisclosure(row.node) && !row.isExpanded
        ? { kind: 'expand', index: current }
        : { kind: 'none' };
    }
  }
}

const ARROW_KEYS: Readonly<Record<string, SidebarKey>> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
};

// MARK: - Lookups

function findNode(
  nodes: readonly SidebarNode[],
  matches: (node: SidebarNode) => boolean,
): SidebarNode | null {
  for (const node of nodes) {
    if (matches(node)) return node;
    const found = findNode(node.children, matches);
    if (found !== null) return found;
  }
  return null;
}

function rowDomId(rowKey: string): string {
  return 'sidebar-row-' + rowKey.replace(/[^\w-]/g, '_');
}

/**
 * A row's stable test id: `sidebar-row-<kind>-<name>`, named as the row reads (a project by its
 * folder, a worktree by its name, an agent by its title).
 */
function rowTestId(node: SidebarNode, title: string): string {
  switch (node.kind) {
    case 'worktree':
      return `sidebar-row-worktree-${node.worktree.name}`;
    case 'workspace':
      return `sidebar-row-agent-${title}`;
    case 'projectGroup':
      return `sidebar-row-project-${title}`;
    case 'computer':
      return `sidebar-row-computer-${title}`;
    case 'section':
      return `sidebar-section-${node.section}`;
    default:
      return `sidebar-row-${node.kind}-${title}`;
  }
}

// MARK: - Cells

function AddButton({
  label,
  onClick,
  tabIndex,
}: {
  label: string;
  onClick: () => void;
  tabIndex: number;
}) {
  return (
    <button
      type="button"
      className="sidebar-add-button"
      aria-label={label}
      title={label}
      tabIndex={tabIndex}
      onMouseDown={(event) => {
        event.stopPropagation();
      }}
      onClick={(event) => {
        event.stopPropagation();
        onClick();
      }}
    >
      <Icon name="plus" size={11} />
    </button>
  );
}

type CellActionsProps = {
  readonly node: SidebarNode;
  readonly tabIndex: number;
  readonly onAdd: (node: SidebarNode) => void;
};

function CellActions({ node, tabIndex, onAdd }: CellActionsProps) {
  if (
    ((node.kind === 'worktree' || node.kind === 'workspace') && isReachable(node.location)) ||
    // The project row is its main checkout: + opens the palette there.
    (node.kind === 'projectGroup' &&
      node.group.checkouts.some((checkout) => isReachable(checkout.location))) ||
    node.kind === 'addProjectPrompt' ||
    (node.kind === 'computer' && node.canStart)
  ) {
    return (
      <AddButton
        label={
          node.kind === 'addProjectPrompt'
            ? 'Add Project'
            : node.kind === 'computer'
              ? `New Session on ${node.location.name}`
              : 'Add'
        }
        tabIndex={tabIndex}
        onClick={() => {
          onAdd(node);
        }}
      />
    );
  }
  return null;
}

// MARK: - Rename editor

function RenameField({
  initial,
  onCommit,
  onCancel,
}: {
  initial: string;
  onCommit: (value: string) => void;
  onCancel: () => void;
}) {
  const [value, setValue] = useState(initial);
  const done = useRef(false);
  return (
    <input
      className="sidebar-rename"
      aria-label="Rename"
      value={value}
      // Focus and select-all once mounted, as the Mac's field editor does.
      ref={(input) => {
        if (input !== null && document.activeElement !== input && !done.current) {
          input.focus();
          input.select();
        }
      }}
      onChange={(event) => {
        setValue(event.target.value);
      }}
      onMouseDown={(event) => {
        event.stopPropagation();
      }}
      onClick={(event) => {
        event.stopPropagation();
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Enter') {
          event.preventDefault();
          done.current = true;
          onCommit(value);
        } else if (event.key === 'Escape') {
          event.preventDefault();
          done.current = true;
          onCancel();
        }
      }}
      onBlur={() => {
        if (done.current) return;
        done.current = true;
        onCommit(value);
      }}
    />
  );
}

// MARK: - Confirmation (Swift `showConfirmation`, an NSAlert sheet)

export function SidebarConfirmationDialog({
  confirmation,
  onConfirm,
  onCancel,
}: {
  confirmation: SidebarConfirmation;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onCancel();
      }}
    >
      <div
        className="sidebar-confirm"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="sidebar-confirm-title"
        aria-describedby="sidebar-confirm-message"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 id="sidebar-confirm-title" className="sidebar-confirm-title">
          {confirmation.title}
        </h2>
        <p id="sidebar-confirm-message" className="sidebar-confirm-message">
          {confirmation.message}
        </p>
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
          {/* The alert's first button is its default, as NSAlert makes it. */}
          <button
            type="button"
            data-default="true"
            ref={(button) => {
              button?.focus();
            }}
            onClick={onConfirm}
          >
            {confirmation.confirmTitle}
          </button>
        </div>
      </div>
    </div>
  );
}

// MARK: - Controller

interface PendingConfirmation {
  readonly confirmation: SidebarConfirmation;
  readonly action: () => void;
}

interface Pick {
  /** The row the user chose. */
  readonly rowKey: string;
  /** The shell's selection that pick stands for (rows that report none keep the current one). */
  readonly selection: SidebarSelection | null;
}

interface TreeCache {
  readonly renderState: ReturnType<typeof makeSidebarRenderState>;
  readonly nodes: SidebarNode[];
}

const EMPTY_MACHINES: readonly MachineSnapshot[] = [];
const EMPTY_WORKSPACES: WorkspacesByProject = {};
const EMPTY_ORDER: readonly string[] = [];

export function SidebarOutlineViewController({
  projects,
  machines = EMPTY_MACHINES,
  workspacesByProject = EMPTY_WORKSPACES,
  activeWorkspaceId = null,
  selection = null,
  expansionStore = useSidebarExpansionStore,
  menuContext,
  order = EMPTY_ORDER,
  filter = ALL_LOCATIONS,
  ...callbacks
}: SidebarOutlineViewControllerProps) {
  // Rebuild the tree only when what the rows show has changed (Swift `lastRenderState`), so an
  // unchanged refresh keeps every node — and with it the selection and scroll — as it was.
  useSidebarSignalRefresh(projects, machines);
  const now = sidebarTime();
  const renderState = makeSidebarRenderState(
    projects,
    machines,
    workspacesByProject,
    activeWorkspaceId,
    now,
    order,
    filter,
  );
  const [tree, setTree] = useState<TreeCache>(() => ({
    renderState,
    nodes: buildSidebarTree(projects, machines, workspacesByProject, now, order, filter),
  }));
  let nodes = tree.nodes;
  if (!structurallyEqual(tree.renderState, renderState)) {
    nodes = buildSidebarTree(projects, machines, workspacesByProject, now, order, filter);
    setTree({ renderState, nodes });
  }
  // While the location filter hides rows, the tree is not the whole tree: their closed state is
  // kept rather than pruned.
  const isFiltered =
    resolvedLocationFilter(
      filter,
      machines.filter((machine) => machine.isLocal !== true).map((machine) => machine.id),
    ).kind !== 'all';

  const closedRowKeys = useStore(expansionStore, (state) => state.closedRowKeys);
  const rows = visibleRows(nodes, closedRowKeys);

  const [pick, setPick] = useState<Pick | null>(null);
  const [renaming, setRenaming] = useState<{ workspaceId: string; original: string } | null>(null);
  const [pending, setPending] = useState<PendingConfirmation | null>(null);
  const [menu, setMenu] = useState<{
    entries: SidebarMenuEntry[];
    position: SidebarMenuPosition;
    label: string;
  } | null>(null);
  const [dropIndicator, setDropIndicator] = useState<{
    rowKey: string;
    position: 'before' | 'after';
  } | null>(null);
  /** The project being dragged from this outline (`getData` is empty until the drop). */
  const dragging = useRef<string | null>(null);
  const [viewport, setViewport] = useState({ top: 0, height: 0 });
  const scroller = useRef<HTMLDivElement>(null);
  const motion = useSidebarMotion();
  const lastRevealedKey = useRef<string | null>(null);

  // The selected row: the user's pick while it still stands for the shell's selection, otherwise
  // the first row the selection names (Swift `selectNode(for:)`).
  const target = targetId(selection);
  const matchesSelection = (node: SidebarNode) =>
    selection !== null && selectionMatches(node, selection);
  let selectedNode: SidebarNode | null = null;
  if (pick !== null) {
    const picked = findNode(nodes, (node) => node.rowKey === pick.rowKey);
    if (
      picked !== null &&
      (matchesSelection(picked) || selectionsEqual(pick.selection, selection))
    ) {
      selectedNode = picked;
    }
  }
  if (selectedNode === null && target !== null) {
    selectedNode = findNode(nodes, matchesSelection);
  }
  const selectedKey = selectedNode?.rowKey ?? null;
  const selectedIndex =
    selectedKey === null ? null : rows.findIndex((row) => row.node.rowKey === selectedKey);

  const computersSettled = machinesSettled(machines);
  // Record the rows that are closed once the tree is settled, dropping rows that are gone
  // (Swift `restoreExpansionState`).
  useEffect(() => {
    // Rows the machine-first tree saved closed stay closed under their new keys.
    expansionStore.getState().migrate(migrationRows(nodes));
    if (!isSettled(nodes) || !computersSettled || isFiltered) return;
    const store = expansionStore.getState();
    store.record(sidebarExpansion(nodes, store.closedRowKeys).closed);
  }, [nodes, computersSettled, expansionStore, isFiltered]);

  // A row inside a closed row has no row of its own yet, so its ancestors are opened first.
  useEffect(() => {
    if (selectedKey === null) return;
    const store = expansionStore.getState();
    for (const ancestor of sidebarAncestors((node) => node.rowKey === selectedKey, nodes)) {
      if (store.closedRowKeys.has(ancestor.rowKey)) store.setExpanded(ancestor.rowKey, true);
    }
  }, [selectedKey, nodes, expansionStore]);

  // Bring a newly selected row into view.
  useEffect(() => {
    if (selectedKey === lastRevealedKey.current) return;
    if (selectedIndex === null || selectedIndex < 0) return;
    lastRevealedKey.current = selectedKey;
    const element = scroller.current;
    if (element === null) return;
    const top = selectedIndex * SIDEBAR_ROW_HEIGHT;
    const height = element.clientHeight;
    if (top < element.scrollTop) element.scrollTop = top;
    else if (height > 0 && top + SIDEBAR_ROW_HEIGHT > element.scrollTop + height) {
      element.scrollTop = top + SIDEBAR_ROW_HEIGHT - height;
    }
  }, [selectedKey, selectedIndex]);

  // Track the viewport for windowing.
  useEffect(() => {
    const element = scroller.current;
    if (element === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      setViewport({ top: element.scrollTop, height: element.clientHeight });
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
    };
  }, []);

  // MARK: Actions

  const choose = (node: SidebarNode, additive = false) => {
    if (!isSelectable(node)) return;
    const next = selectionFor(node);
    setPick({ rowKey: node.rowKey, selection: next ?? selection });
    if (next === null) return;
    if (additive) callbacks.onSelectionChanged?.(next, { additive: true });
    else callbacks.onSelectionChanged?.(next);
  };

  const setExpanded = (node: SidebarNode, expanded: boolean) => {
    expansionStore.getState().setExpanded(node.rowKey, expanded);
    // Closing a row that holds the selection selects the row, as NSOutlineView does.
    if (
      !expanded &&
      selectedKey !== null &&
      selectedKey !== node.rowKey &&
      sidebarAncestors((candidate) => candidate.rowKey === selectedKey, nodes).includes(node)
    ) {
      choose(node);
    }
  };

  const confirm = (confirmation: SidebarConfirmation, action: () => void) => {
    setPending({ confirmation, action });
  };

  const beginRename = (node: SidebarNode) => {
    if (node.kind !== 'workspace') return;
    const title = node.workspaceState.title;
    setRenaming({ workspaceId: node.workspace.id, original: title });
  };

  const actionContext: SidebarActionContext = {
    callbacks,
    nodes,
    workspacesByProject,
    menuContext,
    confirm,
    beginRename: (workspaceId) => {
      const node = findNode(
        nodes,
        (candidate) => candidate.kind === 'workspace' && candidate.workspace.id === workspaceId,
      );
      if (node !== null) beginRename(node);
    },
  };

  /** Swift `perform(_:on:)`. */
  const perform = (action: SidebarMenuAction) => {
    performSidebarMenuAction(action, actionContext);
  };

  // MARK: Menus

  const openMenu = (entries: SidebarMenuEntry[], position: SidebarMenuPosition, label: string) => {
    if (entries.length === 0) return;
    setMenu({ entries, position, label });
  };

  /** Swift `menuNeedsUpdate(_:)`: a row's context menu. */
  const openContextMenu = (node: SidebarNode, position: SidebarMenuPosition) => {
    openMenu(contextMenu(node, menuContext), position, 'Row actions');
  };

  /** The keyboard's menu key or Shift+F10: the selected row's menu, under the row. */
  const openContextMenuForSelection = (node: SidebarNode) => {
    const element = scroller.current?.querySelector(`#${CSS.escape(rowDomId(node.rowKey))}`);
    const rect = element?.getBoundingClientRect();
    openContextMenu(
      node,
      rect === undefined ? { x: 0, y: 0 } : { x: rect.left + 16, y: rect.bottom },
    );
  };

  const closeMenu = useCallback((refocus: boolean) => {
    setMenu(null);
    if (refocus) scroller.current?.focus();
  }, []);

  /** Open the palette for the clicked row, even if another project is selected. */
  const add = (node: SidebarNode) => {
    if (node.kind === 'addProjectPrompt') {
      // The launcher at this computer's root; its Add Project… registers a folder here.
      callbacks.onShowMachinePalette?.('local');
    } else if (node.kind === 'computer') {
      // The launcher at that computer's root, which starts a session there.
      callbacks.onShowMachinePalette?.(node.location.machineId ?? 'local');
    } else if (node.kind === 'projectGroup') {
      // The palette starts at the first reachable checkout; its Location offers the others.
      const primary = groupPrimary(node.group);
      if (primary !== null) callbacks.onShowCommandPalette?.(primary.projectId, null, true);
    } else if (node.kind !== 'section') {
      callbacks.onShowCommandPalette?.(node.projectId, selectionFor(node), true);
    }
  };

  /** Delete: the destructive item of the row's menu. */
  const deleteRow = (node: SidebarNode) => {
    const action = destructiveAction(node);
    if (action !== null) perform(action);
  };

  // MARK: Project drag (Swift `SidebarOutlineViewController+ProjectDrag`)

  const dropTargetFor = (
    event: ReactDragEvent<HTMLElement>,
    node: SidebarNode,
  ): ProjectDropTarget | null => {
    const groupId = dragging.current ?? draggedProjectId(event.dataTransfer);
    if (groupId === null) return null;
    const rect = event.currentTarget.getBoundingClientRect();
    return projectDropTarget(
      groupId,
      node,
      dropPositionAt(event.clientY, rect.top, rect.height),
      nodes,
    );
  };

  const onRowDragOver = (event: ReactDragEvent<HTMLElement>, node: SidebarNode) => {
    if (!isProjectDrag(event.dataTransfer)) return;
    const target = dropTargetFor(event, node);
    if (target === null) {
      setDropIndicator(null);
      return;
    }
    event.preventDefault();
    event.dataTransfer.dropEffect = 'move';
    if (dropIndicator?.rowKey !== target.rowKey || dropIndicator.position !== target.position) {
      setDropIndicator({ rowKey: target.rowKey, position: target.position });
    }
  };

  const onRowDrop = (event: ReactDragEvent<HTMLElement>, node: SidebarNode) => {
    if (!isProjectDrag(event.dataTransfer)) return;
    const target = dropTargetFor(event, node);
    setDropIndicator(null);
    dragging.current = null;
    if (target === null) return;
    event.preventDefault();
    callbacks.onDropProjectGroup?.(target.drop.groupId, target.drop.before);
  };

  const endRename = (value: string | null) => {
    const editing = renaming;
    setRenaming(null);
    scroller.current?.focus();
    if (editing === null || value === null) return;
    const name = value.trim();
    if (name === '' || name === editing.original) return;
    // Renaming a workspace renames the agent it is named after.
    const found = findWorkspace(workspacesByProject, editing.workspaceId);
    const agentId = found === null ? null : primaryAgentId(found.workspace);
    if (found !== null && agentId !== null) {
      callbacks.onRenameAgent?.(found.projectId, agentId, name);
    }
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget) return;
    const current = selectedIndex === null || selectedIndex < 0 ? null : selectedIndex;
    // The menu key and Shift+F10 open the selected row's menu (Swift: a menu with no clicked row
    // uses the selection).
    const menuKey =
      event.key === 'ContextMenu' ||
      (event.key === 'F10' && event.shiftKey && !event.ctrlKey && !event.altKey);
    if (menuKey) {
      event.preventDefault();
      const node = current === null ? undefined : rows[current]?.node;
      if (node !== undefined) openContextMenuForSelection(node);
      return;
    }
    // Plain keys only: a modified key belongs to the app's commands.
    if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
    const arrow = ARROW_KEYS[event.key];
    if (arrow !== undefined) {
      event.preventDefault();
      const command = sidebarKeyCommand(arrow, rows, current);
      const row = command.kind === 'none' ? undefined : rows[command.index];
      if (row === undefined) return;
      if (command.kind === 'select') choose(row.node);
      else setExpanded(row.node, command.kind === 'expand');
      return;
    }
    const row = current === null ? undefined : rows[current];
    if (row === undefined) return;
    switch (event.key) {
      case 'Enter': {
        event.preventDefault();
        const next = selectionFor(row.node);
        if (next !== null) callbacks.onSelectionChanged?.(next);
        return;
      }
      case 'F2':
        event.preventDefault();
        beginRename(row.node);
        return;
      case 'Delete':
        event.preventDefault();
        deleteRow(row.node);
        return;
    }
  };

  // MARK: Windowing

  const viewportHeight = viewport.height > 0 ? viewport.height : FALLBACK_VIEWPORT_HEIGHT;
  const first = Math.max(0, Math.floor(viewport.top / SIDEBAR_ROW_HEIGHT) - OVERSCAN_ROWS);
  const last = Math.min(
    rows.length,
    Math.ceil((viewport.top + viewportHeight) / SIDEBAR_ROW_HEIGHT) + OVERSCAN_ROWS,
  );

  const rendered = rows.slice(first, last).map((row, offset) => {
    const index = first + offset;
    const { node } = row;
    const rowY = index * SIDEBAR_ROW_HEIGHT;
    const isVisible =
      rowY < viewport.top + viewportHeight && rowY + SIDEBAR_ROW_HEIGHT > viewport.top;
    const tabIndex = isVisible ? 0 : -1;
    const disclosure = hasDisclosure(node);
    const cell = sidebarRowPresentation(node, disclosure && row.isExpanded);
    const path = [node.kind === 'worktree' ? node.worktree.branch : cell.title];
    for (let parent = row.parent; parent !== null;) {
      const ancestor = rows[parent];
      if (ancestor === undefined) break;
      path.unshift(sidebarRowPresentation(ancestor.node, ancestor.isExpanded).title);
      parent = ancestor.parent;
    }
    const tooltip =
      cell.tooltip && cell.tooltip !== path.at(-1)
        ? `${path.join(' › ')} · ${cell.tooltip}`
        : path.join(' › ');
    if (node.kind === 'section') {
      // A heading draws its text only: its group below is labelled by it, so a screen reader
      // announces "Machines, group" once instead of a dimmed item it cannot act on.
      return (
        <div
          key={node.rowKey}
          id={rowDomId(node.rowKey)}
          className="sidebar-row"
          data-kind="section"
          data-row-key={node.rowKey}
          data-testid={rowTestId(node, cell.title)}
          aria-hidden="true"
          style={{ top: rowY, height: SIDEBAR_ROW_HEIGHT, '--sidebar-depth': 0 } as CSSProperties}
        >
          <span className="sidebar-row-name" style={{ fontSize: cell.nameSize }}>
            {cell.title}
          </span>
        </div>
      );
    }
    const isRenaming = node.kind === 'workspace' && renaming?.workspaceId === node.workspace.id;
    const selected = node.rowKey === selectedKey;
    return (
      <div
        key={node.rowKey}
        id={rowDomId(node.rowKey)}
        className="sidebar-row"
        role="treeitem"
        data-kind={node.kind}
        data-row-key={node.rowKey}
        data-testid={rowTestId(node, cell.title)}
        data-agent-id={
          node.kind === 'workspace' ? (primaryAgentId(node.workspace) ?? undefined) : undefined
        }
        aria-level={row.depth + 1}
        aria-selected={isSelectable(node) ? selected : undefined}
        aria-expanded={disclosure ? row.isExpanded : undefined}
        aria-label={cell.accessibilityLabel}
        title={tooltip}
        style={
          { top: rowY, height: SIDEBAR_ROW_HEIGHT, '--sidebar-depth': row.depth } as CSSProperties
        }
        data-drop-position={
          dropIndicator?.rowKey === node.rowKey ? dropIndicator.position : undefined
        }
        data-dimmed={cell.isDimmed === true ? 'true' : undefined}
        draggable={node.kind === 'projectGroup' && renaming === null ? true : undefined}
        onMouseDown={(event) => {
          if (event.button !== 0) return;
          choose(node, event.ctrlKey);
        }}
        onContextMenu={(event) => {
          // The row's menu, not WebView2's; the selection stays as it was, as on the Mac.
          event.preventDefault();
          event.stopPropagation();
          openContextMenu(node, { x: event.clientX, y: event.clientY });
        }}
        onDragStart={(event) => {
          if (node.kind !== 'projectGroup') return;
          dragging.current = node.group.id;
          startProjectDrag(event.dataTransfer, node.group.id);
        }}
        onDragEnd={() => {
          dragging.current = null;
          setDropIndicator(null);
        }}
        onDragOver={(event) => {
          onRowDragOver(event, node);
        }}
        onDrop={(event) => {
          onRowDrop(event, node);
        }}
      >
        {cell.glyph !== null && (
          <span className="sidebar-glyph-slot" data-disclosure={disclosure}>
            <SidebarGlyphView
              glyph={cell.glyph}
              hue={cell.hue}
              animate={motion && viewport.height > 0 && isVisible}
            />
            {disclosure && (
              <button
                type="button"
                className="sidebar-disclosure"
                tabIndex={tabIndex}
                aria-label={row.isExpanded ? 'Collapse' : 'Expand'}
                onMouseDown={(event) => {
                  event.stopPropagation();
                }}
                onClick={(event) => {
                  event.stopPropagation();
                  setExpanded(node, !row.isExpanded);
                  scroller.current?.focus();
                }}
              >
                <Icon name={row.isExpanded ? 'chevron.down' : 'chevron.right'} size={9} />
              </button>
            )}
          </span>
        )}
        {isRenaming ? (
          <RenameField
            initial={renaming.original}
            onCommit={endRename}
            onCancel={() => {
              endRename(null);
            }}
          />
        ) : (
          <span
            className="sidebar-row-name"
            data-medium={cell.nameIsMedium}
            style={{ fontSize: cell.nameSize }}
          >
            {cell.title}
          </span>
        )}
        {cell.warning !== undefined && (
          <Icon
            name="exclamationmark.triangle.fill"
            size={10}
            className="sidebar-warning"
            label={cell.warning}
          />
        )}
        {cell.counts.map(({ label, value }) => (
          <span className="sidebar-count" key={label}>
            <Icon
              name={label === 'panes' ? 'rectangle.split.2x2' : 'square.stack'}
              size={9}
              label={label === 'panes' ? 'Panes' : 'Tabs'}
            />
            {value}
          </span>
        ))}
        {cell.notes.map(({ text, tone }, index) => (
          <span className="sidebar-note" data-tone={tone} key={index}>
            {text}
          </span>
        ))}
        {cell.badge !== undefined && (
          // On another computer: its icon in its color, named on hover; the row's label names it too.
          <span
            className="sidebar-location-badge"
            data-testid="sidebar-location-badge"
            data-hue={cell.badge.hue}
            title={cell.badge.name}
            aria-hidden="true"
          >
            <Icon name={cell.badge.symbol} size={9} />
          </span>
        )}
        <CellActions node={node} tabIndex={tabIndex} onAdd={add} />
      </div>
    );
  });

  // The rows in view, each heading's rows in a group named by it (its heading may be scrolled
  // out of the window, so the group carries the name itself).
  const grouped: { key: string; label: string | null; rows: ReactNode[] }[] = [];
  let heading: SidebarNode | null = null;
  for (let index = first - 1; index >= 0; index--) {
    const node = rows[index]?.node;
    if (node?.kind === 'section') {
      heading = node;
      break;
    }
  }
  rendered.forEach((element, offset) => {
    const node = rows[first + offset]?.node;
    if (node?.kind === 'section') heading = node;
    const key = heading?.rowKey ?? 'ungrouped';
    const current = grouped.at(-1);
    if (current?.key === key) current.rows.push(element);
    else {
      grouped.push({
        key,
        label: heading?.kind === 'section' ? sidebarSectionTitle(heading.section) : null,
        rows: [element],
      });
    }
  });

  return (
    <>
      <div
        ref={scroller}
        className="sidebar-outline"
        role="tree"
        aria-label="Machines and projects"
        tabIndex={0}
        aria-activedescendant={
          selectedKey !== null && selectedIndex !== null && selectedIndex >= 0
            ? rowDomId(selectedKey)
            : undefined
        }
        data-row-count={rows.length}
        onScroll={(event) => {
          const element = event.currentTarget;
          setViewport({ top: element.scrollTop, height: element.clientHeight });
        }}
        onKeyDown={onKeyDown}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
            setDropIndicator(null);
          }
        }}
      >
        <QuietScrollLayer axis="y" />
        <div
          className="sidebar-outline-canvas"
          style={{ height: rows.length * SIDEBAR_ROW_HEIGHT }}
        >
          {grouped.map((group) =>
            group.label === null ? (
              group.rows
            ) : (
              <div key={group.key} role="group" aria-label={group.label}>
                {group.rows}
              </div>
            ),
          )}
        </div>
      </div>
      {menu !== null &&
        createPortal(
          <SidebarContextMenu
            entries={menu.entries}
            position={menu.position}
            label={menu.label}
            onClose={closeMenu}
            onChoose={(action) => {
              closeMenu(true);
              perform(action);
            }}
          />,
          document.body,
        )}
      {pending !== null && (
        <SidebarConfirmationDialog
          confirmation={pending.confirmation}
          onConfirm={() => {
            setPending(null);
            scroller.current?.focus();
            pending.action();
          }}
          onCancel={() => {
            setPending(null);
            scroller.current?.focus();
          }}
        />
      )}
    </>
  );
}
