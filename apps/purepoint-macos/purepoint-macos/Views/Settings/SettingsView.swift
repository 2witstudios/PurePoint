import SwiftUI

struct SettingsView: View {
    @Environment(SettingsState.self) private var settingsState
    @Environment(AppState.self) private var appState
    @State private var selectedSection: SettingsSection = .general

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Divider()
            content
        }
        .frame(
            width: PurePointTheme.settingsWidth,
            height: PurePointTheme.settingsHeight
        )
        .background(.regularMaterial)
        // Links such as Point Guard's "Open Devices" ask for a section, open or not.
        .onChange(of: appState.requestedSettingsSection, initial: true) { _, section in
            guard let section else { return }
            selectedSection = section
            appState.requestedSettingsSection = nil
        }
        #if os(iOS) && DEBUG
        // `-PUDebugOpen settings/<section>` (Debug launch arguments).
        .onAppear {
            if let section = DebugLaunchArguments.current.open?.settingsSection { selectedSection = section }
        }
        #endif
    }

    // MARK: - Sidebar

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Settings")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 16)
                .padding(.top, 20)
                .padding(.bottom, 12)

            ForEach(SettingsSection.allCases) { section in
                sidebarRow(section)
            }

            Spacer()

            Text(versionString)
                .font(.system(size: 10))
                .foregroundStyle(.tertiary)
                .padding(.horizontal, 16)
                .padding(.bottom, 12)
        }
        .frame(width: PurePointTheme.settingsSidebarWidth)
        .background(.ultraThinMaterial)
    }

    private func sidebarRow(_ section: SettingsSection) -> some View {
        Button {
            withAnimation(.easeInOut(duration: 0.15)) {
                selectedSection = section
            }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: section.icon)
                    .font(.system(size: 12))
                    .frame(width: 16, height: 16)
                Text(section.title)
                    .font(.system(size: 13))
                Spacer()
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(
                selectedSection == section
                    ? Color.accentColor.opacity(0.15)
                    : Color.clear
            )
            .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    // MARK: - Content

    private var content: some View {
        ScrollView {
            Group {
                switch selectedSection {
                case .general:
                    SettingsGeneralView()
                case .devices:
                    SettingsDevicesView()
                case .pointGuard:
                    SettingsPointGuardView()
                case .agents:
                    SettingsAgentsView()
                case .hotkeys:
                    SettingsHotkeysView()
                case .display:
                    SettingsDisplayView()
                #if os(macOS)
                case .about:
                    SettingsAboutView()
                #endif
                }
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: - Helpers

    private var versionString: String {
        "v\(Bundle.main.appVersion)"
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
