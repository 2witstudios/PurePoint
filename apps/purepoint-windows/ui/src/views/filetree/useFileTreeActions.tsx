// What a file row's menu does, in the file tree and in the Agents & skills page's list: Open in
// Default App and Reveal in Explorer through the opener (`NSWorkspace` on the Mac; a program or
// script is never opened, Reveal is offered instead), Copy Path through the clipboard, and Rename…
// and Delete… through the host after a dialog.
import { type ReactNode, useState } from 'react';
import { joinPath, parentPath, type FileNode } from '../../model/fileNode';
import { fileHostErrorMessage, type FileHost } from '../../services/fileHost';
import { openInDefaultApp, revealInExplorer } from '../../services/opener';
import {
  FileTreeBlockedOpenDialog,
  FileTreeDeleteDialog,
  FileTreeErrorDialog,
  FileTreeRenameDialog,
} from './FileTreeDialogs';
import type { FileTreeActions } from './FileTreeOutlineViewController';
import './filetree.css';

function copy(text: string): void {
  void navigator.clipboard.writeText(text).catch(() => undefined);
}

type Pending =
  | { readonly kind: 'rename'; readonly node: FileNode }
  | { readonly kind: 'delete'; readonly node: FileNode }
  | { readonly kind: 'blocked'; readonly node: FileNode }
  | { readonly kind: 'error'; readonly title: string; readonly message: string };

export function useFileTreeActions({
  host,
  onFileSelected,
  onNodeExpanded = () => undefined,
  onNodeCollapsed = () => undefined,
  onChanged,
}: Pick<FileTreeActions, 'onFileSelected'> &
  Partial<Pick<FileTreeActions, 'onNodeExpanded' | 'onNodeCollapsed'>> & {
    host: FileHost;
    /** `node` was renamed to the path `target`, or deleted (null). */
    onChanged: (node: FileNode, target: string | null) => Promise<void>;
  }): { actions: FileTreeActions; dialogs: ReactNode } {
  const [pending, setPending] = useState<Pending | null>(null);
  const actions: FileTreeActions = {
    onFileSelected,
    onNodeExpanded,
    onNodeCollapsed,
    onOpenInDefaultApp: (node) => {
      // A program or script would run: offer Reveal in Explorer instead.
      if (openInDefaultApp(node.absolutePath) === 'blocked') setPending({ kind: 'blocked', node });
    },
    onRevealInExplorer: (node) => {
      revealInExplorer(node.absolutePath);
    },
    onCopyPath: (node) => {
      copy(node.absolutePath);
    },
    onCopyRelativePath: (node) => {
      copy(node.relativePath);
    },
    onRename: (node) => {
      setPending({ kind: 'rename', node });
    },
    onDelete: (node) => {
      setPending({ kind: 'delete', node });
    },
  };

  const fail = (title: string, error: unknown) => {
    setPending({ kind: 'error', title, message: fileHostErrorMessage(error) });
  };

  const dialogs = (
    <>
      {pending?.kind === 'rename' && (
        <FileTreeRenameDialog
          name={pending.node.name}
          onCancel={() => {
            setPending(null);
          }}
          onRename={(name) => {
            const { node } = pending;
            setPending(null);
            const rename = host.rename;
            if (rename === null || name === node.name) return;
            const target = joinPath(parentPath(node.absolutePath), name);
            rename(node.absolutePath, target).then(
              () => onChanged(node, target),
              (error: unknown) => {
                fail(`Could not rename ${node.name}`, error);
              },
            );
          }}
        />
      )}
      {pending?.kind === 'delete' && (
        <FileTreeDeleteDialog
          node={pending.node}
          onCancel={() => {
            setPending(null);
          }}
          onDelete={() => {
            const { node } = pending;
            setPending(null);
            host.remove(node.absolutePath).then(
              () => onChanged(node, null),
              (error: unknown) => {
                fail(`Could not delete ${node.name}`, error);
              },
            );
          }}
        />
      )}
      {pending?.kind === 'blocked' && (
        <FileTreeBlockedOpenDialog
          node={pending.node}
          onCancel={() => {
            setPending(null);
          }}
          onReveal={() => {
            const { node } = pending;
            setPending(null);
            revealInExplorer(node.absolutePath);
          }}
        />
      )}
      {pending?.kind === 'error' && (
        <FileTreeErrorDialog
          title={pending.title}
          message={pending.message}
          onDismiss={() => {
            setPending(null);
          }}
        />
      )}
    </>
  );
  return { actions, dialogs };
}
