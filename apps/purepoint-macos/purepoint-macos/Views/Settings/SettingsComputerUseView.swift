#if os(macOS)
import SwiftUI
import UniformTypeIdentifiers

/// Settings › Computer use (HAND-5.7): how much agents may do with the apps on this computer, and the
/// person's own rules.
struct SettingsComputerUseView: View {
    @Environment(AppState.self) private var appState
    /// Full waits for a yes of its own.
    @State private var confirmsFull = false
    @State private var addsRule = false
    /// The daemon was there before this app, which so can't introduce it to the thirdhand there is.
    @State private var isAttached = false
    @State private var confirmsRestart = false
    @State private var restartFailure: String?

    var body: some View {
        let state = appState.computerUseState
        VStack(alignment: .leading, spacing: 16) {
            if let failure = AgentChatAppProof.shared.failure { unproven(failure) }
            if let failure = state.failure {
                SettingsNotice(
                    title: failure.isChange ? "That wasn’t saved" : "Couldn’t read this setting", text: failure.message
                ) {
                    Button("Try again") { Task { await state.retry() } }
                        .buttonStyle(SettingsButtonStyle()).padding(.top, 4)
                }
                .accessibilityIdentifier("computer-use-failure")
            }
            // An older thirdhand asks on the screen whoever started the service.
            if isAttached, let current = state.current, current.trust != .off, current.unheld == nil { attached }
            WhoseAgentsCard(state: appState.whoseAgentsState)
            if let current = state.current {
                if let tool = current.unheld { unheld(tool, state) }
                levels(current, state)
                NeverAskCard(
                    isOn: current.neverAsk, since: current.neverAskSince, computer: "this Mac", isChanging: state.isChanging
                ) {
                    await state.neverAsk($0)
                }
                ConfirmMembersCard()
                rules(current, state)
                if current.unheld == nil { ComputerRolesCard(state: state.roles, trust: current.trust) }
            } else if state.failure == nil {
                ProgressView().controlSize(.small).accessibilityLabel("Loading")
            }
        }
        .task(id: ObjectIdentifier(state)) { await state.follow() }
        .task(id: state.current == nil) { await lookWhoStartedIt() }
        .sheet(isPresented: $confirmsRestart) { ConfirmRestartSheet { await restart() } }
        .task { await appState.refreshMeshRoster() }
        .task { await appState.whoseAgentsState.follow() }
        .sheet(isPresented: $confirmsFull) { ConfirmFullSheet(title: "Let agents use your apps without asking?") { await state.choose(.full) } }
        .sheet(isPresented: $addsRule) { AddComputerRuleSheet { await state.add($0) } }
    }

    /// What is chosen here isn't taken, and neither are the answers in a chat.
    private func unproven(_ failure: String) -> some View {
        SettingsNotice(
            title: "This Mac can’t tell that it’s PurePoint that asks",
            text: "What you choose here isn’t taken, and neither are your answers to agents: \(failure). "
                + "Answer on your paired phone, or quit PurePoint and open it again."
        ) {
            Button("Try again") { Task { await AgentChatAppProof.shared.tryAgain() } }
                .buttonStyle(SettingsButtonStyle()).padding(.top, 4)
                .disabled(AgentChatAppProof.shared.isChecking)
        }
        .accessibilityIdentifier("app-proof-failure")
    }

    /// thirdhand puts its questions into chats only for a daemon that this app started.
    private var attached: some View {
        SettingsNotice(
            title: "thirdhand asks on this Mac’s screen, not in the chat",
            text: "PurePoint’s service was running before PurePoint opened, so thirdhand can’t tell that it’s PurePoint’s. "
                + "Restart it, and you can answer from any of your devices."
                + (restartFailure.map { "\nThat didn’t work: \($0)" } ?? ""),
            tone: .warn
        ) {
            Button("Restart PurePoint’s service…") { confirmsRestart = true }
                .buttonStyle(SettingsButtonStyle()).padding(.top, 4)
                .accessibilityIdentifier("restart-service")
        }
        .accessibilityIdentifier("service-attached")
    }

    private func lookWhoStartedIt() async {
        guard DaemonLifecycle.bundledBinary() != nil, appState.computerUseState.current != nil else { return }
        isAttached = await DaemonIntroduction.shared.isMissed(startedDaemon: DaemonLifecycle.didLaunchDaemon())
    }

    private func restart() async {
        do {
            try await DaemonLifecycle.restart()
            restartFailure = nil
        } catch {
            restartFailure = error.localizedDescription
        }
        await lookWhoStartedIt()
    }

    // MARK: - The level

    /// Nothing here may promise what thirdhand doesn't keep.
    @ViewBuilder
    private func unheld(_ tool: ComputerUse.Tool, _ state: ComputerUseState) -> some View {
        if state.isAsking {
            SettingsNotice(title: "Asking thirdhand whether it can be held to a level…", tone: .off)
        } else {
            let notice = ComputerUse.notice(of: tool)
            SettingsNotice(title: notice.title, text: notice.text, tone: .warn)
        }
    }

    private func levels(_ current: ComputerUse, _ state: ComputerUseState) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsCard(title: "Apps on this Mac") {
                Group {
                    if current.unheld != nil {
                        ForEach(UnheldChoice.allCases, id: \.self) { choice in
                            let isChosen = (choice == .off) == (current.trust == .off)
                            ComputerLevelRow(
                                id: choice == .off ? "off" : "as-it-is", title: choice.title,
                                sentence: choice.sentence(on: "this Mac"), isChosen: isChosen
                            ) { if !isChosen { Task { await state.choose(choice.trust) } } }
                        }
                    } else {
                        ForEach(ComputerTrust.allCases, id: \.self) { trust in
                            ComputerLevelRow(
                                id: trust.rawValue, title: trust.title, sentence: trust.sentence(on: "this Mac"),
                                isChosen: trust == current.trust
                            ) {
                                guard trust != current.trust else { return }
                                if trust == .full { confirmsFull = true } else { Task { await state.choose(trust) } }
                            }
                        }
                    }
                }
                .disabled(state.isChanging)
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("How much agents may do")
            SettingsCaption("Counts at once, for every agent. Choosing less also stops what agents are doing in your apps now.")
        }
    }

    // MARK: - The rules

    private func rules(_ current: ComputerUse, _ state: ComputerUseState) -> some View {
        let rules = current.rules
        return VStack(alignment: .leading, spacing: 8) {
            SettingsCard(title: "Your rules") {
                if current.unheld == nil {
                    Button("Add a rule…") { addsRule = true }.buttonStyle(SettingsButtonStyle())
                        .disabled(state.isChanging).accessibilityIdentifier("computer-rule-add")
                }
            } content: {
                if rules.isEmpty {
                    SettingsCardSection {
                        Text("No rules yet. When an agent asks, “Always” and “Never” add one here. You can add one yourself too.")
                            .font(.system(size: 12.5)).foregroundStyle(.secondary)
                    }
                }
                ForEach(rules) { rule in
                    ComputerRuleRow(rule: rule) { Task { await state.remove(ruleId: rule.id) } }
                }
                .disabled(state.isChanging)
            }
            SettingsCaption(
                current.unheld == nil
                    ? "They count at every level. If two rules disagree, the stricter one counts."
                    : "None of them counts while thirdhand can’t be held to them.")
        }
    }
}

/// A rule of the person's own, for every agent: what asks them first, and what never happens.
struct AddComputerRuleSheet: View {
    /// Why it couldn't be added; nil when it was.
    let add: (NewComputerRule) async -> String?

    private enum Place: CaseIterable {
        case anywhere, app
        var title: String {
            switch self {
            case .anywhere: "Everywhere"
            case .app: "One app"
            }
        }
    }

    @Environment(\.dismiss) private var dismiss
    @State private var answer = NewComputerRule.Answer.ask
    @State private var place = Place.anywhere
    @State private var what: NewComputerRule.Step? = .send
    @State private var app: (id: String, name: String)?
    @State private var failure: String?
    @State private var isSaving = false

    /// Nil while something is missing.
    private var rule: NewComputerRule? {
        switch place {
        case .anywhere: what.map { NewComputerRule(answer: answer, what: $0, place: .anywhere) }
        case .app: app.map { NewComputerRule(answer: answer, what: what, place: .app(id: $0.id, name: $0.name)) }
        }
    }

    var body: some View {
        SettingsSheet(title: "Add a rule for every agent") {
            Form {
                Picker("Rule", selection: $answer) {
                    ForEach(NewComputerRule.Answer.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented).accessibilityIdentifier("computer-rule-answer")
                Picker("Where", selection: $place) {
                    ForEach(Place.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("computer-rule-place")
                if place == .app {
                    LabeledContent("App") {
                        Text(verbatim: app?.name ?? "None chosen").foregroundStyle(app == nil ? .secondary : .primary)
                        Button("Choose…", action: chooseApp).buttonStyle(SettingsButtonStyle())
                            .accessibilityIdentifier("computer-rule-app")
                    }
                }
                Picker("What", selection: $what) {
                    if place == .app { Text("Use this app at all").tag(NewComputerRule.Step?.none) }
                    ForEach(NewComputerRule.Step.allCases, id: \.self) { Text($0.title).tag(Optional($0)) }
                }
                .accessibilityIdentifier("computer-rule-what")
            }
            .formStyle(.columns)
            if let meaning = what?.meaning { SettingsCaption(meaning) }
            SettingsCaption(NewComputerRule.replaces)
            if let failure {
                Text(verbatim: failure).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                    .fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("computer-rule-failure")
            }
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Add Rule", action: save).buttonStyle(SettingsButtonStyle(kind: .primary))
                .keyboardShortcut(.defaultAction).disabled(rule == nil || isSaving)
                .accessibilityIdentifier("computer-rule-save")
        }
        .onChange(of: place) {
            failure = nil
            // Everywhere, a rule needs something that is done.
            if place == .anywhere { what = what ?? .send }
        }
    }

    private func save() {
        guard let rule else { return }
        isSaving = true
        Task {
            failure = await add(rule)
            isSaving = false
            if failure == nil { dismiss() }
        }
    }

    private func chooseApp() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.application]
        panel.directoryURL = URL(filePath: "/Applications")
        panel.prompt = "Choose"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard let id = Bundle(url: url)?.bundleIdentifier else {
            failure = "This app has no ID that a rule could name."
            return
        }
        app = (id, url.deletingPathExtension().lastPathComponent)
        failure = nil
    }
}

struct ConfirmRestartSheet: View {
    let confirm: () async -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        SettingsSheet(title: "Restart PurePoint’s service?") {
            Text("Every agent on this Mac stops, in the middle of what it does. Chats stay. From then on the service runs only while PurePoint is open.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Stop Agents and Restart") {
                dismiss()
                Task { await confirm() }
            }
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .accessibilityIdentifier("restart-service-confirm")
        }
    }
}

/// Choosing Full asks once more: after that, nothing does.
struct ConfirmFullSheet: View {
    let title: String
    let confirm: () async -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        SettingsSheet(title: title) {
            Text("They can send messages, delete files, pay and install on this Mac, signed in as you. Nothing asks you first. Your “Never” and “Ask first” rules still count.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        } buttons: {
            // No default: Return alone never chooses Full.
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("computer-use-full-cancel")
            Button("Use Full") {
                dismiss()
                Task { await confirm() }
            }
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .accessibilityIdentifier("computer-use-full-confirm")
        }
    }
}
#endif
