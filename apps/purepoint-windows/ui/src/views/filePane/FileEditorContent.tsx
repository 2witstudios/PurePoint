// The editor column shared by FilePaneView, the worktree and root checkout views and the Agents &
// skills page (WIN-8.5): the notices (EditorNoticeBanners), then the open file (the editor, the
// Markdown preview, or the binary placeholder) or the empty state. Swift draws this in each view
// (`FilePaneView.content`, `WorktreeDetailView.editorContent`); the three are the same.
import { useEffect, useMemo } from 'react';
import { useStore } from 'zustand';
import type { FileHost } from '../../services/fileHost';
import { EditorState } from '../../state/editorState';
import type { SfSymbolName } from '../../theme/icons';
import { Icon } from '../../theme/Icon';
import { EditorNSView } from '../editor/EditorNSView';
import { EditorNoticeBanners } from '../editor/EditorNoticeBanners';
import { MarkdownPreviewView } from './MarkdownPreviewView';
import './filePane.css';

export function FilePanePlaceholder({ text, icon }: { text: string; icon: SfSymbolName }) {
  return (
    <div className="file-pane-placeholder">
      <Icon name={icon} size={28} className="file-pane-placeholder-icon" />
      <span>{text}</span>
    </div>
  );
}

export interface FileEditorContentProps {
  editor: EditorState;
  /** The empty state's text (Swift: "Select a file" in a pane, "Select a file to edit" in a view). */
  emptyText: string;
  autoFocus?: boolean;
  /** Show a Markdown file rendered, with its relative links opened by `onOpenFile`. */
  preview?: { readonly onOpenFile: (path: string) => void } | null;
}

export function FileEditorContent({
  editor,
  emptyText,
  autoFocus = false,
  preview = null,
}: FileEditorContentProps) {
  const file = useStore(editor.store, (s) => s.currentFile);
  return (
    <div className="file-editor-content">
      <EditorNoticeBanners editor={editor} />
      {file === null ? (
        <FilePanePlaceholder text={emptyText} icon="doc.text" />
      ) : file.isBinary ? (
        <FilePanePlaceholder text="Binary file — can't be shown" icon="doc.fill" />
      ) : preview !== null && file.language === 'markdown' ? (
        <MarkdownPreviewView
          markdown={file.content}
          documentPath={file.id}
          onOpenFile={preview.onOpenFile}
        />
      ) : (
        <EditorNSView
          // One editor per file: switching files starts a fresh undo history.
          key={file.id}
          content={file.content}
          language={file.language}
          isEditable={!file.isReadOnly}
          autoFocus={autoFocus}
          onContentChanged={(content) => {
            editor.updateContent(content);
          }}
          onSave={() => {
            void editor.requestSave();
          }}
        />
      )}
    </div>
  );
}

/** Code or Preview, over a Markdown file. */
export function MarkdownViewPicker({
  showPreview,
  onChange,
}: {
  showPreview: boolean;
  onChange: (showPreview: boolean) => void;
}) {
  return (
    <div className="file-pane-picker" role="radiogroup" aria-label="Markdown view">
      {[false, true].map((preview) => (
        <button
          key={String(preview)}
          type="button"
          role="radio"
          aria-checked={showPreview === preview}
          onClick={() => {
            onChange(preview);
          }}
        >
          {preview ? 'Preview' : 'Code'}
        </button>
      ))}
    </div>
  );
}

/**
 * A view's own EditorState (the worktree and root checkout views): a new one per root, on the
 * given host, its watcher stopped when the view goes (Swift `.task(id:)` and `.onDisappear`).
 */
export function useEditorState(rootPath: string, host: FileHost): EditorState {
  // eslint-disable-next-line react-hooks/exhaustive-deps -- a new editor per root and host
  const editor = useMemo(() => new EditorState(), [rootPath, host.identity]);
  editor.setHost(host);
  useEffect(
    () => () => {
      editor.stopWatching();
    },
    [editor],
  );
  return editor;
}
