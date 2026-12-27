import SwiftUI

// What Machines & devices is made of on Mac and iPad (V5): the list's rows, the detail's header and
// the cards both show.

/// The list beside the detail of what is selected in it.
struct MachinesSplit<List: View, Detail: View>: View {
    @ViewBuilder var list: List
    @ViewBuilder var detail: Detail

    var body: some View {
        GeometryReader { geometry in
            HStack(spacing: 0) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 2) { list }.padding(.vertical, 8)
                }
                .frame(width: min(320, max(208, geometry.size.width * 0.36)))
                SettingsLine(vertical: true)
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) { detail }
                        .frame(maxWidth: 760, alignment: .leading)
                        .padding(.horizontal, geometry.size.width < 640 ? 16 : 28).padding(.vertical, 22)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }
}

/// The answer to an action, above `MachinesSplit`: in sight however far its panes are scrolled.
struct OverPanes: ViewModifier {
    func body(content: Content) -> some View {
        content.padding(.horizontal, 20).padding(.top, 12)
    }
}

/// "Machines 4", over its rows.
struct MachinesGroupHeader: View {
    let title: String
    let count: Int

    var body: some View {
        HStack {
            Text(title.uppercased()).font(.system(size: 10.5, weight: .semibold)).kerning(0.5)
            Spacer()
            Text("\(count)").font(.system(size: 10.5))
        }
        .foregroundStyle(Color(nsColor: Theme.sidebarSectionText))
        .padding(.horizontal, 20).padding(.top, 12).padding(.bottom, 4)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(title), \(count)")
        .accessibilityAddTraits(.isHeader)
    }
}

/// A machine's or device's symbol on a tile of its color, with its status dot in the list.
struct MachineGlyph: View {
    let symbol: String
    let color: Color
    var size: CGFloat = 30
    var tone: MachinesPage.Tone?

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size * 0.46))
            .foregroundStyle(color)
            .frame(width: size, height: size)
            .background(color.opacity(0.16), in: RoundedRectangle(cornerRadius: size * 0.26))
            .overlay(alignment: .bottomTrailing) {
                if let tone {
                    Circle().fill(tone.color).frame(width: 8, height: 8)
                        .padding(2)
                        .background(Color(nsColor: .windowBackgroundColor), in: Circle())
                        .offset(x: 3, y: 3)
                }
            }
            .accessibilityHidden(true)
    }
}

/// One line of the list: name, status dot and a few words.
struct MachinesListRow: View {
    let name: String
    let line: String
    let symbol: String
    let color: Color
    /// Nil for a device not in use now: it has no status to show.
    var tone: MachinesPage.Tone?
    var isYou = false
    var isAdmin = false
    /// An agent let it in.
    var byAnAgent = false
    let selected: Bool
    let select: () -> Void

    var body: some View {
        Button(action: select) {
            HStack(spacing: 11) {
                MachineGlyph(symbol: symbol, color: color, tone: tone)
                VStack(alignment: .leading, spacing: 2) {
                    Text(name).font(.system(size: 12.5, weight: .medium)).lineLimit(1)
                    Text(line).font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer(minLength: 0)
                if byAnAgent { badge(MachinesPage.Words.letInBadge) }
                if isAdmin { badge(MachinesPage.Words.adminBadge) }
                if isYou { badge("You") }
            }
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(
                selected ? Color(nsColor: Theme.sidebarSelection) : .clear, in: RoundedRectangle(cornerRadius: 8))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
        .help(name)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
    }

    private func badge(_ text: String) -> some View {
        Text(text).font(.system(size: 10)).foregroundStyle(.secondary).lineLimit(1).fixedSize()
            .padding(.horizontal, 5).padding(.vertical, 1)
            .outline(Color.primary.opacity(0.2), in: RoundedRectangle(cornerRadius: 4))
    }
}

/// The detail's top: what it is, how it is, and at most two actions beside its menu.
struct MachineDetailHeader<Actions: View>: View {
    let name: String
    let symbol: String
    let color: Color
    var status: MachinesPage.Status?
    let subtitle: String
    @ViewBuilder var actions: Actions

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .top, spacing: 16) {
                title
                Spacer(minLength: 12)
                buttons
            }
            VStack(alignment: .leading, spacing: 12) {
                title
                buttons
            }
        }
        .padding(.bottom, 4)
    }

    private var title: some View {
        HStack(alignment: .top, spacing: 16) {
            MachineGlyph(symbol: symbol, color: color, size: 52)
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 10) {
                    Text(name).font(.system(size: 19, weight: .semibold)).lineLimit(1).textSelection(.enabled)
                        .accessibilityAddTraits(.isHeader)
                    if let status {
                        Text(status.label).font(.system(size: 11, weight: .medium)).lineLimit(1).fixedSize()
                            .foregroundStyle(status.tone.color)
                            .padding(.horizontal, 9).padding(.vertical, 2)
                            .background(status.tone.color.opacity(0.14), in: Capsule())
                    }
                }
                if !subtitle.isEmpty {
                    Text(subtitle).font(.system(size: 12.5)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    private var buttons: some View {
        HStack(spacing: 6) { actions }.buttonStyle(SettingsButtonStyle())
    }
}

/// The ⋯ button beside a detail's actions.
struct MachineMenu<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        Menu { content } label: {
            Image(systemName: "ellipsis").frame(width: 28, height: 28).contentShape(Rectangle())
        }
        .menuStyle(.button)
        .menuIndicator(.hidden)
        .buttonStyle(SettingsButtonStyle(square: true))
        .fixedSize()
        .help("More")
        .accessibilityLabel("More")
        .accessibilityIdentifier("machines-more")
    }
}

/// A machine's menu entries about this app's own connection to it.
struct MachineConnectionMenuItems: View {
    let machine: MachineState
    let showLog: () -> Void

    var body: some View {
        if machine.isConnectedOrConnecting {
            Button("Disconnect") { machine.disconnect(remember: true) }
        } else {
            Button("Connect") { machine.connect() }
        }
        if machine.hiddenProjectCount > 0 {
            Button("Show Hidden Projects (\(machine.hiddenProjectCount))") { machine.showHiddenProjects() }
        }
        Button("Connection Log…", action: showLog)
    }
}

/// How a machine is reached, or why it isn't and what to do; every address tried is folded away.
struct MachineConnectionCard: View {
    private typealias Words = MachinesPage.Words
    let item: MachineItem
    /// Whether this app may update it; nil while that isn't known.
    let mayUpdate: Bool?

    var body: some View {
        SettingsCard(title: "Connection") {
            if let help = item.help {
                SettingsNotice(
                    title: help.title, text: help.text, steps: help.steps,
                    tone: item.status.tone == .warn ? .warn : .error)
                    .padding(.horizontal, 14).padding(.bottom, 14)
            } else {
                if item.row?.needsUpdate == true {
                    if item.row?.missesChanges == true {
                        SettingsNotice(title: Words.text(Words.machineNeedsUpdate, name: item.name), tone: .warn)
                            .padding(.horizontal, 14).padding(.bottom, 14)
                    } else {
                        SettingsCardSection { Text(Words.machineNeedsUpdateFirst).foregroundStyle(.secondary) }
                    }
                }
                if let text = MachinesPage.updateNotAllowed(
                    name: item.name, version: item.daemonVersion, mine: Bundle.main.appVersion, allowed: mayUpdate)
                {
                    SettingsCardSection {
                        Text(text).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("machines-update-not-allowed")
                    }
                }
                route
            }
            if let error = item.machine?.actionError {
                SettingsCardSection { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            }
            let dialled = item.row.map(MachinesPage.dialled) ?? []
            if !dialled.isEmpty {
                SettingsDisclosure(title: disclosureTitle(dialled.count)) {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(Array(dialled.enumerated()), id: \.offset) { _, address in dialledRow(address) }
                    }
                    .padding(.leading, 34).padding(.trailing, 16).padding(.bottom, 12)
                }
            }
        }
        .accessibilityIdentifier("machines-connection")
    }

    private func disclosureTitle(_ count: Int) -> String {
        item.help == nil
            ? "Connection details" : "What PurePoint tried (\(count) \(count == 1 ? "address" : "addresses"))"
    }

    @ViewBuilder private var route: some View {
        if item.status.tone != .off, let row = item.row, row.state == .ok, let route = row.route {
            let time = row.rttMs.map { ", \($0) ms" } ?? ""
            SettingsCardRow(
                name: "Route", value: (route == .hub ? "Through the hub" : "Direct") + time,
                detail: row.address.map { "\($0) (\(MachinesPage.network(of: $0)))" })
        } else {
            SettingsCardRow(name: "Status", value: item.pageStatus.label)
        }
    }

    private func dialledRow(_ address: MachinesPage.Dialled) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: address.ok ? "checkmark" : "xmark").font(.system(size: 9, weight: .semibold))
                .foregroundStyle(address.ok ? MachinesPage.Tone.ok.color : .secondary)
                .frame(width: 14)
                .accessibilityHidden(true)
            Text(address.address).font(.system(size: 11.5, design: .monospaced))
                .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Spacer(minLength: 8)
            Text(address.result).font(.system(size: 11.5)).lineLimit(1).fixedSize()
                .foregroundStyle(address.ok ? MachinesPage.Tone.ok.color : .secondary)
        }
        .accessibilityElement(children: .combine)
    }
}

/// How a machine's update is going or how it ended (C8). Nothing when it was asked for none.
struct MachineUpdateCard: View {
    let item: MachineItem
    /// Whether this app may update it: it can then ask how one goes, and try again.
    let canUpdate: Bool
    let update: () -> Void
    @Environment(AppState.self) private var appState

    var body: some View {
        let shown = appState.machineUpdates.shown(item.id, name: item.name, version: item.row?.daemonVersion)
        Group {
            if let shown {
                HStack(spacing: 10) {
                    if shown.running { ProgressView().controlSize(.small).accessibilityHidden(true) }
                    Text(shown.text).font(.system(size: 12.5, weight: .medium)).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                    if shown.again, canUpdate {
                        Button(MachineUpdatePage.Words.again, action: update).buttonStyle(SettingsButtonStyle())
                            .accessibilityIdentifier("machines-update-again")
                    }
                }
                .padding(.horizontal, 14).padding(.vertical, 12)
                .background(shown.tone.color.opacity(0.08), in: RoundedRectangle(cornerRadius: 9))
                .outline(shown.tone.color.opacity(0.28), in: RoundedRectangle(cornerRadius: 9))
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("machines-update-status")
            }
        }
        .onChange(of: shown?.text) { _, text in
            if let text { AccessibilityNotification.Announcement(text).post() }
        }
        // Read as the page opens: another machine, or this one before it restarted, may have asked.
        .task(id: "\(item.id) \(canUpdate)") {
            if canUpdate { await appState.machineUpdates.check(item.id) }
        }
    }
}

/// What a phone or tablet can and can't do, in plain words.
struct CapabilityList: View {
    let ops: Set<String>

    var body: some View {
        LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 220), spacing: 24, alignment: .leading)], alignment: .leading,
            spacing: 7
        ) {
            ForEach(MachinesPage.capabilities(ops), id: \.text) { capability in
                HStack(spacing: 8) {
                    Image(systemName: capability.allowed ? "checkmark" : "minus")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(capability.allowed ? MachinesPage.Tone.ok.color : .secondary)
                        .frame(width: 14)
                    Text(capability.text).font(.system(size: 12.5))
                        .foregroundStyle(capability.allowed ? .primary : .secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(capability.text)
                .accessibilityValue(capability.allowed ? "Allowed" : "Not allowed")
            }
        }
    }
}

extension AppState {
    /// A machine's color, the same as on its sidebar row.
    func machineColor(_ name: String) -> Color {
        #if os(macOS)
        let names = [localMachineName] + machines.map(\.machine.name)
        #else
        let names = machines.map(\.machine.name)
        #endif
        return Color(nsColor: Theme.computerColor(CheckoutLocation.hues(names: names)[name.lowercased()] ?? 0))
    }
}
