#if os(macOS)
import AppKit
#else
import UIKit
#endif

nonisolated enum Theme {
    // MARK: - Text
    static let primaryText = adaptive(dark: (0.85, 0.85, 0.87, 1.0), light: (0.10, 0.10, 0.12, 1.0))

    // MARK: - Panes
    /// Behind a pane's tab strip — a step darker than the terminal, so the active tab
    /// (drawn in the terminal's color) reads as attached to the content below it. Not
    /// adaptive: the terminal is dark in both appearances, and the strip belongs to it.
    static let tabBarBackground = NSColor(srgbRed: 0.08, green: 0.08, blue: 0.09, alpha: 1.0)
    /// The iPad's status-bar band above the detail column. In dark mode it continues the tab
    /// strip below it, as the Mac's strip reaches its title bar; the window's own dark fill
    /// (`systemBackground`) is pure black and reads as a bar between the sidebars.
    static let statusBarBand = darkOnly((0.08, 0.08, 0.09), light: .windowBackgroundColor)

    // MARK: - Point Guard Chat
    /// In dark mode the chat sits on the terminal's color so its active tab reads as attached,
    /// with the history rail a step darker like the tab strip. Light mode keeps system surfaces.
    static let chatBackground = darkOnly((0.11, 0.11, 0.12), light: .windowBackgroundColor)
    static let chatRailBackground = darkOnly((0.08, 0.08, 0.09), light: .controlBackgroundColor)
    static let composerBackground = darkOnly((0.137, 0.137, 0.153), light: NSColor.black.withAlphaComponent(0.045))
    static let composerShadow = darkOnly((0, 0, 0), alpha: 0.3, light: .clear)
    static let userBubbleBackground = darkOnly((0.149, 0.149, 0.165), light: NSColor.black.withAlphaComponent(0.055))
    /// The court's ball orange; deeper in light mode so lit play labels keep 4.5:1 on white.
    static let pointGuardAccent = adaptive(dark: (1.0, 0.478, 0.102, 1.0), light: (0.74, 0.31, 0.0, 1.0))

    // MARK: - App Sidebar
    /// The project sidebar is a flush column beside the detail, not a floating panel.
    static let sidebarBackground = adaptive(dark: (0.122, 0.122, 0.129, 1), light: (0.925, 0.925, 0.925, 1))
    static let sidebarText = adaptive(dark: (0.871, 0.871, 0.890, 1), light: (0.102, 0.102, 0.122, 1))
    static let sidebarSecondaryText = adaptive(dark: (0.651, 0.651, 0.682, 1), light: (0.353, 0.353, 0.384, 1))
    static let sidebarIcon = adaptive(dark: (0.557, 0.557, 0.592, 1), light: (0.455, 0.455, 0.486, 1))
    static let sidebarHover = adaptive(dark: (1, 1, 1, 0.045), light: (0, 0, 0, 0.04))
    static let sidebarSelection = adaptive(dark: (1, 1, 1, 0.095), light: (0, 0, 0, 0.085))
    static let sidebarChip = adaptive(dark: (1, 1, 1, 0.085), light: (0, 0, 0, 0.07))
    static let sidebarSuccess = adaptive(dark: (0.455, 0.741, 0.561, 1), light: (0.184, 0.490, 0.306, 1))
    static let sidebarError = adaptive(dark: (0.941, 0.514, 0.482, 1), light: (0.725, 0.196, 0.161, 1))
    // Keep small trailing status words at 4.5:1 even over the light selected row.
    static let sidebarAccentText = adaptive(dark: (1.0, 0.478, 0.102, 1), light: (0.620, 0.251, 0, 1))
    static let sidebarErrorText = adaptive(dark: (0.941, 0.514, 0.482, 1), light: (0.667, 0.188, 0.157, 1))
    // A Point Guard orange wash for selected destinations and a quieter amber for project folders.
    static let sidebarDestinationSelection = adaptive(dark: (1.0, 0.478, 0.102, 0.18), light: (0.74, 0.31, 0, 0.14))
    static let sidebarProjectIcon = adaptive(dark: (0.839, 0.541, 0.278, 1), light: (0.565, 0.325, 0.176, 1))
    // Each computer's color, by `CheckoutLocation.hue` (`computerColor(_:)`): its icon on its row and
    // on the rows running on it. Never orange or red, which mean Point Guard and errors.
    static let computerBlue = adaptive(dark: (0.353, 0.612, 0.941, 1), light: (0.184, 0.435, 0.769, 1))
    static let computerTeal = adaptive(dark: (0.310, 0.761, 0.682, 1), light: (0.137, 0.537, 0.478, 1))
    static let computerPurple = adaptive(dark: (0.714, 0.494, 0.922, 1), light: (0.522, 0.278, 0.761, 1))
    static let computerPink = adaptive(dark: (0.922, 0.478, 0.604, 1), light: (0.753, 0.271, 0.408, 1))
    static let computerYellow = adaptive(dark: (0.878, 0.745, 0.353, 1), light: (0.612, 0.478, 0.071, 1))
    static let computerGreen = adaptive(dark: (0.486, 0.776, 0.353, 1), light: (0.298, 0.549, 0.180, 1))
    static let computerIndigo = adaptive(dark: (0.490, 0.525, 0.933, 1), light: (0.290, 0.322, 0.788, 1))
    static let computerMagenta = adaptive(dark: (0.800, 0.478, 0.839, 1), light: (0.604, 0.278, 0.651, 1))

    static func computerColor(_ hue: Int) -> NSColor {
        switch hue % 8 {
        case 0: computerBlue
        case 1: computerTeal
        case 2: computerPurple
        case 3: computerPink
        case 4: computerYellow
        case 5: computerGreen
        case 6: computerIndigo
        default: computerMagenta
        }
    }

    // MARK: - Cards
    static let cardBackground = adaptive(dark: (0.14, 0.14, 0.15, 1.0), light: (1.0, 1.0, 1.0, 1.0))
    static let cardHeaderBackground = adaptive(dark: (0.16, 0.16, 0.17, 1.0), light: (0.93, 0.925, 0.92, 1.0))

    // MARK: - Diff
    static let additionBackground = adaptive(dark: (0.13, 0.22, 0.15, 1.0), light: (0.82, 0.93, 0.84, 1.0))
    static let deletionBackground = adaptive(dark: (0.25, 0.13, 0.13, 1.0), light: (0.94, 0.82, 0.82, 1.0))
    static let additionText = adaptive(dark: (0.55, 0.85, 0.55, 1.0), light: (0.10, 0.42, 0.10, 1.0))
    static let deletionText = adaptive(dark: (0.90, 0.55, 0.55, 1.0), light: (0.58, 0.10, 0.10, 1.0))
    static let hunkSeparator = adaptiveGray(dark: 0.22, light: 0.82)

    // MARK: - Calendar
    static let calendarGridLine = adaptiveGray(dark: 0.22, light: 0.85)
    static let calendarTodayBackground = adaptive(dark: (0.15, 0.20, 0.35, 0.3), light: (0.90, 0.93, 1.0, 0.5))

    // MARK: - Helpers

    private static func adaptive(
        dark: (CGFloat, CGFloat, CGFloat, CGFloat), light: (CGFloat, CGFloat, CGFloat, CGFloat)
    ) -> NSColor {
        #if os(macOS)
        NSColor(name: nil) { appearance in
            if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
                return NSColor(srgbRed: dark.0, green: dark.1, blue: dark.2, alpha: dark.3)
            } else {
                return NSColor(srgbRed: light.0, green: light.1, blue: light.2, alpha: light.3)
            }
        }
        #else
        NSColor { traits in
            if traits.userInterfaceStyle == .dark {
                return NSColor(srgbRed: dark.0, green: dark.1, blue: dark.2, alpha: dark.3)
            } else {
                return NSColor(srgbRed: light.0, green: light.1, blue: light.2, alpha: light.3)
            }
        }
        #endif
    }

    private static func darkOnly(_ dark: (CGFloat, CGFloat, CGFloat), alpha: CGFloat = 1.0, light: NSColor) -> NSColor {
        #if os(macOS)
        NSColor(name: nil) { appearance in
            if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
                return NSColor(srgbRed: dark.0, green: dark.1, blue: dark.2, alpha: alpha)
            } else {
                return light
            }
        }
        #else
        NSColor { traits in
            if traits.userInterfaceStyle == .dark {
                return NSColor(srgbRed: dark.0, green: dark.1, blue: dark.2, alpha: alpha)
            } else {
                return light
            }
        }
        #endif
    }

    private static func adaptiveGray(dark: CGFloat, light: CGFloat) -> NSColor {
        #if os(macOS)
        NSColor(name: nil) { appearance in
            if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
                return NSColor(white: dark, alpha: 1.0)
            } else {
                return NSColor(white: light, alpha: 1.0)
            }
        }
        #else
        NSColor { traits in
            if traits.userInterfaceStyle == .dark {
                return NSColor(white: dark, alpha: 1.0)
            } else {
                return NSColor(white: light, alpha: 1.0)
            }
        }
        #endif
    }
}
