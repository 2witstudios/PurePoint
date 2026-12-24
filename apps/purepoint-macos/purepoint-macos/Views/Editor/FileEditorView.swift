import SwiftUI

// The app's one text editor for what is open in an `EditorState`: a strip with the file's name, and the
// text under it. File panes and the Agents & skills page are built from it.

/// The strip above the text: the file's name, whether it is saved, and Code or Preview for Markdown.
struct FileEditorStrip<Leading: View, Placeholder: View>: View {
    let editor: EditorState
    @Binding var showPreview: Bool
    /// The host a dragged file is on; nil when the name can't be dragged.
    var dragHost: String?
    /// Says Saved, Unsaved or Read only in words, not only a dot when unsaved.
    var saysState = false
    @ViewBuilder var leading: Leading
    /// Instead of the name, while no file is open.
    @ViewBuilder var placeholder: Placeholder

    var body: some View {
        HStack(spacing: 8) {
            leading
            if let file = editor.currentFile {
                Image(systemName: file.language.icon).foregroundStyle(.secondary).accessibilityHidden(true)
                name(file)
                if file.isDirty, !saysState {
                    Circle().fill(Color.orange).frame(width: 6, height: 6).help("Unsaved changes")
                        .accessibilityLabel("Unsaved changes")
                }
            } else {
                placeholder
            }

            Spacer()

            if saysState, let file = editor.currentFile {
                Text(Self.state(file)).font(.system(size: 12)).foregroundStyle(.secondary)
                    .accessibilityIdentifier("editor-state")
            }
            if editor.currentFile?.language == .markdown {
                Picker("View", selection: $showPreview) {
                    Text("Code").tag(false)
                    Text("Preview").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 130)
            }
        }
        .padding(.horizontal, 10)
        .frame(height: 30)
    }

    @ViewBuilder
    private func name(_ file: EditorTab) -> some View {
        let text = Text(file.name).font(.system(size: 12, weight: .medium)).lineLimit(1).truncationMode(.middle)
        if let dragHost { text.chatFileDrag(path: file.id, host: dragHost) } else { text }
    }

    static func state(_ file: EditorTab) -> String {
        if file.isReadOnly { return "Read only" }
        return file.isDirty ? "Unsaved" : "Saved"
    }
}

/// The open file's text, or its preview, under the editor's notices.
struct FileEditorContent: View {
    let editor: EditorState
    let showPreview: Bool
    /// Beside why the file is read-only: where it can be changed.
    var readOnlyAction: (title: String, perform: () -> Void)?
    /// A link in the preview to another file.
    let onOpenFile: (String) -> Void
    /// The save shortcut.
    let save: () async throws -> Void

    @State private var saveError: String?

    var body: some View {
        VStack(spacing: 0) {
            if let saveError {
                HStack {
                    Text(saveError).font(.caption)
                    Spacer()
                    Button("Dismiss") { self.saveError = nil }
                }
                .padding(.horizontal, 10).padding(.vertical, 4)
                .background(Color.red.opacity(0.2))
            }
            EditorNoticeBanners(editor: editor, readOnlyAction: readOnlyAction) { saveError = $0 }
            if editor.externalChangeAlert != nil {
                HStack {
                    Text("File changed on disk.").font(.caption)
                    Spacer()
                    Button("Reload") { editor.reloadFile() }
                    Button("Keep mine") { editor.dismissExternalChange() }
                }
                .padding(.horizontal, 10).padding(.vertical, 4)
                .background(Color.yellow.opacity(0.2))
            }
            if let file = editor.currentFile {
                if file.isBinary {
                    placeholder("Binary file — can't be shown", icon: "doc.fill")
                } else if file.language == .markdown && showPreview {
                    MarkdownPreviewView(
                        markdown: file.content,
                        baseDirectory: (file.id as NSString).deletingLastPathComponent,
                        isRemote: !editor.host.isLocal,
                        onOpenFile: onOpenFile
                    )
                } else {
                    EditorContentRepresentable(
                        content: file.content,
                        language: file.language,
                        isBinary: false,
                        isEditable: !file.isReadOnly,
                        onContentChanged: { editor.updateContent(content: $0) },
                        onSave: runSave
                    )
                }
            } else {
                placeholder("Select a file", icon: "doc.text")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func runSave() {
        Task {
            do {
                try await save()
                saveError = nil
            } catch {
                saveError = "Save failed: \(error.localizedDescription)"
            }
        }
    }

    private func placeholder(_ text: String, icon: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: icon).font(.system(size: 28)).foregroundStyle(.quaternary)
            Text(text).font(.callout).foregroundStyle(.tertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
