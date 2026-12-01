import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The agent chat's design tokens (CHAT-3.1): one scale for macOS, iPad and iPhone, taken from
/// the approved design (`docs/design/mockups/agent-chat/`). Dark values are the design's; light
/// values follow the app theme (`Theme.swift`: primary text, accent, diff colors) so a light
/// appearance reads like the rest of PurePoint.
///
/// Windows mirrors every token as `--pp-chat-<kebab name>` in
/// `apps/purepoint-windows/ui/src/theme/tokens.css`; `tokens.test.ts` fails when the two drift.
/// Keep each token on one line in the forms `scripts/extract-swift-tokens.mjs` reads.
nonisolated enum AgentChatTheme {
    // MARK: - Spacing

    static let space4: CGFloat = 4
    static let space8: CGFloat = 8
    static let space12: CGFloat = 12
    static let space16: CGFloat = 16
    static let space20: CGFloat = 20
    static let space24: CGFloat = 24
    static let space32: CGFloat = 32

    // MARK: - Radii

    static let radius8: CGFloat = 8
    static let radius10: CGFloat = 10
    static let radius12: CGFloat = 12
    static let radius14: CGFloat = 14
    static let radius16: CGFloat = 16
    static let radius20: CGFloat = 20
    /// Fully rounded ends (chips, the queue pill): larger than any control's half height.
    static let radiusPill: CGFloat = 999

    // MARK: - Layout

    /// The transcript and composer column.
    static let contentWidth: CGFloat = 760
    /// The welcome logo's circle; the logo inside is `welcomeLogoSize`.
    static let welcomeLogoFrame: CGFloat = 112
    static let welcomeLogoSize: CGFloat = 76

    // MARK: - Type

    static let bodyFont = Font.system(size: 15)
    /// Body line height: 15pt at 1.55.
    static let bodyLineHeight: CGFloat = 23.25
    static let smallFont = Font.system(size: 13)
    static let captionFont = Font.system(size: 12)
    static let titleFont = Font.system(size: 14, weight: .semibold)
    static let heroFont = Font.system(size: 30, weight: .semibold)
    static let codeFont = Font.system(size: 13, design: .monospaced)

    // MARK: - Surfaces

    static let background: Color = adaptive(dark: (0.0784, 0.0784, 0.0863, 1.0), light: (1.0, 1.0, 1.0, 1.0))
    static let surface: Color = adaptive(dark: (0.1059, 0.1059, 0.1216, 1.0), light: (0.9647, 0.9647, 0.9686, 1.0))
    static let raised: Color = adaptive(dark: (0.1176, 0.1176, 0.1373, 1.0), light: (0.93, 0.925, 0.92, 1.0))
    static let chip: Color = adaptive(dark: (0.149, 0.149, 0.1725, 1.0), light: (0.9137, 0.9137, 0.9255, 1.0))
    static let border: Color = adaptive(dark: (0.1647, 0.1647, 0.1882, 1.0), light: (0.8627, 0.8627, 0.8784, 1.0))
    static let borderStrong: Color = adaptive(dark: (0.1804, 0.1804, 0.2078, 1.0), light: (0.8196, 0.8196, 0.8392, 1.0))

    // MARK: - Text

    static let textPrimary: Color = adaptive(dark: (0.9294, 0.9294, 0.9373, 1.0), light: (0.10, 0.10, 0.12, 1.0))
    static let textSecondary: Color = adaptive(dark: (0.7059, 0.7059, 0.7373, 1.0), light: (0.2902, 0.2902, 0.3216, 1.0))
    static let textTertiary: Color = adaptive(dark: (0.6039, 0.6039, 0.6392, 1.0), light: (0.4314, 0.4314, 0.4627, 1.0))

    // MARK: - Status

    /// The court's ball orange: the same values as `Theme.pointGuardAccent`.
    static let accent: Color = adaptive(dark: (1.0, 0.478, 0.102, 1.0), light: (0.74, 0.31, 0.0, 1.0))
    static let addText: Color = adaptive(dark: (0.3373, 0.8275, 0.3922, 1.0), light: (0.10, 0.42, 0.10, 1.0))
    static let addBackground: Color = adaptive(dark: (0.3373, 0.8275, 0.3922, 0.1), light: (0.82, 0.93, 0.84, 1.0))
    static let removeText: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 1.0), light: (0.58, 0.10, 0.10, 1.0))
    static let removeBackground: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 0.1), light: (0.94, 0.82, 0.82, 1.0))
    static let warning: Color = adaptive(dark: (0.949, 0.7216, 0.2941, 1.0), light: (0.6039, 0.4039, 0.0, 1.0))
    static let warningBackground: Color = adaptive(dark: (0.949, 0.7216, 0.2941, 0.08), light: (0.99, 0.95, 0.85, 1.0))
    static let error: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 1.0), light: (0.58, 0.10, 0.10, 1.0))
    static let errorBackground: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 0.07), light: (0.99, 0.92, 0.92, 1.0))

    // MARK: - Helpers

    static func adaptive(
        dark: (CGFloat, CGFloat, CGFloat, CGFloat), light: (CGFloat, CGFloat, CGFloat, CGFloat)
    ) -> Color {
        #if os(macOS)
        Color(
            nsColor: NSColor(name: nil) { appearance in
                let c = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
                return NSColor(srgbRed: c.0, green: c.1, blue: c.2, alpha: c.3)
            })
        #else
        Color(
            uiColor: UIColor { traits in
                let c = traits.userInterfaceStyle == .dark ? dark : light
                return UIColor(red: c.0, green: c.1, blue: c.2, alpha: c.3)
            })
        #endif
    }
}

extension AgentChatTheme {
    /// Body text line spacing for SwiftUI's `lineSpacing`, which adds to the font's own line height.
    nonisolated static var bodyLineSpacing: CGFloat { bodyLineHeight - 15 }
}
