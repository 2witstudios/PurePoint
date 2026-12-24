import SwiftUI

/// A tab showing a file navigator and editor (code, or rendered markdown) rooted at the
/// workspace's worktree or project. Its tree and editor state live in a `FileTabSession`
/// owned by `FileTabStore`, so they survive the view being unmounted when the tab is hidden.
struct FilePaneView: View {
    let rootPath: String
    /// Where the root lives; remote files are read and saved through the machine's daemon.
    var host: any ProjectHost = LocalProjectHost.shared
    let initialPath: String?
    @Bindable var session: FileTabSession
    let onFocus: () -> Void
    /// The file shown changed — the tab records it, so its title and the restored file follow.
    let onPathChange: (String) -> Void

    private var fileTree: FileTreeState { session.fileTree }
    private var editor: EditorState { session.editor }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            HStack(spacing: 0) {
                if session.showTree {
                    FileTreeSidebarView(
                        fileTreeState: fileTree, showFileTree: $session.showTree,
                        onFileSelected: { path, name in editor.openFile(path: path, name: name) }
                    )
                    .frame(width: session.treeWidth)
                    Divider()
                }
                FileEditorContent(
                    editor: editor, showPreview: session.showPreview,
                    onOpenFile: { path in editor.openFile(path: path, name: (path as NSString).lastPathComponent) },
                    save: { try await editor.saveFile() })
            }
        }
        .background(Color(nsColor: Theme.cardBackground))
        .simultaneousGesture(TapGesture().onEnded { onFocus() })
        .onAppear {
            // Returning to a tab finds its session as it was left: only a first appearance
            // (or a new root) loads the tree and opens the tab's file.
            editor.host = host
            if session.loadedRoot != rootPath {
                fileTree.load(worktreePath: rootPath, host: host)
                session.loadedRoot = rootPath
            }
            if editor.currentFile == nil { openInitial() }
        }
        .onChange(of: initialPath) { _, _ in openInitial() }
        .onChange(of: editor.currentFile?.id) { _, path in
            if let path, path != initialPath { onPathChange(path) }
        }
        // Watchers keep running while the tab is hidden; the store stops them when it closes.
    }

    private func openInitial() {
        guard let initialPath, editor.currentFile?.id != initialPath else { return }
        editor.openFile(path: initialPath, name: (initialPath as NSString).lastPathComponent)
    }

    private var header: some View {
        FileEditorStrip(editor: editor, showPreview: $session.showPreview, dragHost: host.identity) {
            Button {
                withAnimation(.easeInOut(duration: 0.2)) { session.showTree.toggle() }
            } label: {
                Image(systemName: "sidebar.left")
            }
            .buttonStyle(.plain)
            .help(session.showTree ? "Hide file tree" : "Show file tree")
        } placeholder: {
            Text((rootPath as NSString).lastPathComponent)
                .font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1)
        }
    }
}
