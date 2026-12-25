import SwiftUI

// The Triggers control and its panel: list, Add, a preset before it is added, and Edit. One set of
// views for the Mac and iPad popover and the iPhone sheet; the words and rules are
// `AgentChatTriggersModel`'s.

/// A bolt, how many are on, and an amber dot while one is paused.
struct TriggersChipLabel: View {
    let chip: TriggersChip
    var tier: AgentChatHeaderTier = .full

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: "bolt.fill").foregroundStyle(AgentChatTheme.accentText)
            if let text = chip.text(tier: tier) { Text(text).monospacedDigit().lineLimit(1) }
            if chip.needsAttention {
                Circle().fill(AgentChatTheme.warning).frame(width: 7, height: 7)
            }
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(chip.accessibilityLabel)
    }
}

/// Sizes for a pointer and for touch. Touch type follows Dynamic Type.
private struct TriggersPanelMetrics {
    let touch: Bool

    var titleFont: Font { touch ? .title3.weight(.semibold) : .system(size: 15, weight: .semibold) }
    var rowFont: Font { touch ? .body.weight(.medium) : AgentChatTheme.cardTitleFont }
    var bodyFont: Font { touch ? .body : AgentChatTheme.smallFont }
    var noteFont: Font { touch ? .subheadline : AgentChatTheme.captionFont }
    var codeFont: Font { touch ? .body.monospaced() : AgentChatTheme.monoFont }
    var control: CGFloat { touch ? 44 : 30 }
    var option: CGFloat { touch ? 48 : 36 }
}

private struct TriggersPanelMetricsKey: EnvironmentKey {
    static let defaultValue = TriggersPanelMetrics(touch: false)
}

private extension EnvironmentValues {
    var triggersMetrics: TriggersPanelMetrics {
        get { self[TriggersPanelMetricsKey.self] }
        set { self[TriggersPanelMetricsKey.self] = newValue }
    }
}

/// The panel the control opens.
struct AgentChatTriggersPanel: View {
    let triggers: AgentChatTriggers
    var canAct = true
    var listSavedPrompts: (() async -> [ConversationSavedPrompt])?
    /// Opens Settings at the commit checks; nil, for a chat on another computer, shows them here.
    /// Only their own computer switches them.
    var openCommitChecks: (() -> Void)?
    /// Opens the app's own list of presets; nil where the app has none.
    var managePresets: (() -> Void)?
    /// In a sheet with touch sizes, rather than a popover.
    var isSheet = false

    private enum Screen: Equatable {
        case list, add
        case preset(TriggerPreset)
        case edit(TriggerEditor)
        case commitChecks
    }

    @State private var screen = Screen.list
    @State private var prompts: [ConversationSavedPrompt] = []
    @State private var contentHeight: CGFloat = 240

    private static let width: CGFloat = 390
    private static let maxHeight: CGFloat = 560

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AgentChatTheme.space14) {
                if let error = triggers.error { TriggersErrorLine(text: error) }
                content
            }
            .padding(AgentChatTheme.space16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) {
                $0.size.height
            } action: {
                contentHeight = $0
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(width: isSheet ? nil : Self.width, height: isSheet ? nil : min(contentHeight, Self.maxHeight))
        .foregroundStyle(AgentChatTheme.textPrimary)
        .background(AgentChatTheme.raised)
        .environment(\.triggersMetrics, TriggersPanelMetrics(touch: isSheet))
        .task(id: triggers.summary?.revision) { await triggers.load() }
        .task { prompts = await listSavedPrompts?() ?? [] }
        .onDisappear { triggers.clearError() }
    }

    @ViewBuilder
    private var content: some View {
        switch screen {
        case .list:
            TriggersList(
                triggers: triggers, canAct: canAct, add: { show(.add) }, edit: { show(.edit(TriggerEditor($0))) },
                openCommitChecks: openCommitChecks ?? { show(.commitChecks) })
        case .add:
            TriggersAdd(
                presets: triggers.presets, pullRequest: TriggerCatalog.pullRequest(triggers.list?.pullRequest),
                subscribe: TriggerCatalog.canSubscribe(beside: triggers.list?.triggers ?? [])
                    ? { change(.subscribe) } : nil,
                pick: { show(.edit(TriggerEditor(event: $0))) },
                pickPreset: { show(.preset($0)) }, managePresets: managePresets,
                cancel: { show(.list) }
            )
            .task { await triggers.loadPresets() }
        case .preset(let preset):
            TriggersPresetConfirm(
                preset: preset, isChanging: triggers.isChanging, cancel: { show(.add) },
                add: { change(.addPreset(name: preset.name)) })
        case .edit(let editor):
            TriggersEdit(
                editor: Binding(get: { editor }, set: { screen = .edit($0) }), prompts: prompts, canAct: canAct,
                isChanging: triggers.isChanging,
                cancel: { show(editor.isNew ? .add : .list) },
                remove: editor.id.map { id in { change(.remove(id: id)) } },
                save: { draft in change(editor.id.map { .update(id: $0, draft) } ?? .add([draft])) })
        case .commitChecks:
            TriggersHeading(title: "Commit checks") {
                Button("Back") { show(.list) }.buttonStyle(TriggersButtonStyle(role: .secondary))
                    .keyboardShortcut(.cancelAction)
            }
            CommitChecksView(state: triggers.checks, canAct: false)
            Text("Switch them in Settings on that computer.")
                .font(isSheet ? .subheadline : AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
        }
    }

    private func show(_ next: Screen) {
        triggers.clearError()
        screen = next
    }

    /// Back to the list once the daemon took it; a refusal keeps what was entered.
    private func change(_ request: AgentTriggersRequest) {
        Task { if await triggers.change(request) { show(.list) } }
    }
}

// MARK: - List

private struct TriggersList: View {
    let triggers: AgentChatTriggers
    let canAct: Bool
    let add: () -> Void
    let edit: (ChatTrigger) -> Void
    let openCommitChecks: () -> Void
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        TriggersHeading(title: "Triggers", note: triggers.list?.pullRequest.map { "PR #\($0.number)" }) {
            if canAct { Button("Add", action: add).buttonStyle(TriggersButtonStyle(role: .primary)) }
        }
        if let list = triggers.list {
            if list.triggers.isEmpty { empty } else { rows(list.triggers) }
        } else if triggers.error == nil {
            ProgressView().controlSize(.small).frame(maxWidth: .infinity)
        }
        VStack(spacing: AgentChatTheme.space8) {
            TriggersLine()
            HStack {
                Text("Commit checks").foregroundStyle(AgentChatTheme.textSecondary)
                Spacer(minLength: AgentChatTheme.space12)
                Button("Settings", action: openCommitChecks)
                    .buttonStyle(.plain)
                    .foregroundStyle(AgentChatTheme.accentText)
                    .frame(minHeight: metrics.touch ? 44 : nil)
                    .accessibilityLabel("Commit check settings")
            }
            .font(metrics.bodyFont)
        }
    }

    private var empty: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
            Text("No triggers yet").font(metrics.titleFont)
            Text("Wake this chat when checks fail or a review arrives.")
                .font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textSecondary)
        }
        .padding(.vertical, AgentChatTheme.space12)
        .accessibilityElement(children: .combine)
    }

    private func rows(_ triggers: [ChatTrigger]) -> some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            VStack(spacing: 0) {
                ForEach(triggers) { trigger in
                    TriggersLine()
                    row(trigger, TriggerRow(trigger, nowMs: Int64(context.date.timeIntervalSince1970 * 1000)))
                }
            }
        }
    }

    private func row(_ trigger: ChatTrigger, _ row: TriggerRow) -> some View {
        HStack(spacing: AgentChatTheme.space12) {
            Button {
                edit(trigger)
            } label: {
                VStack(alignment: .leading, spacing: 1) {
                    Text(row.title).font(metrics.rowFont.weight(.semibold))
                        .foregroundStyle(row.isOn ? AgentChatTheme.textPrimary : AgentChatTheme.textSecondary)
                    if let status = row.status {
                        Text(status).font(metrics.noteFont)
                            .foregroundStyle(row.isPaused ? AgentChatTheme.warning : AgentChatTheme.textTertiary)
                            .lineLimit(row.isPaused ? nil : 2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, minHeight: metrics.touch ? 44 : nil, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
            .accessibilityHint("Opens the trigger")
            if row.isPaused {
                Button("Resume") { set(row, .resume) }
                    .buttonStyle(TriggersButtonStyle(role: .secondary))
                    .accessibilityLabel("Resume \(row.title)")
                    .disabled(!canAct || self.triggers.isChanging)
            } else {
                Toggle(row.title, isOn: Binding(get: { row.isOn }, set: { set(row, $0 ? .on : .off) }))
                    .toggleStyle(.switch).labelsHidden().tint(AgentChatTheme.accent)
                    .controlSize(metrics.touch ? .regular : .small)
                    .disabled(!canAct || self.triggers.isChanging)
            }
        }
        .padding(.vertical, metrics.touch ? AgentChatTheme.space8 : 9)
    }

    private func set(_ row: TriggerRow, _ state: AgentTriggersRequest.State) {
        Task { await triggers.change(.set(id: row.id, state)) }
    }
}

// MARK: - Add

private struct TriggersAdd: View {
    let presets: [TriggerPreset]
    let pullRequest: TriggerCatalog.Group
    /// Follows the pull request events people want most; nil once the chat does.
    let subscribe: (() -> Void)?
    let pick: (TriggerEvent) -> Void
    let pickPreset: (TriggerPreset) -> Void
    let managePresets: (() -> Void)?
    let cancel: () -> Void
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        TriggersHeading(title: "Wake this chat when…") {
            Button("Cancel", action: cancel).buttonStyle(TriggersButtonStyle(role: .secondary))
                .keyboardShortcut(.cancelAction)
        }
        TriggersGroup(title: TriggerCatalog.chat.title) { events(TriggerCatalog.chat) }
        TriggersGroup(title: pullRequest.title) {
            if let subscribe { TriggersOption(title: "Subscribe to PR events", isLast: false, action: subscribe) }
            events(pullRequest)
        }
        if !presets.isEmpty || managePresets != nil {
            TriggersGroup(title: "Presets") {
                ForEach(presets) { preset in
                    TriggersOption(
                        title: preset.name, hint: preset.error, isLast: preset == presets.last && managePresets == nil
                    ) {
                        pickPreset(preset)
                    }
                    .disabled(preset.error != nil)
                }
                if let managePresets { TriggersOption(title: "Manage presets", isLast: true, action: managePresets) }
            }
        }
    }

    private func events(_ group: TriggerCatalog.Group) -> some View {
        ForEach(group.events, id: \.self) { event in
            TriggersOption(title: event.title, isLast: event == group.events.last) { pick(event) }
        }
    }
}

/// What a preset adds, its commands in full, before it is added.
private struct TriggersPresetConfirm: View {
    let preset: TriggerPreset
    let isChanging: Bool
    let cancel: () -> Void
    let add: () -> Void
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        TriggersHeading(title: preset.name) {}
        if !preset.description.isEmpty {
            Text(preset.description).font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textSecondary)
        }
        TriggerPresetLines(triggers: preset.triggers, touch: metrics.touch)
        HStack(spacing: AgentChatTheme.space8) {
            Spacer(minLength: 0)
            Button("Cancel", action: cancel).buttonStyle(TriggersButtonStyle(role: .secondary))
                .keyboardShortcut(.cancelAction)
            Button("Add", action: add).buttonStyle(TriggersButtonStyle(role: .primary))
                .keyboardShortcut(.defaultAction).disabled(isChanging)
        }
    }
}

/// A preset's triggers in order. Settings shows them too.
struct TriggerPresetLines: View {
    let triggers: [TriggerDraft]
    var touch = false

    var body: some View {
        let metrics = TriggersPanelMetrics(touch: touch)
        VStack(alignment: .leading, spacing: AgentChatTheme.space10) {
            ForEach(Array(triggers.map(TriggerPresetLine.init).enumerated()), id: \.offset) { _, line in
                VStack(alignment: .leading, spacing: 2) {
                    Text(line.title).font(metrics.rowFont)
                    if let command = line.command {
                        Text(command).font(metrics.codeFont).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Text(line.detail).font(metrics.noteFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .combine)
            }
        }
    }
}

// MARK: - Edit

private struct TriggersEdit: View {
    @Binding var editor: TriggerEditor
    let prompts: [ConversationSavedPrompt]
    let canAct: Bool
    let isChanging: Bool
    let cancel: () -> Void
    let remove: (() -> Void)?
    let save: (TriggerDraft) -> Void
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("When").font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textTertiary)
            Text(editor.event.title).font(metrics.titleFont).accessibilityAddTraits(.isHeader)
        }
        TriggerEditorFields(editor: $editor, prompts: prompts, touch: metrics.touch)
            .disabled(!canAct)
        HStack(spacing: AgentChatTheme.space8) {
            if canAct, let remove {
                Button("Remove", role: .destructive, action: remove)
                    .buttonStyle(.plain).font(metrics.bodyFont.weight(.medium))
                    .foregroundStyle(AgentChatTheme.error)
                    .frame(minHeight: metrics.control)
                    .disabled(isChanging)
            }
            Spacer(minLength: 0)
            Button(canAct ? "Cancel" : "Back", action: cancel).buttonStyle(TriggersButtonStyle(role: .secondary))
                .keyboardShortcut(.cancelAction)
            if canAct {
                let draft = editor.draft(prompts: prompts)
                Button(editor.isNew ? "Add trigger" : "Save") { if let draft { save(draft) } }
                    .buttonStyle(TriggersButtonStyle(role: .primary))
                    .keyboardShortcut(.defaultAction)
                    .disabled(draft == nil || isChanging)
            }
        }
    }
}

/// The fields of one trigger: what it does and how often. A preset in Settings uses them too.
struct TriggerEditorFields: View {
    @Binding var editor: TriggerEditor
    let prompts: [ConversationSavedPrompt]
    var touch = false

    private var metrics: TriggersPanelMetrics { TriggersPanelMetrics(touch: touch) }

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space14) {
            Picker("Action", selection: Binding(get: { editor.kind }, set: { editor.choose($0) })) {
                Text("Send a message").tag(TriggerEditor.Kind.send)
                Text("Run a check").tag(TriggerEditor.Kind.run)
            }
            .pickerStyle(.segmented).labelsHidden()
            switch editor.kind {
            case .send:
                field("Prompt") { sourcePicker("Prompt", typed: "Write a message") }
                if editor.source == .typed {
                    field("Message") {
                        TextField("Message", text: $editor.text, axis: .vertical)
                            .lineLimit(3...8).modifier(TriggersFieldBox(font: metrics.bodyFont))
                        if editor.event != .turnFinished { note("Details and links are added.") }
                    }
                }
            case .run:
                field("Command") {
                    TextField("Command", text: $editor.command, axis: .vertical)
                        .lineLimit(1...4).autocorrectionDisabled()
                        #if os(iOS)
                            .textInputAutocapitalization(.never)
                        #endif
                        .modifier(TriggersFieldBox(font: metrics.codeFont))
                }
                field("If it fails, send") { sourcePicker("If it fails, send", typed: "The output") }
            }
            if case .copied = editor.source, let text = editor.copiedText {
                Text(text).font(metrics.noteFont).foregroundStyle(AgentChatTheme.textSecondary)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
            ForEach(editor.variableNames(in: prompts), id: \.self) { name in
                field(name) {
                    TextField(
                        name,
                        text: Binding(
                            get: { editor.variables[name] ?? "" }, set: { editor.variables[name] = $0 }),
                        axis: .vertical
                    )
                    .lineLimit(1...4).modifier(TriggersFieldBox(font: metrics.bodyFont))
                }
            }
            howOften
            if editor.repeat.defaultLimit != nil { limit }
        }
    }

    private var howOften: some View {
        TriggersGroup(title: "How often", isQuiet: true) {
            ForEach(editor.repeats, id: \.self) { choice in
                let selected = editor.repeat == choice
                TriggersOption(
                    title: choice.title, hint: choice.defaultLimit == nil ? nil : "After each turn",
                    isSelected: selected, isLast: choice == editor.repeats.last
                ) { editor.choose(choice) }
            }
        }
        .environment(\.triggersMetrics, metrics)
    }

    private var limit: some View {
        Stepper(
            value: Binding(get: { editor.limit }, set: { editor.setLimit($0) }), in: TriggerEditor.limits
        ) {
            HStack {
                Text("Give up after")
                Spacer(minLength: AgentChatTheme.space12)
                Text(TriggerWords.rounds(editor.limit)).monospacedDigit()
            }
            .font(metrics.bodyFont)
        }
        .accessibilityValue(TriggerWords.rounds(editor.limit))
    }

    private func sourcePicker(_ label: String, typed: String) -> some View {
        Picker(label, selection: Binding(get: { editor.source }, set: { editor.choose($0) })) {
            Text(typed).tag(TriggerEditor.Source.typed)
            if case .copied(let name) = editor.source {
                Text(name ?? "Its own message").tag(editor.source)
            }
            if case .prompt(let name) = editor.source, !prompts.contains(where: { $0.name == name }) {
                Text(name).tag(editor.source)
            }
            ForEach(prompts) { Text($0.name).tag(TriggerEditor.Source.prompt($0.name)) }
        }
        .pickerStyle(.menu).labelsHidden()
        .frame(maxWidth: .infinity, minHeight: metrics.control, alignment: .leading)
    }

    private func field(_ label: String, @ViewBuilder _ content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space6) {
            Text(label).font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textSecondary).accessibilityHidden(true)
            content()
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(metrics.noteFont).foregroundStyle(AgentChatTheme.textTertiary)
    }
}

// MARK: - Offer

/// Above the composer once a chat opens a pull request: follow its events, or don't ask again.
struct PullRequestOfferBar: View {
    let triggers: AgentChatTriggers
    let pullRequest: PullRequestLink
    /// Touch sizes, for the iPhone and a compact iPad.
    var touch = false
    /// The offer went away with the keyboard focus in it.
    var onLeaveFocused: () -> Void = {}
    @FocusState private var focused: Bool

    private var metrics: TriggersPanelMetrics { TriggersPanelMetrics(touch: touch) }

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
            ViewThatFits(in: .horizontal) {
                row("PR #\(pullRequest.number) opened")
                row("PR #\(pullRequest.number)")
                VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
                    HStack {
                        title("PR #\(pullRequest.number) opened")
                        Spacer(minLength: 0)
                        dismiss
                    }
                    subscribe
                }
            }
            if let error = triggers.error { TriggersErrorLine(text: error) }
        }
        // Not disabled while a change is in flight: that can take the focus, and `change` ignores a second press.
        .focused($focused)
        .onDisappear { if focused, triggers.offer == nil { onLeaveFocused() } }
        .padding(.leading, 14).padding([.vertical, .trailing], AgentChatTheme.space6)
        .background(AgentChatTheme.raised, in: RoundedRectangle(cornerRadius: 12))
        .outline(AgentChatTheme.borderStrong, in: RoundedRectangle(cornerRadius: 12))
        .environment(\.triggersMetrics, metrics)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pull-request-offer")
    }

    private func row(_ text: String) -> some View {
        HStack(spacing: AgentChatTheme.space8) {
            title(text)
            Spacer(minLength: 0)
            subscribe
            dismiss
        }
    }

    private func title(_ text: String) -> some View {
        Text(text).font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textPrimary).lineLimit(1)
            .accessibilityLabel("Pull request \(pullRequest.number) opened")
    }

    private var subscribe: some View {
        Button("Subscribe to PR events") { Task { await triggers.change(.subscribe) } }
            .buttonStyle(TriggersButtonStyle(role: .primary)).fixedSize()
    }

    private var dismiss: some View {
        Button {
            Task { await triggers.change(.dismissOffer) }
        } label: {
            Image(systemName: "xmark").font(metrics.noteFont.weight(.semibold))
                .foregroundStyle(AgentChatTheme.textSecondary)
                .frame(width: metrics.control, height: metrics.control).contentShape(Rectangle())
        }
        .buttonStyle(.plain).accessibilityLabel("Dismiss")
    }
}

// MARK: - Commit checks

/// One project's commit checks with their switches, and why they don't run when they can't.
struct CommitChecksView: View {
    let state: CommitChecksState
    var canAct = true
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space12) {
            if let error = state.error { TriggersErrorLine(text: error) }
            if let checks = state.checks {
                if let problem = checks.problem {
                    Text(problem).font(metrics.noteFont).foregroundStyle(AgentChatTheme.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if checks.checks.isEmpty {
                    Text("None. Add them to .pu/config.yaml.")
                        .font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textTertiary)
                }
                ForEach(CommitChecks.Phase.allCases, id: \.self) { phase in
                    let listed = checks.checks(phase)
                    if !listed.isEmpty {
                        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
                            Text(phase.title).font(metrics.noteFont.weight(.semibold))
                                .foregroundStyle(AgentChatTheme.textTertiary).accessibilityAddTraits(.isHeader)
                            ForEach(Array(listed.enumerated()), id: \.offset) { row($1) }
                        }
                    }
                }
            } else if state.error == nil {
                ProgressView().controlSize(.small)
            }
        }
        .task { await state.load() }
    }

    private func row(_ check: CommitChecks.Check) -> some View {
        HStack(spacing: AgentChatTheme.space12) {
            VStack(alignment: .leading, spacing: 1) {
                if !check.command.isEmpty {
                    Text(check.command).font(metrics.codeFont).fixedSize(horizontal: false, vertical: true)
                }
                if let error = check.error {
                    Text(error).font(metrics.noteFont).foregroundStyle(AgentChatTheme.error)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    Text("Up to \(check.limit)").font(metrics.noteFont).foregroundStyle(AgentChatTheme.textTertiary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .combine)
            if !check.command.isEmpty {
                Toggle(
                    check.command,
                    isOn: Binding(
                        get: { check.enabled }, set: { on in Task { await state.set(check, enabled: on) } })
                )
                .toggleStyle(.switch).labelsHidden().tint(AgentChatTheme.accent)
                .controlSize(metrics.touch ? .regular : .small)
                .disabled(!canAct || !check.canSwitch || state.isChanging)
            }
        }
    }
}

// MARK: - Parts

private struct TriggersHeading<Actions: View>: View {
    let title: String
    var note: String? = nil
    @ViewBuilder var actions: Actions
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        HStack(spacing: AgentChatTheme.space8) {
            HStack(alignment: .firstTextBaseline, spacing: AgentChatTheme.space6) {
                Text(title).font(metrics.titleFont)
                if let note { Text(note).font(metrics.bodyFont).foregroundStyle(AgentChatTheme.textTertiary) }
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            Spacer(minLength: AgentChatTheme.space12)
            actions
        }
    }
}

private struct TriggersGroup<Options: View>: View {
    let title: String
    /// A field's label rather than a section heading.
    var isQuiet = false
    @ViewBuilder var options: Options
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        VStack(alignment: .leading, spacing: isQuiet ? AgentChatTheme.space6 : AgentChatTheme.space4) {
            Text(title)
                .font(isQuiet ? metrics.bodyFont : metrics.noteFont.weight(.semibold))
                .foregroundStyle(isQuiet ? AgentChatTheme.textSecondary : AgentChatTheme.textTertiary)
                .accessibilityAddTraits(.isHeader)
            VStack(spacing: 0) { options }
                .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
    }
}

private struct TriggersOption: View {
    let title: String
    var hint: String? = nil
    /// A choice's ring; nil for a row that opens something.
    var isSelected: Bool? = nil
    let isLast: Bool
    let action: () -> Void
    @Environment(\.triggersMetrics) private var metrics
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Button(action: action) {
            HStack(spacing: AgentChatTheme.space10) {
                if let isSelected {
                    Circle()
                        .strokeBorder(
                            isSelected ? AgentChatTheme.accent : AgentChatTheme.textMuted,
                            lineWidth: isSelected ? 5 : 1.5
                        )
                        .frame(width: 16, height: 16)
                }
                Text(title).font(metrics.rowFont)
                    .foregroundStyle(isEnabled ? AgentChatTheme.textPrimary : AgentChatTheme.textTertiary)
                Spacer(minLength: AgentChatTheme.space12)
                if let hint {
                    Text(hint).font(metrics.noteFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .multilineTextAlignment(.trailing)
                }
            }
            .padding(.horizontal, AgentChatTheme.space12).padding(.vertical, 7)
            .frame(minHeight: metrics.option)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .overlay(alignment: .bottom) { if !isLast { TriggersLine() } }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected == true ? .isSelected : [])
    }
}

private struct TriggersLine: View {
    var body: some View {
        Rectangle().fill(AgentChatTheme.borderStrong).frame(height: 1).accessibilityHidden(true)
    }
}

private struct TriggersErrorLine: View {
    let text: String
    @Environment(\.triggersMetrics) private var metrics

    var body: some View {
        Label(text, systemImage: "exclamationmark.triangle")
            .font(metrics.noteFont).foregroundStyle(AgentChatTheme.error)
            .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
    }
}

private struct TriggersFieldBox: ViewModifier {
    let font: Font

    func body(content: Content) -> some View {
        content
            .textFieldStyle(.plain).font(font)
            .padding(.horizontal, AgentChatTheme.space12).padding(.vertical, AgentChatTheme.space8)
            .background(AgentChatTheme.background, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .outline(AgentChatTheme.borderButton, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
    }
}

/// `AgentChatButtonStyle` at the panel's size and type.
private struct TriggersButtonStyle: ButtonStyle {
    let role: AgentChatApproval.Role
    @Environment(\.triggersMetrics) private var metrics

    func makeBody(configuration: Configuration) -> some View {
        AgentChatButtonStyle(
            role: role, height: metrics.control, font: metrics.touch ? .body : AgentChatControlsStyle.buttonFont
        )
        .makeBody(configuration: configuration)
    }
}
