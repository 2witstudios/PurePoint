import Foundation

enum SidebarWidth {
    static let preferenceKey = "PurePointSidebarWidth"
    static let expandedKey = "PurePointExpandedSidebarWidth"
    static let rail: CGFloat = 52
    static let ideal: CGFloat = 240
    static let minimumExpanded: CGFloat = 120
    static let maximum: CGFloat = 360
    static let railPresentationThreshold: CGFloat = 86
    static let compactThreshold: CGFloat = 170

    static func capacity(windowWidth: CGFloat) -> CGFloat {
        preview(windowWidth - 301, capacity: maximum)
    }

    static func preview(_ width: CGFloat, capacity: CGFloat) -> CGFloat {
        guard width.isFinite else { return min(ideal, capacity) }
        return min(max(width.rounded(), rail), capacity)
    }

    static func settle(_ width: CGFloat, capacity: CGFloat) -> CGFloat {
        let width = preview(width, capacity: capacity)
        if width <= 100 || capacity < minimumExpanded { return rail }
        return max(minimumExpanded, width)
    }

    static func visible(preference: CGFloat, capacity: CGFloat) -> CGFloat {
        capacity < minimumExpanded ? rail : settle(preference, capacity: capacity)
    }
}
