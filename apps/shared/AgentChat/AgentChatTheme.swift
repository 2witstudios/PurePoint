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

    /// PurePoint's orange: the same values as `Theme.brandAccent`.
    static let accent: Color = adaptive(dark: (1.0, 0.478, 0.102, 1.0), light: (0.74, 0.31, 0.0, 1.0))
    static let addText: Color = adaptive(dark: (0.3373, 0.8275, 0.3922, 1.0), light: (0.10, 0.42, 0.10, 1.0))
    static let addBackground: Color = adaptive(dark: (0.3373, 0.8275, 0.3922, 0.1), light: (0.82, 0.93, 0.84, 1.0))
    static let removeText: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 1.0), light: (0.58, 0.10, 0.10, 1.0))
    static let removeBackground: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 0.1), light: (0.94, 0.82, 0.82, 1.0))
    static let warning: Color = adaptive(dark: (0.949, 0.7216, 0.2941, 1.0), light: (0.6039, 0.4039, 0.0, 1.0))
    static let warningBackground: Color = adaptive(dark: (0.949, 0.7216, 0.2941, 0.08), light: (0.99, 0.95, 0.85, 1.0))
    static let error: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 1.0), light: (0.58, 0.10, 0.10, 1.0))
    static let errorBackground: Color = adaptive(dark: (0.9569, 0.4392, 0.4039, 0.07), light: (0.99, 0.92, 0.92, 1.0))

    // MARK: - Transcript (CHAT-3.2, CHAT-3.3)

    static let space6: CGFloat = 6
    static let space10: CGFloat = 10
    static let space14: CGFloat = 14
    static let space28: CGFloat = 28
    static let radius6: CGFloat = 6
    /// The user bubble's tail corner (bottom right); its other corners are `radius18`.
    static let radius18: CGFloat = 18
    /// The transcript column; the composer below it is `contentWidth`.
    static let transcriptWidth: CGFloat = 720
    /// Assistant text line height: 15pt at 1.65.
    static let assistantLineHeight: CGFloat = 24.75
    static let monoFont = Font.system(size: 12.5, design: .monospaced)
    static let cardTitleFont = Font.system(size: 13.5, weight: .medium)
    static let bannerFont = Font.system(size: 14)
    static let cardHeader: Color = adaptive(dark: (0.1020, 0.1020, 0.1176, 1.0), light: (0.9529, 0.9529, 0.9569, 1.0))
    static let cardBody: Color = adaptive(dark: (0.0902, 0.0902, 0.1020, 1.0), light: (0.9804, 0.9804, 0.9843, 1.0))
    static let codeBackground: Color = adaptive(dark: (0.0627, 0.0627, 0.0706, 1.0), light: (0.9608, 0.9608, 0.9686, 1.0))
    static let codeBorder: Color = adaptive(dark: (0.1373, 0.1373, 0.1569, 1.0), light: (0.8824, 0.8824, 0.8941, 1.0))
    static let inlineCode: Color = adaptive(dark: (0.1333, 0.1333, 0.1529, 1.0), light: (0.9216, 0.9216, 0.9333, 1.0))
    static let borderButton: Color = adaptive(dark: (0.2, 0.2, 0.2314, 1.0), light: (0.7804, 0.7804, 0.8, 1.0))
    static let textBody: Color = adaptive(dark: (0.8941, 0.8941, 0.9098, 1.0), light: (0.149, 0.149, 0.1686, 1.0))
    static let textMono: Color = adaptive(dark: (0.8314, 0.8314, 0.8549, 1.0), light: (0.2, 0.2, 0.2314, 1.0))
    static let textButton: Color = adaptive(dark: (0.7882, 0.7882, 0.8157, 1.0), light: (0.251, 0.251, 0.2824, 1.0))
    static let textMuted: Color = adaptive(dark: (0.5569, 0.5569, 0.5961, 1.0), light: (0.4706, 0.4706, 0.5098, 1.0))
    static let accentText: Color = adaptive(dark: (1.0, 0.6902, 0.4784, 1.0), light: (0.6196, 0.2706, 0.0, 1.0))
    static let onAccent: Color = adaptive(dark: (0.102, 0.0549, 0.0196, 1.0), light: (1.0, 1.0, 1.0, 1.0))
    static let addLineText: Color = adaptive(dark: (0.7882, 0.9098, 0.8, 1.0), light: (0.098, 0.349, 0.1176, 1.0))
    static let removeLineText: Color = adaptive(dark: (0.8941, 0.7765, 0.7647, 1.0), light: (0.502, 0.1176, 0.098, 1.0))
    static let warningText: Color = adaptive(dark: (0.9569, 0.851, 0.651, 1.0), light: (0.451, 0.302, 0.0, 1.0))
    static let errorText: Color = adaptive(dark: (0.9608, 0.7686, 0.749, 1.0), light: (0.502, 0.098, 0.098, 1.0))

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

extension View {
    /// A line along the edge of `shape`, over what is inside it. The line takes no clicks: on macOS 26 a
    /// `strokeBorder` drawn over a card otherwise takes those meant for the buttons in it.
    func outline(_ style: some ShapeStyle, in shape: some InsettableShape, lineWidth: CGFloat = 1) -> some View {
        overlay { shape.strokeBorder(style, lineWidth: lineWidth).allowsHitTesting(false) }
    }
}
