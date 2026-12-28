import SwiftUI

// One of the person's own tools: what it needs from them, what it runs, and what agents get from it:
// its tools, and the guide the person writes.

extension LibraryDetail {
    /// What the strip under a tool's fields shows.
    enum ToolPart { case offers, guide }

    func toolContent(_ draft: DefinitionSession, tool: ListedTool) -> some View {
        let isAway = !tool.place.isReachable
        return VStack(spacing: 0) {
            header(tool.info.tool.name, reach: tool.reach) { _ in
                Toggle(
                    "On",
                    isOn: Binding(
                        get: { !tool.info.tool.off },
                        set: { on in
                            attempt("turn \(tool.info.tool.name) \(on ? "on" : "off")") {
                                try await library.tools.turn(tool, on: on)
                            }
                        })
                )
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(isAway)
                if draft.isDirty { saveButton(enabled: draft.canSave && !isAway) { save(draft) } }
                Button("Remove") { deleting = draft.id }
                    .buttonStyle(SettingsButtonStyle(kind: .destructive))
                    .disabled(isAway)
            }
            failureBanner(failure ?? draft.error) {
                failure = nil; draft.error = nil
            }
            trouble(tool)
            LibraryToolScroll {
                LibraryToolFields(
                    draft: Binding(
                        get: { if case .tool(let now) = draft.item { now } else { .init(tool.info.tool, on: nil) } },
                        set: { draft.item = .tool($0) }),
                    tool: tool, library: library)
                origin(tool)
            }
            SettingsLine()
            if toolPart == .offers {
                offers(tool, draft: draft)
            } else {
                ownText(draft, leading: AnyView(partPicker(tool))).frame(minHeight: 180)
            }
        }
    }

    private func attempt(_ what: String, _ work: @escaping () async throws -> Void) {
        failure = nil
        Task {
            do { try await work() } catch is CancellationError {} catch {
                failure = "Could not \(what): \(error.localizedDescription)"
            }
        }
    }

    // MARK: - What it waits for

    /// What stops agents from using it, and the one thing to do about it.
    @ViewBuilder
    private func trouble(_ tool: ListedTool) -> some View {
        let name = tool.info.tool.name
        if !tool.place.isReachable {
            troubleBar("\(tool.place.name) can’t be reached now. This is what it had.") {}
        } else if library.tools.signingIn.contains(tool.id) {
            troubleBar("Waiting for you to sign in, in your browser.") {
                Button("Cancel") { library.tools.cancelSignIn(tool) }.buttonStyle(SettingsButtonStyle())
            }
        } else if let trouble = tool.trouble {
            troubleBar(trouble.text) {
                switch trouble.fix {
                case .signIn:
                    Button("Sign in") {
                        attempt("sign in to \(name)") { try await library.tools.signIn(tool) }
                    }
                    .buttonStyle(SettingsButtonStyle(kind: .primary))
                case .retry:
                    Button("Try again") {
                        attempt("start \(name)") { try await library.tools.tryAgain(tool) }
                    }
                    .buttonStyle(SettingsButtonStyle())
                case .value: EmptyView()
                }
            }
        }
    }

    private func troubleBar(_ text: String, @ViewBuilder fix: () -> some View) -> some View {
        HStack(spacing: 12) {
            Text(text).font(.system(size: 12.5)).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            fix()
        }
        .padding(.horizontal, 20).padding(.vertical, 8)
        .frame(minHeight: 44)
        // As tall as its text: else the page takes 44 for enough, and its top is cut.
        .fixedSize(horizontal: false, vertical: true)
        .background(Color.orange.opacity(0.12))
        .overlay(alignment: .bottom) { SettingsLine() }
    }

    private func origin(_ tool: ListedTool) -> some View {
        HStack(spacing: 5) {
            if let signedIn = tool.signedIn {
                Text(signedIn)
                Button("Sign out") {
                    attempt("sign out of \(tool.info.tool.name)") { try await library.tools.signOut(tool) }
                }
                .buttonStyle(.borderless)
                Text("·").accessibilityHidden(true)
            }
            Text(tool.origin)
            Spacer(minLength: 0)
        }
        .font(.system(size: 12))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 20).padding(.bottom, 16)
    }

    // MARK: - What agents get

    private func partPicker(_ tool: ListedTool) -> some View {
        Picker("What agents get", selection: $toolPart) {
            Text(tool.info.offers.map { "Tools \($0.count)" } ?? "Tools").tag(ToolPart.offers)
            Text("Guide").tag(ToolPart.guide)
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .fixedSize()
        .accessibilityLabel("What agents get")
    }

    private func offers(_ tool: ListedTool, draft: DefinitionSession) -> some View {
        VStack(spacing: 0) {
            // The guide's editor says so itself, while it is shown.
            if draft.editor?.saveConflict == true { conflict(draft) }
            HStack(spacing: 8) {
                partPicker(tool)
                Spacer()
                if tool.info.state == .starting || tool.info.state == .running {
                    Text(tool.info.state == .running ? "Running" : "Starting…").foregroundStyle(.secondary)
                }
                Button("Check again") {
                    attempt("check \(tool.info.tool.name)") { try await library.tools.tryAgain(tool) }
                }
                .buttonStyle(.borderless)
                .disabled(!tool.place.isReachable || tool.info.state == .off || tool.info.state == .starting)
            }
            .font(.system(size: 12))
            .padding(.horizontal, 10)
            .frame(height: 30)
            SettingsLine()
            if let text = tool.noOffers {
                Text(text).font(.system(size: 12.5)).foregroundStyle(.secondary).padding(20)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(tool.info.offers ?? [], id: \.name) { offered in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(offered.name).font(.system(size: 12, weight: .medium, design: .monospaced))
                                if !offered.about.isEmpty {
                                    Text(offered.about).font(.system(size: 12)).foregroundStyle(.secondary)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                            }
                            .accessibilityElement(children: .combine)
                        }
                    }
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(20)
                }
            }
        }
        .frame(minHeight: 180)
        .background(Color(nsColor: Theme.cardBackground))
    }
}

/// As tall as what it holds, and scrolls once what is under it has no more height to give.
private struct LibraryToolScroll<Content: View>: View {
    @ViewBuilder var content: Content
    @State private var height: CGFloat = 0

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) { content }
                .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: height)
        .layoutPriority(1)
    }
}

struct LibraryToolFields: View {
    @Binding var draft: ToolDraft
    let tool: ListedTool
    let library: LibraryState
    @State private var fetching: Fetching?

    private struct Fetching: Identifiable { let id: String }

    private var info: OwnToolInfo { tool.info }
    private var placeName: String { tool.place.name }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            runs
            VStack(alignment: .leading, spacing: 8) {
                Toggle("Each chat gets its own copy", isOn: $draft.perChat)
                Toggle("It uses apps or files on \(placeName)", isOn: $draft.bound)
            }
            secrets
        }
        .font(.system(size: 13))
        .padding(20)
        .sheet(item: $fetching) { sheet($0.id) }
    }

    private func sheet(_ secret: String) -> some View {
        let then = draft
        return FetchSecretSheet(library: library, tool: tool, secret: secret) { draft.forgetTyped(secret, in: then) }
    }

    @ViewBuilder
    private var runs: some View {
        HStack(alignment: .top, spacing: 20) {
            LibraryField(name: "Kind") {
                Picker("Kind", selection: $draft.kind) { ForEach(ToolKind.allCases) { Text($0.title).tag($0) } }
            }
            LibraryField(name: "Stop a call after") {
                Picker("Stop a call after", selection: $draft.timeLimit) {
                    ForEach(Set(ToolDraft.timeLimits + [draft.timeLimit]).sorted(), id: \.self) {
                        Text(ToolDraft.title(ofLimit: $0)).tag($0)
                    }
                }
            }
        }
        if draft.kind == .web {
            LibraryField(name: "Address") { code("Address", $draft.url, prompt: "https://mcp.linear.app/mcp") }
        } else {
            LibraryField(name: "Command") { code("Command", $draft.command, prompt: "npx") }
            LibraryField(name: "Arguments, one on each line") {
                code("Arguments, one on each line", $draft.args, axis: .vertical).lineLimit(1...8)
            }
        }
        if draft.kind == .server {
            LibraryField(name: "Folder it starts in") {
                code("Folder it starts in", $draft.folder, prompt: "Your home folder")
            }
        }
    }

    private func code(_ name: String, _ text: Binding<String>, prompt: String = "", axis: Axis = .horizontal)
        -> some View
    {
        TextField(name, text: text, prompt: Text(prompt), axis: axis).modifier(CodeText())
    }

    // MARK: - Secrets

    /// The names of its secrets. A value goes to its computer, and never comes back.
    private var secrets: some View {
        let what = draft.kind == .web ? "header" : "variable"
        let parts = draft.referencedSecrets
        return VStack(alignment: .leading, spacing: 8) {
            if !draft.named.isEmpty || !parts.isEmpty {
                Text("Values stay on \(placeName) and are never shown again.")
                    .font(.system(size: 12)).foregroundStyle(.secondary)
            }
            // Also before the person signs in: where that is kept.
            if let about = info.aboutKeys, !draft.named.isEmpty || !parts.isEmpty || info.signIn != nil {
                Text(about).font(.system(size: 12)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !draft.named.isEmpty || !parts.isEmpty {
                if info.isChangeable {
                    Text("Agents can change what this runs, so they can get at this key.")
                        .font(.system(size: 12)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            ForEach($draft.named) { $row in
                HStack(spacing: 8) {
                    TextField(
                        "Name of the \(what)",
                        text: $row.name,
                        prompt: Text(draft.kind == .web ? "Authorization" : "API_KEY")
                    )
                    .modifier(CodeText())
                    .frame(maxWidth: 200)
                    value(row.name, $row.value)
                    Button("Remove") { [id = row.id] in draft.named.removeAll { $0.id == id } }
                        .buttonStyle(.borderless)
                        .accessibilityLabel("Remove \(row.name.isEmpty ? "the \(what)" : row.name)")
                }
            }
            ForEach(parts, id: \.self) { name in
                HStack(spacing: 8) {
                    Text(name).font(.system(size: 12, design: .monospaced)).lineLimit(1).help(name)
                        .frame(maxWidth: 200, alignment: .leading)
                    value(name, Binding(get: { draft.values[name] ?? "" }, set: { draft.values[name] = $0.isEmpty ? nil : $0 }))
                }
            }
            Button("Add a \(what)") { draft.addName() }.buttonStyle(.borderless)
        }
        .font(.system(size: 12))
        .labelsHidden()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Secrets")
    }

    @ViewBuilder
    private func value(_ name: String, _ typed: Binding<String>) -> some View {
        let name = name.trimmingCharacters(in: .whitespaces)
        let from = info.fetched[name]
        let hint = draft.hint(name, in: info)
        SecureField("Value of \(name)", text: typed, prompt: Text(hint.text))
            .textFieldStyle(.roundedBorder)
            // Never the person's own password.
            .textContentType(.oneTimeCode)
            .disabled(name.isEmpty)
            .help(hint.help)
            .accessibilityHint(hint.help)
        if draft.canFetch(name, in: info) {
            Button(from == nil ? "Use a command…" : "Change…") { fetching = Fetching(id: name) }
                .buttonStyle(.borderless)
                .accessibilityLabel(from == nil ? "Fetch \(name) with a command" : "Change the command for \(name)")
        }
    }
}

/// A field for what a computer reads: as typed, in its own letters.
private struct CodeText: ViewModifier {
    func body(content: Content) -> some View {
        content
            .textFieldStyle(.roundedBorder)
            .font(.system(size: 12, design: .monospaced))
            .autocorrectionDisabled()
            #if os(iOS)
                .textInputAutocapitalization(.never)
            #endif
    }
}
