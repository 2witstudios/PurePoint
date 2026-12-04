#if os(macOS)
import AppKit
#endif
import SwiftUI

/// Attached to the workspace's content, rather than the elevated global navigation.
/// A file's body expands in place in the same scroll view as its filename.
struct WorkspaceFilesSidebar: View {
    @Bindable var state: WorkspaceFilesState
    @Environment(AppState.self) private var appState
    @State private var showConversations = false

    private var surfaceColor: Color {
        Color(nsColor: state.mode == .pointGuard ? Theme.chatBackground : Theme.cardBackground)
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                ViewThatFits(in: .horizontal) {
                    modeButtons
                    modeMenu
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                WorkspaceSidebarToggle()
                    .fixedSize()
            }
            .padding(.leading, 10)
            .padding(.trailing, 4)
            .frame(height: PaneTabBar.height)
            #if os(macOS)
                .background(surfaceColor, ignoresSafeAreaEdges: [])
                // Keep the selector above the native scroll view for AppKit hit testing.
                .zIndex(1)
            #endif
            Divider()
            if state.mode == .pointGuard {
                PiPointGuardChatView(
                    model: appState.pointGuardChat, showSidebar: $showConversations, isFocused: false, compact: true)
                    .onReceive(NotificationCenter.default.publisher(for: .toggleChatSidebar)) { _ in
                        showConversations.toggle()
                    }
            } else {
                fileContent
            }
        }
        // Point Guard's composer is raised against the chat surface; on the card color it would vanish.
        .background(surfaceColor)
        .task { await state.observe() }
    }

    private var modeButtons: some View {
        HStack(spacing: 8) {
            ForEach(WorkspaceFilesState.Mode.allCases, id: \.self) { mode in
                Button {
                    selectMode(mode)
                } label: {
                    HStack(spacing: 4) {
                        Text(mode.rawValue)
                        if mode == .changes, !state.files.isEmpty {
                            Text("\(state.files.count)").foregroundStyle(.tertiary)
                        }
                    }
                    .font(.system(size: 11))
                    .foregroundStyle(state.mode == mode ? .primary : .secondary)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(state.mode == mode ? [.isSelected] : [])
            }
        }
        // Measure the whole row, including the count, before choosing the menu.
        .lineLimit(1)
        .fixedSize(horizontal: true, vertical: false)
    }

    private var modeMenu: some View {
        Menu {
            Picker("Workspace mode", selection: Binding(get: { state.mode }, set: { selectMode($0) })) {
                ForEach(WorkspaceFilesState.Mode.allCases, id: \.self) { mode in
                    if mode == .changes, !state.files.isEmpty {
                        Text("Changes (\(state.files.count))").tag(mode)
                    } else {
                        Text(mode.rawValue).tag(mode)
                    }
                }
            }
            .pickerStyle(.inline)
        } label: {
            Image(systemName: "ellipsis.circle")
                .font(.system(size: 11))
                .frame(width: 24, height: 22)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .accessibilityLabel("Workspace mode")
        .accessibilityValue(state.mode.rawValue)
        .help("Workspace mode")
    }

    private func selectMode(_ mode: WorkspaceFilesState.Mode) {
        state.mode = mode
        if mode == .files { state.loadTreeIfNeeded() }
    }

    private var fileContent: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0, pinnedViews: [.sectionHeaders]) {
                    if state.mode == .changes {
                        changes
                    } else {
                        ForEach(state.fileTree.rootNodes, id: \.relativePath) { node in
                            InlineFileTreeRow(node: node, state: state, depth: 0)
                        }
                        if state.fileTree.rootNodes.isEmpty { message("No files") }
                    }
                }
            }
            .onChange(of: state.expandedFiles) { previous, current in
                guard state.mode == .changes else { return }
                if let collapsed = previous.subtracting(current).sorted().first {
                    proxy.scrollTo(collapsed, anchor: .top)
                }
            }
        }
        #if os(macOS)
            // The native viewport can extend into the title bar. Clip to the
            // sidebar's layout bounds below the selector and its divider.
            .clipped()
        #endif
    }

    @ViewBuilder
    private var changes: some View {
        if state.isLoading {
            ProgressView().controlSize(.small).padding(16)
        } else if let error = state.error {
            message(error)
        } else if state.files.isEmpty {
            message("No changes")
        } else {
            ForEach(state.files) { file in
                let expanded = state.expandedFiles.contains(file.filename)
                // Keep the header separate from the potentially very tall native
                // diff view. Pin it while scrolling its body so collapse stays reachable.
                Section {
                    if expanded {
                        diffBody(file)
                            .task { await state.loadDiff(file) }
                    }
                    Divider()
                } header: {
                    Button {
                        state.toggleFile(file)
                    } label: {
                        HStack(spacing: 7) {
                            chevron(expanded)
                            Text((file.filename as NSString).lastPathComponent)
                                .font(.system(size: 11))
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Spacer(minLength: 4)
                            stats(state.diffs[file.filename] ?? file)
                        }
                        .padding(.horizontal, 10)
                        .frame(height: 30)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help(file.filename)
                    .accessibilityLabel("\(file.filename), \(expanded ? "Collapse diff" : "Expand diff")")
                    .background(Color(nsColor: Theme.cardBackground))
                    .id(file.filename)
                }
            }
        }
    }

    @ViewBuilder
    private func diffBody(_ file: FileDiff) -> some View {
        if let error = state.fileErrors[file.filename] {
            message(error)
        } else if let diff = state.diffs[file.filename] {
            if diff.hunks.isEmpty {
                message("No text diff (empty, binary, or metadata-only change).")
            } else {
                InlineCodeView(hunks: diff.hunks, language: EditorLanguage.detect(from: file.filename))
            }
        } else {
            ProgressView().controlSize(.mini).padding(10)
        }
    }

    private func stats(_ file: FileDiff) -> some View {
        HStack(spacing: 5) {
            if file.added > 0 {
                Text("+\(file.added)").foregroundStyle(Color(nsColor: Theme.additionText))
            }
            if file.removed > 0 {
                Text("−\(file.removed)").foregroundStyle(Color(nsColor: Theme.deletionText))
            }
            if file.added == 0 && file.removed == 0 {
                Text(file.statusCode == "??" ? "New" : file.statusCode)
                    .foregroundStyle(.secondary)
            }
        }
        .font(.system(size: 10, design: .monospaced))
    }

    private func message(_ text: String) -> some View {
        Text(text).font(.system(size: 11)).foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, alignment: .leading).padding(12)
    }
}

private func chevron(_ expanded: Bool) -> some View {
    Image(systemName: expanded ? "chevron.down" : "chevron.right")
        .font(.system(size: 8)).foregroundStyle(.tertiary).frame(width: 8)
}

private struct InlineFileTreeRow: View {
    let node: FileTreeNode
    let state: WorkspaceFilesState
    let depth: Int

    private var expanded: Bool {
        node.isDirectory
            ? state.expandedFolders.contains(node.relativePath) : state.expandedPreviews.contains(node.relativePath)
    }

    var body: some View {
        VStack(spacing: 0) {
            Button {
                if node.isDirectory { state.toggleFolder(node) } else { state.togglePreview(node.relativePath) }
            } label: {
                HStack(spacing: 7) {
                    chevron(expanded)
                    if node.isDirectory {
                        Image(systemName: "folder").font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    Text(node.name).font(.system(size: 11)).lineLimit(1).truncationMode(.middle)
                    Spacer(minLength: 0)
                }
                .padding(.leading, CGFloat(10 + depth * 12)).padding(.trailing, 10)
                .frame(height: 26).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .chatFileDrag(path: node.isDirectory ? nil : node.absolutePath, host: state.host.identity)
            .help(node.relativePath)
            .accessibilityLabel("\(node.relativePath), \(expanded ? "Collapse" : "Expand")")
            if expanded {
                if node.isDirectory {
                    ForEach(node.children, id: \.relativePath) { child in
                        AnyView(InlineFileTreeRow(node: child, state: state, depth: depth + 1))
                    }
                } else {
                    InlineFilePreview(path: node.absolutePath, name: node.name, host: state.host)
                }
            }
        }
    }
}

private struct InlineFilePreview: View {
    let path: String
    let name: String
    let host: any ProjectHost
    @State private var hunks: [Hunk]?
    @State private var message: String?

    var body: some View {
        Group {
            if let message {
                Text(message).font(.system(size: 11)).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(12)
            } else if let hunks {
                InlineCodeView(hunks: hunks, language: EditorLanguage.detect(from: name))
            } else {
                ProgressView().controlSize(.mini).padding(10)
            }
        }
        .task(id: WorkspaceFilesState.identity(rootPath: path, host: host)) {
            var lastModified: Date?
            while !Task.isCancelled {
                // A remote check is an SSH round trip: skip it while the app is in the
                // background, like the other remote pollers (the first read always runs).
                #if os(macOS)
                let checkNow = hunks == nil || host.isLocal || NSApplication.shared.isActive
                let modified = checkNow ? await FileIOService.fileModificationDate(at: path, host: host) : lastModified
                #else
                // Paused in the background (the scene-phase hook); checked again on return.
                await AppActivity.shared.untilForeground()
                if Task.isCancelled { return }
                let checkNow = true
                let modified = await FileIOService.fileModificationDate(at: path, host: host)
                #endif
                if checkNow, hunks == nil || modified != lastModified {
                    do {
                        let file = try await FileIOService.readFile(at: path, limit: 1_000_000, host: host)
                        guard !Task.isCancelled else { return }
                        message = file.isBinary ? "Binary file" : file.content.isEmpty ? "Empty file" : nil
                        var lines = file.content.components(separatedBy: "\n")
                        if lines.last == "" { lines.removeLast() }
                        hunks = [
                            Hunk(
                                header: "",
                                lines: lines.enumerated().map {
                                    DiffLine(
                                        type: .context, content: $0.element, oldLineNo: nil, newLineNo: $0.offset + 1)
                                })
                        ]
                        lastModified = modified
                    } catch {
                        guard !Task.isCancelled else { return }
                        message = error.localizedDescription
                    }
                }
                // Remote polling is a daemon round trip over SSH; poll less often, as the
                // changes list does.
                do { try await Task.sleep(for: .seconds(host.isLocal ? 2 : 5)) } catch { return }
            }
        }
    }
}
