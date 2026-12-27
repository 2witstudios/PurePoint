import Foundation

enum SettingsSection: String, CaseIterable, Identifiable {
    case general
    /// Every machine, phone and tablet: listing, adding and access.
    case devices
    case agents
    // The daemon tells it only to its own computer.
    #if os(macOS)
    /// How much agents may do with the apps on this computer.
    case computerUse
    #endif
    /// What must pass before Git commits or pushes, per project.
    case commitChecks
    case hotkeys
    case display
    // About holds the Sparkle update check, which the iPad does not have (REQ-IPAD-040).
    #if os(macOS)
    case about
    #endif

    var id: String { rawValue }

    var title: String {
        switch self {
        case .general: "General"
        case .devices: "Machines & devices"
        case .agents: "Agents"
        #if os(macOS)
        case .computerUse: "Computer use"
        #endif
        case .commitChecks: "Commit checks"
        case .hotkeys: "Hotkeys"
        case .display: "Display"
        #if os(macOS)
        case .about: "About"
        #endif
        }
    }

    var icon: String {
        switch self {
        case .general: "gear"
        case .devices: "laptopcomputer.and.iphone"
        case .agents: "cpu"
        #if os(macOS)
        case .computerUse: "macwindow"
        #endif
        case .commitChecks: "checkmark.shield"
        case .hotkeys: "keyboard"
        case .display: "paintbrush"
        #if os(macOS)
        case .about: "info.circle"
        #endif
        }
    }
}
