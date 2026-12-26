import SwiftUI

#if os(macOS)
    import AppKit
#else
    import UIKit
#endif

/// The page's list: its title, the New menu, Find, and every section in one scroll.
struct LibraryColumn: View {
    @Bindable var library: LibraryState
    let projectRoots: [String]
    let onNew: (LibraryKind) -> Void
    let onBringInTools: () -> Void

    @Environment(AppState.self) private var appState
    @FocusState private var listFocused: Bool

    #if os(macOS)
        private static let rowHeight: CGFloat = 26
    #else
        private static let rowHeight: CGFloat = 36
    #endif

    var body: some View {
        VStack(spacing: 0) {
            header
            #if os(iOS)
                LibraryMachineBar()
            #endif
            TextField("Find", text: $library.query)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .padding(.horizontal, 12)
                .padding(.bottom, 8)
                .accessibilityLabel("Find")
                .accessibilityIdentifier("library-find")
            list
        }
        .background(Color(nsColor: Theme.sidebarBackground))
        .task(id: library.openSkill) { await library.skills.followFiles(of: library.openSkill) }
        .onChange(of: library.skills.files) { library.filesChanged() }
        .sheet(isPresented: Bindable(library.skills).showingConflicts) {
            SkillConflictsSheet(state: library.skills, projectRoots: projectRoots)
                .presentedControlDefaults()
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Text(LibraryPageView.title).font(.system(size: 15, weight: .semibold)).lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 0)
            Menu("New") {
                ForEach(LibraryKind.allCases) { kind in
                    Button(kind.singular) { onNew(kind) }
                        // Everything but a person's own skill or tool is saved through a project.
                        .disabled(projectRoots.isEmpty && kind != .skills && kind != .tools)
                }
                Divider()
                Button("Bring in tools", action: onBringInTools)
                #if os(macOS)
                    Button("Import skills", action: chooseImportFolder)
                #endif
            }
            .fixedSize()
            .accessibilityIdentifier("library-new")
        }
        .padding(.leading, 18).padding(.trailing, 10)
        .frame(height: LibraryLayout.headerHeight)
    }

    // MARK: - List

    private var list: some View {
        let sections = library.sections
        return ScrollViewReader { proxy in
            List(selection: Binding(get: { library.selection }, set: { if let id = $0 { library.select(id) } })) {
                ForEach(sections) { section in
                    heading(section)
                    content(section)
                }
                if sections.isEmpty {
                    note("Nothing matches “\(library.query.trimmingCharacters(in: .whitespacesAndNewlines))”")
                }
            }
            .listStyle(.sidebar)
            .scrollContentBackground(.hidden)
            .environment(\.defaultMinListRowHeight, Self.rowHeight)
            .focused($listFocused)
            .accessibilityIdentifier("library-list")
            // The keyboard is the page's while it is open, not the terminal's behind it.
            .onAppear {
                listFocused = true
                scroll(to: library.revealing, with: proxy)
            }
            .onChange(of: appState.libraryFocusRequests) { listFocused = true }
            .onChange(of: library.revealing) { _, kind in scroll(to: kind, with: proxy) }
            .onChange(of: library.isLoaded(.presets)) { scroll(to: library.revealing, with: proxy) }
        }
    }

    /// Scrolls to a section asked for by name, once there is something to scroll to.
    private func scroll(to kind: LibraryKind?, with proxy: ScrollViewProxy) {
        guard let kind, library.isLoaded(kind) else { return }
        library.revealing = nil
        // After the rows it was waiting for are laid out.
        DispatchQueue.main.async { proxy.scrollTo(kind, anchor: .top) }
    }

    private func heading(_ section: LibrarySection) -> some View {
        Text(section.kind.title)
            .font(.system(size: 12, weight: .semibold))
            .padding(.top, 8)
            .accessibilityAddTraits(.isHeader)
            .accessibilityIdentifier("library-section-\(section.kind.rawValue)")
            .id(section.kind)
            .modifier(LibraryNote())
    }

    @ViewBuilder
    private func content(_ section: LibrarySection) -> some View {
        if section.kind == .skills, library.query.isEmpty { skillNotices }
        if let error = section.error { failure(error) }
        if !section.isLoaded {
            note("Loading…")
        } else if section.groups.isEmpty, section.error == nil {
            note("None yet")
        }
        ForEach(section.groups) { group in
            if let title = group.title { groupHeading(title, note: group.note) }
            if let error = group.error { failure(error) }
            if group.isFirstRun {
                if section.kind == .tools { firstTool } else { firstRun }
            } else if group.rows.isEmpty, group.error == nil, section.error == nil {
                note("None yet")
            }
            ForEach(group.rows) { row in
                LibraryRowView(row: row, library: library)
            }
        }
    }

    private func failure(_ text: String) -> some View {
        Label(text, systemImage: "exclamationmark.triangle")
            .font(.system(size: 11))
            .foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
            .lineLimit(nil)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .modifier(LibraryNote())
    }

    private func groupHeading(_ title: String, note: String?) -> some View {
        HStack {
            Text(title).accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            if let note { Text(note) }
        }
        .font(.system(size: 11))
        .foregroundStyle(.secondary)
        .lineLimit(1)
        .padding(.top, 4)
        .modifier(LibraryNote())
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.system(size: 11)).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .modifier(LibraryNote())
    }

    // MARK: - Skills

    @ViewBuilder
    private var skillNotices: some View {
        let skills = library.skills
        if !skills.conflicts.isEmpty {
            let count = skills.conflicts.count
            HStack(spacing: 8) {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange).accessibilityHidden(
                    true)
                Text(count == 1 ? "1 skill had different copies" : "\(count) skills had different copies")
                    .font(.system(size: 12))
                Spacer(minLength: 0)
                Button("Choose") { skills.showingConflicts = true }.controlSize(.small)
            }
            .padding(8)
            .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 7))
            .modifier(LibraryNote())
        }
        if let notice = skills.notice {
            dismissible(notice, color: .secondary) { skills.notice = nil }
        }
        // A sheet shows its own error, and a failed load is the section's.
        if let error = skills.error, !skills.loadFailed, !skills.showingConflicts {
            dismissible(error, color: Color(nsColor: Theme.sidebarErrorText)) { skills.error = nil }
        }
    }

    private func dismissible(_ text: String, color: Color, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(text).font(.system(size: 11)).foregroundStyle(color).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            Button(action: dismiss) { Image(systemName: "xmark") }
                .buttonStyle(.borderless).help("Dismiss").accessibilityLabel("Dismiss")
        }
        .modifier(LibraryNote())
    }

    /// The person has no skill of their own yet.
    private var firstRun: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("No skills yet").font(.system(size: 13, weight: .semibold))
            Text(
                "Skills teach agents how you work. Write one once and every agent can use it, whichever harness it runs in."
            )
            .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(nil)
            .fixedSize(horizontal: false, vertical: true)
            suggestion("Write a skill", detail: "Start from a blank SKILL.md") { onNew(.skills) }
            #if os(macOS)
                suggestion(
                    "Bring in existing skills", detail: "From Claude, Codex or OpenCode folders",
                    action: chooseImportFolder)
            #endif
        }
        .padding(.vertical, 4)
        .modifier(LibraryNote())
    }

    /// The person has no tool of their own on any computer.
    private var firstTool: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("No tools yet").font(.system(size: 13, weight: .semibold))
            Text(
                "Add an MCP server or a program once, and every agent on all your computers can use it, whichever harness it runs in."
            )
            .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(nil)
            .fixedSize(horizontal: false, vertical: true)
            suggestion("Add a tool", detail: "A service on the web, or a command here") { onNew(.tools) }
            suggestion("Bring in what you have", detail: "From Claude, Codex or OpenCode", action: onBringInTools)
        }
        .padding(.vertical, 4)
        .modifier(LibraryNote())
    }

    private func suggestion(_ title: String, detail: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.system(size: 12, weight: .medium))
                Text(detail).font(.system(size: 10.5)).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10).padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: Theme.cardBackground), in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).stroke(Color.primary.opacity(0.1)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    #if os(macOS)
        /// A skill's folder, or a folder of skills such as `~/.claude/skills`.
        private func chooseImportFolder() {
            let panel = NSOpenPanel()
            panel.canChooseDirectories = true
            panel.canChooseFiles = false
            panel.allowsMultipleSelection = false
            panel.showsHiddenFiles = true
            panel.directoryURL = FileManager.default.homeDirectoryForCurrentUser
            panel.message = "Choose a skill's folder, or a folder of skills (such as ~/.claude/skills)"
            panel.prompt = "Bring In"
            guard panel.runModal() == .OK, let url = panel.url else { return }
            Task { await library.skills.importSkills(from: url.path, projectRoot: nil, projectRoots: projectRoots) }
        }
    #endif
}

/// A line of the list that isn't an item: the arrow keys pass it by.
private struct LibraryNote: ViewModifier {
    func body(content: Content) -> some View {
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .listRowSeparator(.hidden)
            .selectionDisabled()
    }
}

private struct LibraryRowView: View {
    let row: LibraryRow
    let library: LibraryState

    var body: some View {
        HStack(spacing: 6) {
            Text(row.title).font(.system(size: 13)).lineLimit(1)
                .truncationMode(row.isFile ? .middle : .tail)
                .layoutPriority(1)
            UnsavedMark(id: row.id, library: library)
            Spacer(minLength: 4)
            if row.isInvalid {
                Label("Invalid", systemImage: "exclamationmark.triangle").labelStyle(.titleAndIcon)
                    .font(.system(size: 11))
            }
            if !row.note.isEmpty {
                Text(row.note).font(.system(size: 11)).lineLimit(1)
                    .foregroundStyle(row.needsPerson && library.selection != row.id ? AnyShapeStyle(.orange) : AnyShapeStyle(.secondary))
            }
        }
        .padding(.leading, row.isFile ? 14 : 0)
        .listRowSeparator(.hidden)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .contextMenu { fileActions }
    }

    /// What the file tree offers for a file.
    @ViewBuilder
    private var fileActions: some View {
        if case .skillFile(_, let relative) = row.id, let path = library.skillFile(row.id)?.path {
            #if os(macOS)
                Button("Reveal in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                }
            #endif
            Button("Copy Path") { copy(path) }
            Button("Copy Relative Path") { copy(relative) }
        }
    }

    private func copy(_ text: String) {
        #if os(macOS)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        #else
            UIPasteboard.general.string = text
        #endif
    }
}

/// On its own, so typing redraws one mark and not the list.
private struct UnsavedMark: View {
    let id: LibraryItemID
    let library: LibraryState

    var body: some View {
        if library.hasUnsavedEdits(id) {
            Circle().fill(Color.orange).frame(width: 6, height: 6)
                .help("Unsaved changes")
                .accessibilityLabel("Unsaved changes")
        }
    }
}
