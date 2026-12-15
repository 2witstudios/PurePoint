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
    /// The location filter, per window and kept across launches (D-H18).
    @SceneStorage("PurePointSidebarLocationFilter") private var locationFilterRaw = SidebarLocationFilter.all.rawValue
    private var locationFilter: SidebarLocationFilter {
        guard !appState.sidebarMachines.isEmpty else { return .all }
        return SidebarLocationFilter(rawValue: locationFilterRaw).resolved(machineIds: appState.sidebarMachines.map(\.machine.id))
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
            } else {
                // With no other computer there is only one location to show.
                if !appState.sidebarMachines.isEmpty {
                    SidebarLocationFilterMenu(
                        filter: locationFilter, options: SidebarLocationFilterMenu.options(appState: appState)
                    ) { locationFilterRaw = $0.rawValue }
                    .padding(.horizontal, 8)
                    .padding(.bottom, 2)
                }
                SidebarOutlineView(
                    selection: $selection,
                    appState: appState,
                    registry: registry,
                    viewCache: viewCache,
                    locationFilter: locationFilter,
                    onOutlineViewReady: onOutlineViewReady
                )
            }
        }
        .safeAreaInset(edge: .bottom) {
            SidebarFooter(selection: selection, width: width)
        }
    }
}

// MARK: - Location filter

/// The location filter in the sidebar header (D-H18): All, Local, and each computer. Choosing
/// one shows only the checkouts there; offline ones inside it stay, greyed.
struct SidebarLocationFilterMenu: View {
    struct Option: Hashable {
        let filter: SidebarLocationFilter
        let title: String
    }

    let filter: SidebarLocationFilter
    let options: [Option]
    let choose: (SidebarLocationFilter) -> Void

    @MainActor
    static func options(appState: AppState) -> [Option] {
        var options = [Option(filter: .all, title: "All Locations")]
        #if os(macOS)
        // The iPad has no local checkout (D-H12), so it has no Local either.
        options.append(Option(filter: .local, title: "Local"))
        #endif
        let machines = appState.sidebarMachines.sorted {
            $0.machine.name.localizedStandardCompare($1.machine.name) == .orderedAscending
        }
        options += machines.map { Option(filter: .machine($0.machine.id), title: $0.machine.name) }
        return options
    }

    private var title: String { options.first { $0.filter == filter }?.title ?? "All Locations" }

    var body: some View {
        Menu {
            Picker("Location", selection: Binding(get: { filter }, set: choose)) {
                ForEach(options, id: \.self) { option in
                    Text(option.title).tag(option.filter)
                }
            }
            .pickerStyle(.inline)
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "line.3.horizontal.decrease")
                Text(title)
            }
            .font(.system(size: 11, weight: .medium))
            .foregroundStyle(Color(nsColor: Theme.sidebarSecondaryText))
        }
        .buttonStyle(.borderless)
        .fixedSize()
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityLabel("Location filter: \(title)")
        .help("Show the checkouts at one location")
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
