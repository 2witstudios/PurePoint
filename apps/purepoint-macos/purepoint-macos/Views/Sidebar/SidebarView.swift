import SwiftUI

struct SidebarView: View {
    @Binding var selection: SidebarSelection?
    var width: CGFloat = SidebarWidth.ideal
    var onOpenProjects: () -> Void = {}
    private var rail: Bool { width < SidebarWidth.railPresentationThreshold }
    /// The location filter this window kept across launches, dropped when the sidebar appears.
    @SceneStorage("PurePointSidebarLocationFilter") private var removedLocationFilter: String?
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
            if rail {
                SidebarNavButton(isSelected: selection != nil && !appState.showLibrary, centered: true, action: onOpenProjects) {
                    Image(systemName: "folder")
                        .foregroundStyle(Color(nsColor: Theme.sidebarProjectIcon))
                }
                .accessibilityLabel("Open Projects")
                .help("Open Projects")
                .padding(.horizontal, 8)
                .padding(.top, 8)
                Spacer(minLength: 0)
            } else {
                SidebarOutlineView(
                    selection: $selection,
                    appState: appState,
                    registry: registry,
                    viewCache: viewCache,
                    onOutlineViewReady: onOutlineViewReady
                )
            }
        }
        .safeAreaInset(edge: .bottom) {
            SidebarFooter(selection: selection, width: width)
        }
        .onAppear { if removedLocationFilter != nil { removedLocationFilter = nil } }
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
    /// Selected, it stands for what is shown, as a navigation row does.
    var destination = false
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
        if (navigation || destination) && selected { return Theme.sidebarDestinationSelection }
        if pressed || selected { return Theme.sidebarSelection }
        if hovered { return Theme.sidebarHover }
        return filled ? Theme.sidebarChip : .clear
    }
}
