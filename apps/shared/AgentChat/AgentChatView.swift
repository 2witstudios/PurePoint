import SwiftUI

/// A chat agent's pane (CHAT-3.1): header, transcript and composer slots on the chat
/// background, shared by macOS, iPad and iPhone. Each host fills the slots from its own
/// conversation source; the shell owns the layout, the welcome state and code highlighting.
///
/// Before the first message (`isEmpty`) the transcript gives way to the welcome state: the
/// PurePoint logo, "What are we working on?" and the composer, centred. Afterwards the
/// transcript fills the pane and the composer sits below it.
struct AgentChatView<Header: View, Transcript: View, Composer: View>: View {
    var isEmpty: Bool
    /// Colors fenced code in the transcript: tree-sitter on macOS and iPad, the regex
    /// highlighter on iPhone.
    var codeHighlighter: ChatCodeHighlighter = .regex
    @ViewBuilder var header: () -> Header
    @ViewBuilder var transcript: () -> Transcript
    @ViewBuilder var composer: () -> Composer

    var body: some View {
        VStack(spacing: 0) {
            // The context line's compaction mark hangs below the header: in front, or the
            // transcript's opaque rows (the user's bubbles) cover it as they scroll past.
            header()
                .zIndex(1)
            if isEmpty {
                AgentChatWelcome { composer() }
            } else {
                transcript()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                composer()
                    .agentChatColumn()
                    .padding(.top, AgentChatTheme.space8)
                    .padding(.bottom, AgentChatTheme.space16)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .backgroundUnderKeyboard(AgentChatTheme.background)
        .foregroundStyle(AgentChatTheme.textPrimary)
        .environment(\.chatCodeHighlighter, codeHighlighter)
    }
}

extension View {
    /// `color` behind a view that sits on the keyboard, and on under it: `background(_:)` alone stops
    /// at the keyboard's top, and black shows beside its rounded corners. Only the color reaches
    /// there; the view stays above the keyboard.
    func backgroundUnderKeyboard(_ color: Color) -> some View {
        background(color).background { color.ignoresSafeArea(.keyboard, edges: .bottom) }
    }
}

/// The empty chat: the logo as the centerpiece, one line, and the composer.
struct AgentChatWelcome<Composer: View>: View {
    @ViewBuilder var composer: () -> Composer

    var body: some View {
        GeometryReader { geometry in
            ScrollView {
                VStack(spacing: AgentChatTheme.space32) {
                    VStack(spacing: AgentChatTheme.space20) {
                        AgentChatLogo(size: AgentChatTheme.welcomeLogoFrame)
                        Text("What are we working on?")
                            .font(AgentChatTheme.heroFont)
                            .tracking(-0.6)
                            .multilineTextAlignment(.center)
                            .accessibilityAddTraits(.isHeader)
                            .accessibilityIdentifier("agent-chat-welcome-title")
                    }
                    composer()
                }
                .agentChatColumn()
                .padding(.top, 2 * AgentChatTheme.space20)
                .padding(.bottom, 2 * AgentChatTheme.space20 + AgentChatTheme.space32)
                .frame(maxWidth: .infinity, minHeight: geometry.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

/// The PurePoint logo in its ringed circle (welcome state and avatars).
struct AgentChatLogo: View {
    var size: CGFloat

    var body: some View {
        Image("PurePointLogo")
            .resizable()
            .scaledToFit()
            .frame(
                width: size * AgentChatTheme.welcomeLogoSize / AgentChatTheme.welcomeLogoFrame,
                height: size * AgentChatTheme.welcomeLogoSize / AgentChatTheme.welcomeLogoFrame
            )
            .frame(width: size, height: size)
            .background(AgentChatTheme.cardHeader, in: Circle())
            .outline(AgentChatTheme.border, in: Circle())
            .background(Circle().fill(AgentChatTheme.accent.opacity(0.05)).padding(-size * 0.09))
            .accessibilityLabel("PurePoint")
    }
}

extension View {
    /// The chat column: at most `width` wide (the composer's `contentWidth` unless given),
    /// centred, with side margins for the device.
    func agentChatColumn(width: CGFloat = AgentChatTheme.contentWidth) -> some View {
        modifier(AgentChatColumn(width: width))
    }
}

private struct AgentChatColumn: ViewModifier {
    var width: CGFloat
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var margin: CGFloat { sizeClass == .compact ? AgentChatTheme.space16 : AgentChatTheme.space24 }
    #else
    private var margin: CGFloat { AgentChatTheme.space24 }
    #endif

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: width, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, margin)
    }
}
