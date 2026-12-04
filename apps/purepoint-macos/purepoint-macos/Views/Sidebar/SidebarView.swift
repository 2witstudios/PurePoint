import SwiftUI

struct SidebarView: View {
    @Binding var selection: SidebarSelection?
    var width: CGFloat = SidebarWidth.ideal
    var onOpenProjects: () -> Void = {}
    private var rail: Bool { width < SidebarWidth.railPresentationThreshold }
    private var showsProjectSelection: Bool {
        switch selection {
        case .nav, nil: false
        default: true
        }
    }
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
            SidebarNavButton(isSelected: selection == .nav(.dashboard), centered: rail) {
                selection = .nav(.dashboard)
            } label: {
                HStack(spacing: 8) {
                    Image("PurePointLogo")
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(width: 16, height: 16)
                    if !rail { Text("Point Guard") }
                }
            }
            .accessibilityLabel("Point Guard")
            .help("Point Guard")
            .padding(.horizontal, 8)
            .padding(.top, 8)

            // Nav items — fixed, non-scrollable
            VStack(spacing: 2) {
                ForEach(SidebarNavItem.allCases.filter { $0 != .dashboard }) { item in
                    SidebarNavButton(isSelected: selection == .nav(item), centered: rail) {
                        selection = .nav(item)
                    } label: {
                        HStack(spacing: 8) {
                            Image(systemName: item.icon)
                            if !rail { Text(item.title) }
                        }
                    }
                    .accessibilityLabel(item.title)
                    .help(item.title)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)

            if rail {
                SidebarNavButton(isSelected: showsProjectSelection, centered: true, action: onOpenProjects) {
                    Image(systemName: "folder")
                        .foregroundStyle(Color(nsColor: Theme.sidebarProjectIcon))
                }
                .accessibilityLabel("Open Projects")
                .help("Open Projects")
                .padding(.horizontal, 8)
                .padding(.top, 4)
                Spacer(minLength: 0)
            } else if appState.isLoaded || !appState.machines.isEmpty {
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
                    compact: width < SidebarWidth.compactThreshold,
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
            SidebarFooter(selection: selection, width: width)
        }
    }
}

// MARK: - SidebarNavButton

private struct SidebarNavButton<Title: View>: View {
    let isSelected: Bool
    var centered = false
    let action: () -> Void
    @ViewBuilder let label: () -> Title

    var body: some View {
        Button(action: action, label: label)
            .buttonStyle(SidebarButtonStyle(selected: isSelected, centered: centered))
    }
}

struct SidebarButtonStyle: ButtonStyle {
    var selected = false
    var filled = false
    var navigation = true
    var centered = false
    @State private var hovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: navigation ? 13 : 12, weight: navigation ? .medium : .regular))
            .foregroundStyle(Color(nsColor: navigation ? Theme.sidebarText : Theme.sidebarSecondaryText))
            .lineLimit(1)
            .frame(maxWidth: navigation ? .infinity : nil, alignment: centered ? .center : .leading)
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
        if navigation && selected { return Theme.sidebarDestinationSelection }
        if pressed || selected { return Theme.sidebarSelection }
        if hovered { return Theme.sidebarHover }
        return filled ? Theme.sidebarChip : .clear
    }
}
