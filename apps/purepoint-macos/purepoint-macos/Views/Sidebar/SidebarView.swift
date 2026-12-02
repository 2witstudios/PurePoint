import SwiftUI

struct SidebarView: View {
    @Binding var selection: SidebarSelection?
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(TerminalViewCache.self) private var viewCache
    #if os(macOS)
    var onOutlineViewReady: ((NSOutlineView) -> Void)?
    #else
    var onOutlineViewReady: ((UIView) -> Void)?
    #endif

    var body: some View {
        VStack(spacing: 0) {
            SidebarNavButton(isSelected: selection == .nav(.dashboard)) {
                selection = .nav(.dashboard)
            } label: {
                HStack(spacing: 8) {
                    Image("PurePointLogo")
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(width: 16, height: 16)
                    Text("Point Guard")
                }
            }
            .padding(.horizontal, 8)
            .padding(.top, 8)

            // Nav items — fixed, non-scrollable
            VStack(spacing: 2) {
                ForEach(SidebarNavItem.allCases.filter { $0 != .dashboard }) { item in
                    SidebarNavButton(isSelected: selection == .nav(item)) {
                        selection = .nav(item)
                    } label: {
                        Label(item.title, systemImage: item.icon)
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)

            if appState.isLoaded || !appState.machines.isEmpty {
                Text("Projects")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(Color(nsColor: Theme.sidebarSecondaryText))
                    .accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .frame(height: PurePointTheme.sidebarRowHeight)
                    .padding(.horizontal, 10)
                SidebarOutlineView(
                    selection: $selection,
                    appState: appState,
                    registry: registry,
                    viewCache: viewCache,
                    onOutlineViewReady: onOutlineViewReady
                )
            } else {
                VStack {
                    Spacer()
                    Text("No project open")
                        .font(PurePointTheme.smallFont)
                        .foregroundStyle(.tertiary)
                    Spacer()
                }
            }
        }
        .safeAreaInset(edge: .bottom) {
            SidebarFooter(selection: selection)
        }
    }
}

// MARK: - SidebarNavButton

private struct SidebarNavButton<Title: View>: View {
    let isSelected: Bool
    let action: () -> Void
    @ViewBuilder let label: () -> Title

    var body: some View {
        Button(action: action, label: label)
            .buttonStyle(SidebarButtonStyle(selected: isSelected))
    }
}

struct SidebarButtonStyle: ButtonStyle {
    var selected = false
    var filled = false
    var navigation = true
    @State private var hovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: navigation ? 13 : 12, weight: navigation ? .medium : .regular))
            .foregroundStyle(Color(nsColor: navigation ? Theme.sidebarText : Theme.sidebarSecondaryText))
            .frame(maxWidth: navigation ? .infinity : nil, alignment: .leading)
            .padding(.horizontal, navigation ? 8 : 6)
            .frame(height: navigation ? PurePointTheme.navRowHeight : 26)
            .background {
                RoundedRectangle(cornerRadius: SidebarRowLayout.radius)
                    .fill(Color(nsColor: fill(pressed: configuration.isPressed)))
            }
            .contentShape(Rectangle())
            .onHover { hovered = $0 }
    }

    private func fill(pressed: Bool) -> NSColor {
        #if os(macOS)
        if navigation && selected { return Theme.desktopSidebarSelection }
        #endif
        if pressed || selected { return Theme.sidebarSelection }
        if hovered { return Theme.sidebarHover }
        return filled ? Theme.sidebarChip : .clear
    }
}
