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

/// The header strip: what the chat is, and whether the agent is working.
struct AgentChatHeader: View {
    var title: String
    var subtitle: String?
    var isWorking: Bool

    var body: some View {
        HStack(alignment: .center, spacing: AgentChatTheme.space12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(AgentChatTheme.titleFont).lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .lineLimit(1).truncationMode(.middle)
                }
            }
            Spacer(minLength: 0)
            HStack(spacing: 6) {
                Circle().fill(isWorking ? AgentChatTheme.accent : AgentChatTheme.addText).frame(width: 7, height: 7)
                Text(isWorking ? "Working" : "Ready")
            }
            .font(AgentChatTheme.captionFont)
            .foregroundStyle(AgentChatTheme.textSecondary)
            .padding(.horizontal, 10).padding(.vertical, 5)
            .background(AgentChatTheme.chip, in: Capsule())
            .accessibilityElement(children: .combine)
        }
        .padding(.horizontal, AgentChatTheme.space16)
        .padding(.vertical, AgentChatTheme.space12)
        .overlay(alignment: .bottom) { Rectangle().fill(AgentChatTheme.border).frame(height: 1) }
    }
}

/// The composer box: the text input over a toolbar whose trailing button sends or stops.
/// `toolbar` holds the leading controls (attach, mode, model) the host shows for this agent.
struct AgentChatComposer<Toolbar: View>: View {
    @Binding var text: String
    var placeholder: String
    var isFocused: Bool = false
    var canSend: Bool
    /// Shows Stop instead of Send: the agent is working and can be interrupted.
    var showsStop: Bool = false
    var controller: ChatComposerController? = nil
    var onSend: () -> Void
    var onStop: () -> Void = {}
    var onFocusChange: (Bool) -> Void = { _ in }
    @ViewBuilder var toolbar: () -> Toolbar
    @State private var focused = false

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space12) {
            ChatComposerTextView(
                text: $text, isFocused: isFocused, controller: controller,
                onSend: { if canSend { onSend() } },
                onFocusChange: { focused = $0; onFocusChange($0) }
            )
            .overlay(alignment: .topLeading) {
                if text.isEmpty {
                    Text(placeholder)
                        .font(AgentChatTheme.bodyFont)
                        .foregroundStyle(AgentChatTheme.textTertiary)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            .accessibilityLabel(placeholder)
            HStack(spacing: 6) {
                toolbar()
                Spacer(minLength: 0)
                if showsStop {
                    Button(action: onStop) {
                        Image(systemName: "stop.fill").font(.system(size: 13, weight: .semibold))
                            .frame(width: 34, height: 34)
                            .background(AgentChatTheme.chip, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Stop")
                } else {
                    Button(action: onSend) {
                        Image(systemName: "arrow.up").font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(canSend ? Color.white : AgentChatTheme.textTertiary)
                            .frame(width: 34, height: 34)
                            .background(
                                canSend ? AgentChatTheme.accent : AgentChatTheme.chip,
                                in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
                    }
                    .buttonStyle(.plain)
                    .disabled(!canSend)
                    .accessibilityLabel("Send")
                }
            }
        }
        .padding(.top, AgentChatTheme.space16).padding(.bottom, 10)
        .padding(.leading, 18).padding(.trailing, 14)
        .background(AgentChatTheme.raised, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius20))
        .overlay {
            RoundedRectangle(cornerRadius: AgentChatTheme.radius20)
                .strokeBorder(focused ? AgentChatTheme.accent.opacity(0.45) : AgentChatTheme.borderStrong)
        }
        .shadow(color: .black.opacity(0.35), radius: 16, y: 8)
    }
}

extension AgentChatComposer where Toolbar == EmptyView {
    init(
        text: Binding<String>, placeholder: String, isFocused: Bool = false, canSend: Bool, showsStop: Bool = false,
        controller: ChatComposerController? = nil, onSend: @escaping () -> Void, onStop: @escaping () -> Void = {},
        onFocusChange: @escaping (Bool) -> Void = { _ in }
    ) {
        self.init(
            text: text, placeholder: placeholder, isFocused: isFocused, canSend: canSend, showsStop: showsStop,
            controller: controller, onSend: onSend, onStop: onStop, onFocusChange: onFocusChange,
            toolbar: { EmptyView() })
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
