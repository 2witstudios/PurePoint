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
            header()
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
        .background(AgentChatTheme.background)
        .foregroundStyle(AgentChatTheme.textPrimary)
        .environment(\.chatCodeHighlighter, codeHighlighter)
    }
}

/// The empty chat: the logo as the centerpiece, one line, and the composer.
struct AgentChatWelcome<Composer: View>: View {
    @ViewBuilder var composer: () -> Composer

    var body: some View {
        ScrollView {
            VStack(spacing: AgentChatTheme.space32) {
                VStack(spacing: AgentChatTheme.space20) {
                    AgentChatLogo(size: AgentChatTheme.welcomeLogoFrame)
                    Text("What are we working on?")
                        .font(AgentChatTheme.heroFont)
                        .multilineTextAlignment(.center)
                        .accessibilityAddTraits(.isHeader)
                }
                composer()
            }
            .agentChatColumn()
            .padding(.vertical, AgentChatTheme.space32)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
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
            .background(AgentChatTheme.surface, in: Circle())
            .overlay(Circle().strokeBorder(AgentChatTheme.border))
            .background(Circle().fill(AgentChatTheme.accent.opacity(0.05)).padding(-size * 0.09))
            .accessibilityLabel("PurePoint")
    }
}

/// The scrolling transcript column. It follows the bottom whenever `followKey` changes
/// (a new item or request); CHAT-3.2 replaces this with follow-while-streaming.
struct AgentChatTranscript<Content: View>: View {
    var followKey: Int
    @ViewBuilder var content: () -> Content

    private static var bottomID: String { "agent-chat-bottom" }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AgentChatTheme.space16) {
                    content()
                    Color.clear.frame(height: 1).id(Self.bottomID)
                }
                .agentChatColumn()
                .padding(.vertical, AgentChatTheme.space20)
            }
            .defaultScrollAnchor(.bottom)
            .onChange(of: followKey) { _, _ in
                withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(Self.bottomID, anchor: .bottom) }
            }
        }
    }
}

extension View {
    /// The chat column: at most `contentWidth` wide, centred, with side margins for the device.
    func agentChatColumn() -> some View {
        modifier(AgentChatColumn())
    }
}

private struct AgentChatColumn: ViewModifier {
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var margin: CGFloat { sizeClass == .compact ? AgentChatTheme.space16 : AgentChatTheme.space24 }
    #else
    private var margin: CGFloat { AgentChatTheme.space24 }
    #endif

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: AgentChatTheme.contentWidth, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, margin)
    }
}
