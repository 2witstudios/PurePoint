import SwiftUI

/// Settings over the workspace, which stays in view behind it, dimmed. A click outside closes it.
struct SettingsDialog: View {
    @Environment(AppState.self) private var appState
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private static let maximum = CGSize(width: 1100, height: 760)
    /// Kept clear on each side in a window too small for all of it.
    private static let margin: CGFloat = 24

    var body: some View {
        ZStack {
            if appState.showSettings {
                Color.black.opacity(0.3)
                    .ignoresSafeArea()
                    .onTapGesture { appState.closeSettings() }
                    .accessibilityHidden(true)
                    .transition(.opacity)

                SettingsView()
                    .frame(maxWidth: Self.maximum.width, maxHeight: Self.maximum.height)
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .shadow(color: .black.opacity(0.3), radius: 20, y: 10)
                    .padding(Self.margin)
                    .transition(.opacity.combined(with: .scale(scale: 0.95)))
            }
        }
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.2), value: appState.showSettings)
    }
}

/// What the Settings dialog holds: its sections down the side, and the chosen one beside them.
private struct SettingsView: View {
    @Environment(AppState.self) private var appState
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var appState = appState

        GeometryReader { geometry in
            HStack(spacing: 0) {
                sections
                    .frame(width: geometry.size.width < 960 ? 188 : 220)
                SettingsLine(vertical: true)
                content
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            }
        }
        .background(Color(nsColor: .windowBackgroundColor))
        // The keyboard is the dialog's while it is open, not the terminal's behind it.
        .focusable()
        .focusEffectDisabled()
        .focused($focused)
        .onAppear { focused = true }
        // A field that had the keyboard goes with its section.
        .onChange(of: appState.settingsSection) { focused = true }
        #if os(macOS)
        .onExitCommand { appState.closeSettings() }
        #else
        .onKeyPress(.escape) { appState.closeSettings(); return .handled }
        #endif
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityIdentifier("settings-dialog")
    }

    // MARK: - Sections

    private var sections: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Settings").font(.system(size: 17, weight: .semibold))
                .padding(.horizontal, 18).padding(.top, 16).padding(.bottom, 8)
                .accessibilityAddTraits(.isHeader)

            ForEach(SettingsSection.allCases) { sectionRow($0) }

            Spacer(minLength: 0)

            Text("PurePoint \(Bundle.main.appVersion)")
                .font(.system(size: 11)).foregroundStyle(.tertiary)
                .padding(.horizontal, 18).padding(.bottom, 14)
        }
        .frame(maxHeight: .infinity)
        .background(Color(nsColor: Theme.sidebarBackground))
    }

    private func sectionRow(_ section: SettingsSection) -> some View {
        let selected = appState.settingsSection == section
        let needsAttention = section == .devices && appState.machinesNeedAttention
        return Button { appState.settingsSection = section } label: {
            HStack(spacing: 9) {
                Image(systemName: section.icon).font(.system(size: 12)).frame(width: 18)
                    .foregroundStyle(selected ? Color(nsColor: Theme.brandAccent) : .secondary)
                Text(section.title).font(.system(size: 12.5, weight: .medium)).lineLimit(1)
                Spacer(minLength: 0)
                if needsAttention {
                    Circle().fill(Color(nsColor: Theme.brandAccent)).frame(width: 7, height: 7)
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 30)
            .background(
                selected ? Color(nsColor: Theme.sidebarDestinationSelection) : .clear,
                in: RoundedRectangle(cornerRadius: 7))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
        .accessibilityValue(needsAttention ? "Needs your attention" : "")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("settings-section-\(section.rawValue)")
    }

    // MARK: - Content

    @ViewBuilder
    private var content: some View {
        switch appState.settingsSection {
        // A list beside a detail, which scroll on their own.
        case .devices: MachinesView()
        case .agents: form(.agents) { SettingsAgentsView() }
        #if os(macOS)
        case .computerUse: form(.computerUse) { SettingsComputerUseView() }
        #endif
        case .commitChecks: form(.commitChecks) { SettingsCommitChecksView() }
        case .hotkeys: form(.hotkeys) { SettingsHotkeysView() } actions: { ResetHotkeysButton() }
        case .general: form(.general) { SettingsGeneralView() }
        case .display: form(.display) { SettingsDisplayView() }
        #if os(macOS)
        case .about: form(.about) { SettingsAboutView() }
        #endif
        }
    }

    private func form(_ section: SettingsSection, @ViewBuilder content: () -> some View) -> some View {
        form(section, content: content, actions: { EmptyView() })
    }

    private func form(
        _ section: SettingsSection, @ViewBuilder content: () -> some View, @ViewBuilder actions: () -> some View
    ) -> some View {
        VStack(spacing: 0) {
            SettingsPageHeader(title: section.title, actions: actions)
            ScrollView {
                content()
                    .frame(maxWidth: 720, alignment: .leading)
                    .padding(24)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

// MARK: - Grouped Card Style

struct SettingsGroupBoxStyle: GroupBoxStyle {
    func makeBody(configuration: Configuration) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            configuration.label
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.secondary)
                .padding(.bottom, 8)

            VStack(alignment: .leading, spacing: 0) {
                configuration.content
            }
            #if os(iOS)
            // iOS lays a GroupBox's content out at its ideal height, which truncates captions
            // the Mac wraps; asking for the full height wraps them as on the Mac.
            .fixedSize(horizontal: false, vertical: true)
            #endif
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .controlBackgroundColor).opacity(0.5))
            .clipShape(RoundedRectangle(cornerRadius: 8))
        }
    }
}
