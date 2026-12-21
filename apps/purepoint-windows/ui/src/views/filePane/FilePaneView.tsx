// Port of apps/purepoint-macos/purepoint-macos/Views/FilePane/FilePaneView.swift (WIN-8.5): a tab
// showing a file navigator and editor rooted at the workspace's worktree or project. Its tree and
// editor state live in the tab's FileTabSession (fileTabStore.ts), so they survive the view being
// unmounted while the tab is hidden; the registry's pruning stops their watchers when it closes.
//
// Header: the tree toggle, then the open file's icon, name and unsaved dot (or the root's name),
// and for a Markdown file the Code / Preview picker (WIN-8.6; the session remembers it, Preview
// first). The tree is FileTreeSidebarView; the content is FileEditorContent, or the
// MarkdownPreviewView.
import { filePathDrag } from '../../services/filePathDrag';
import { useEffect, useState } from 'react';
import { useStore } from 'zustand';
import { detectEditorLanguage } from '../../model/editorLanguage';
import { editorLanguageIcon } from '../../model/editorTab';
import { pathName } from '../../model/fileNode';
import type { FileHost } from '../../services/fileHost';
import { EditorState } from '../../state/editorState';
import type { FileTabSession } from '../../state/fileTabStore';
import { FileTreeState } from '../../state/fileTreeState';
import { Icon } from '../../theme/Icon';
import { FileTreeSidebarView } from '../filetree/FileTreeSidebarView';
import { FileEditorContent } from './FileEditorContent';
import { MarkdownPreviewView } from './MarkdownPreviewView';
import './filePane.css';

/** The session's editor and tree, created the first time the tab is shown. */
export function fileTabStates(session: FileTabSession): {
  editor: EditorState;
  fileTree: FileTreeState;
} {
  const editor = session.editor instanceof EditorState ? session.editor : new EditorState();
  const fileTree =
    session.fileTree instanceof FileTreeState ? session.fileTree : new FileTreeState();
  session.editor = editor;
  session.fileTree = fileTree;
  return { editor, fileTree };
}

export interface FilePaneViewProps {
  rootPath: string;
  /** Where the root lives; remote files are read and saved through the machine's daemon. */
  host: FileHost;
  initialPath: string | null;
  /**
   * Nothing in the pane can be changed (a PurePoint built-in skill): files open read-only and the
   * tree offers no Rename… or Delete…. It may change while the pane is shown (a conflict settled
   * in favour of the built-in), and the open file follows.
   */
  readOnly?: boolean;
  session: FileTabSession;
  isFocused: boolean;
  /** The file shown changed: the tab records it, so its title and the restored file follow. */
  onPathChange: (path: string) => void;
}

export function FilePaneView({
  rootPath,
  host,
  initialPath,
  readOnly = false,
  session,
  isFocused,
  onPathChange,
}: FilePaneViewProps) {
  const [{ editor, fileTree }] = useState(() => fileTabStates(session));
  const [showTree, setShowTreeState] = useState(session.showTree);
  const file = useStore(editor.store, (s) => s.currentFile);
  const [showPreview, setShowPreviewState] = useState(session.showPreview);
  const isMarkdown = file?.language === 'markdown';
  const setShowPreview = (shown: boolean) => {
    session.setShowPreview(shown);
    setShowPreviewState(shown);
  };
  const setShowTree = (shown: boolean) => {
    session.setShowTree(shown);
    setShowTreeState(shown);
  };

  // Set before the first open below (effects run in order), and again whenever it changes.
  useEffect(() => {
    editor.setReadOnlyRoot(readOnly ? rootPath : null);
  }, [editor, readOnly, rootPath]);

  // Returning to a tab finds its session as it was left: only a first appearance (or a new root)
  // loads the tree and opens the tab's file.
  useEffect(() => {
    editor.setHost(host);
    if (session.loadedRoot !== rootPath) {
      void fileTree.load(rootPath, host);
      session.setLoadedRoot(rootPath);
    }
  }, [editor, fileTree, host, rootPath, session]);

  useEffect(() => {
    if (initialPath === null || editor.currentFile?.id === initialPath) return;
    void editor.openFile(initialPath, pathName(initialPath));
  }, [editor, initialPath]);

  const fileId = file?.id ?? null;
  useEffect(() => {
    if (fileId !== null && fileId !== initialPath) onPathChange(fileId);
  }, [fileId, initialPath, onPathChange]);

  return (
    <div className="file-pane" data-view="FilePaneView" data-testid="file-pane">
      <div className="file-pane-header">
        <button
          type="button"
          className="file-tree-icon-button"
          aria-label={showTree ? 'Hide file tree' : 'Show file tree'}
          title={showTree ? 'Hide file tree' : 'Show file tree'}
          onClick={() => {
            setShowTree(!showTree);
          }}
        >
          <Icon name="sidebar.left" size={14} />
        </button>
        {file !== null ? (
          <>
            <Icon
              name={editorLanguageIcon(detectEditorLanguage(file.name))}
              size={12}
              className="file-pane-file-icon"
            />
            <span
              className="file-pane-file-name"
              data-testid="file-pane-name"
              {...filePathDrag(file.id, host.identity)}
            >
              {file.name}
            </span>
            {file.isDirty && (
              <span
                className="file-pane-dirty"
                title="Unsaved changes"
                aria-label="Unsaved changes"
                data-testid="file-pane-dirty"
              />
            )}
          </>
        ) : (
          <span className="file-pane-root-name">{pathName(rootPath)}</span>
        )}
        <span className="file-pane-spacer" />
        {isMarkdown && (
          <div className="file-pane-picker" role="radiogroup" aria-label="Markdown view">
            {[false, true].map((preview) => (
              <button
                key={String(preview)}
                type="button"
                role="radio"
                aria-checked={showPreview === preview}
                onClick={() => {
                  setShowPreview(preview);
                }}
              >
                {preview ? 'Preview' : 'Code'}
              </button>
            ))}
          </div>
        )}
      </div>
      <div className="file-pane-body">
        {showTree && (
          <div className="file-pane-tree" style={{ width: session.treeWidth }}>
            <FileTreeSidebarView
              fileTreeState={fileTree}
              readOnly={readOnly}
              onHide={() => {
                setShowTree(false);
              }}
              onFileSelected={(path, name) => {
                void editor.openFile(path, name);
              }}
            />
          </div>
        )}
        <FileEditorContent
          editor={editor}
          emptyText="Select a file"
          autoFocus={isFocused}
          renderFile={(shown) =>
            shown.language === 'markdown' && showPreview ? (
              <MarkdownPreviewView
                markdown={shown.content}
                documentPath={shown.id}
                onOpenFile={(path) => {
                  void editor.openFile(path, pathName(path));
                }}
              />
            ) : null
          }
        />
      </div>
    </div>
  );
}
