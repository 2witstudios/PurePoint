// Port of apps/purepoint-macos/purepoint-macos/Views/Sidebar/SidebarOutlineViewController+ProjectDrag.swift
// (WIN-7.8).
//
// Dragging a project row reorders whole projects, by project ID, among the projects. The order is
// this client's (D-H18); checkouts inside a project are ordered, not dragged.
//
// Differences from Swift: HTML5 drag and drop (REQ-WINAPP-066) in place of the pasteboard. A
// drag carries the project ID under its own MIME type, which a drop target can see while the drag
// is over it (`getData` is empty until the drop). The Mac drops between rows; here a project row's
// top half drops before it and its bottom half after it, and any row inside a project drops before
// that project, as the Mac's `validateDrop` retargets it. The Computers title drops at the end of
// the projects.

import type { SidebarNode } from '../../model/sidebarItem.ts';
import { type ProjectDrop, projectDrop, sidebarAncestors } from '../../model/sidebarOutline.ts';

/** Swift `projectDragType` (`com.purepoint.sidebar-project`). */
export const PROJECT_DRAG_TYPE = 'application/x-purepoint-sidebar-project';

export function startProjectDrag(dataTransfer: DataTransfer, groupId: string): void {
  dataTransfer.setData(PROJECT_DRAG_TYPE, groupId);
  dataTransfer.effectAllowed = 'move';
}

export function isProjectDrag(dataTransfer: DataTransfer | null): boolean {
  return dataTransfer !== null && Array.from(dataTransfer.types).includes(PROJECT_DRAG_TYPE);
}

export function draggedProjectId(dataTransfer: DataTransfer | null): string | null {
  const id = dataTransfer?.getData(PROJECT_DRAG_TYPE) ?? '';
  return id === '' ? null : id;
}

export type ProjectDropPosition = 'before' | 'after';

/** The half of a row the pointer is over. */
export function dropPositionAt(clientY: number, top: number, height: number): ProjectDropPosition {
  return clientY < top + height / 2 ? 'before' : 'after';
}

/** Where the drop indicator is drawn and where the dragged project lands. */
export interface ProjectDropTarget {
  /** The row the indicator is drawn on. */
  readonly rowKey: string;
  readonly position: ProjectDropPosition;
  readonly drop: ProjectDrop;
}

/**
 * Swift `validateDrop`: a drop of project `groupId` over `hovered` (in `position`), or null when it
 * cannot land there (outside the projects, or where it already is).
 */
export function projectDropTarget(
  groupId: string,
  hovered: SidebarNode,
  position: ProjectDropPosition,
  roots: readonly SidebarNode[],
): ProjectDropTarget | null {
  if (hovered.kind === 'sectionHeader') {
    // The Computers title: after the last project.
    const index = roots.indexOf(hovered);
    const drop = index === -1 ? null : projectDrop(groupId, null, index, roots);
    return drop === null ? null : { rowKey: hovered.rowKey, position: 'before', drop };
  }
  // Hovering on or inside a project means that project.
  const project =
    hovered.kind === 'projectGroup'
      ? hovered
      : sidebarAncestors((node) => node === hovered, roots).find(
          (node) => node.kind === 'projectGroup',
        );
  if (project === undefined) return null;
  const childIndex = roots.indexOf(project);
  if (childIndex === -1) return null;
  const side: ProjectDropPosition = project === hovered ? position : 'before';
  const drop = projectDrop(groupId, null, childIndex + (side === 'after' ? 1 : 0), roots);
  return drop === null ? null : { rowKey: project.rowKey, position: side, drop };
}
