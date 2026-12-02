import QuartzCore
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// MARK: - Machine status

extension MachineConnectionState {
    /// The machine row's status dot.
    var sidebarStatusColor: NSColor {
        switch self {
        case .connected(.running): .systemGreen
        case .connected(.stopped): .systemOrange
        case .connected(.incompatible): .systemRed
        case .connecting, .waitingForNetwork: .systemYellow
        case .offline: .systemRed
        case .disconnected: .tertiaryLabelColor
        }
    }
}
extension SidebarTone {
    var color: NSColor {
        switch self {
        case .primary: Theme.sidebarText
        case .quiet: Theme.sidebarSecondaryText
        case .icon: Theme.sidebarIcon
        case .accent: Theme.pointGuardAccent
        case .error: Theme.sidebarError
        case .success: Theme.sidebarSuccess
        }
    }

    var textColor: NSColor {
        switch self {
        case .accent: Theme.sidebarAccentText
        case .error: Theme.sidebarErrorText
        default: color
        }
    }
}

#if os(macOS)
extension SidebarGlyph {
    var macColor: NSColor {
        switch self {
        case .project: Theme.desktopSidebarProjectIcon
        case .running: Theme.sidebarSuccess
        default: tone.color
        }
    }
}
#endif

enum SidebarRowLayout {
    static let radius: CGFloat = 7
    static let inset: CGFloat = 8
    static let slotWidth: CGFloat = 16
    static let spacing: CGFloat = 6
    static let indent = slotWidth + spacing
}

/// A partial ring with a shared phase. Reloaded and newly visible rows join the same
/// rotation instead of starting over. The host only runs it while the row is visible.
@MainActor
final class SidebarWorkingArc {
    private let layer = CAShapeLayer()
    private let key = "sidebar-working"

    init(in host: CALayer) {
        let size: CGFloat = 12
        layer.frame = CGRect(x: 2, y: 2, width: size, height: size)
        layer.path = CGPath(ellipseIn: layer.bounds.insetBy(dx: 1.5, dy: 1.5), transform: nil)
        layer.fillColor = nil
        layer.lineWidth = 1.5
        layer.lineCap = .round
        layer.strokeEnd = 0.75
        host.addSublayer(layer)
    }

    func update(color: CGColor, animating: Bool) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.strokeColor = color
        CATransaction.commit()

        guard animating else {
            layer.removeAnimation(forKey: key)
            return
        }
        guard layer.animation(forKey: key) == nil else { return }
        let duration = 1.1
        let sequence = CABasicAnimation(keyPath: "transform.rotation.z")
        sequence.fromValue = 0
        sequence.toValue = Double.pi * 2
        sequence.duration = duration
        sequence.repeatCount = .infinity
        let now = CACurrentMediaTime()
        sequence.beginTime = layer.convertTime(now - now.truncatingRemainder(dividingBy: duration), from: nil)
        layer.add(sequence, forKey: key)
    }
}
