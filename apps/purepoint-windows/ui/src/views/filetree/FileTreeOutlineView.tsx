// Port of apps/purepoint-macos/purepoint-macos/Views/Editor/FileTreeOutlineView.swift (WIN-8.4):
// binds a FileTreeState to the outline (FileTreeOutlineViewController) and its menu's actions
// (useFileTreeActions).
//
// Difference from Swift: a remote file's Open Local Copy (fetch it to a temp file, then open that)
// is not offered; Copy Path names the file on its machine.
import { useStore } from 'zustand';
import type { FileTreeState } from '../../state/fileTreeState';
import { FileTreeOutlineViewController } from './FileTreeOutlineViewController';
import { fileTreeRows } from './fileTreeRows';
import { useFileTreeActions } from './useFileTreeActions';

export interface FileTreeOutlineViewProps {
  fileTreeState: FileTreeState;
  onFileSelected: (path: string, name: string) => void;
}

export function FileTreeOutlineView({ fileTreeState, onFileSelected }: FileTreeOutlineViewProps) {
  const rootNodes = useStore(fileTreeState.store, (s) => s.rootNodes);
  const expandedPaths = useStore(fileTreeState.store, (s) => s.expandedPaths);
  const searchQuery = useStore(fileTreeState.store, (s) => s.searchQuery);
  const selectedPath = useStore(fileTreeState.store, (s) => s.selectedFilePath);
  const host = fileTreeState.host;
  const rows = fileTreeRows(rootNodes, expandedPaths, searchQuery);

  const { actions, dialogs } = useFileTreeActions({
    host,
    onFileSelected,
    onNodeExpanded: (node) => void fileTreeState.expandNode(node),
    onNodeCollapsed: (node) => void fileTreeState.collapseNode(node),
    onChanged: () => fileTreeState.refresh(),
  });

  return (
    <>
      <FileTreeOutlineViewController
        rows={rows}
        selectedPath={selectedPath}
        isLocal={host.isLocal}
        hostIdentity={host.identity}
        canRename={host.rename !== null}
        actions={actions}
        onSelect={(path) => {
          fileTreeState.select(path);
        }}
      />
      {dialogs}
    </>
  );
}
