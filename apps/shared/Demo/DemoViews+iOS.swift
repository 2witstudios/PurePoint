#if os(iOS)
import SwiftUI

/// The first screen of an iPhone or iPad with no computer connected: connect one, or try the demo.
struct WelcomeView: View {
    let connect: () -> Void
    let tryDemo: () -> Void

    var body: some View {
        ScrollView {
            VStack(spacing: 14) {
                Image("PurePointLogo").resizable().scaledToFit().frame(width: 72, height: 72).accessibilityHidden(true)
                    .padding(.bottom, 10)
                Text("Your coding agents, wherever you are").font(.title.weight(.bold)).accessibilityAddTraits(.isHeader)
                Text("PurePoint runs agents like Claude Code and Codex on your own computers. Connect one to watch and steer them here, or look around with sample projects first.")
                    .font(.body).foregroundStyle(.secondary)
                VStack(spacing: 12) {
                    Button(action: connect) {
                        Text(DemoContent.connect).frame(maxWidth: .infinity, minHeight: 50).foregroundStyle(AgentControlTheme.chrome)
                            .background(AgentControlTheme.accent, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    }.accessibilityIdentifier("welcome-connect")
                    Button(action: tryDemo) {
                        Text("Try the demo").frame(maxWidth: .infinity, minHeight: 50).foregroundStyle(.primary)
                            .background(.quaternary, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    }.accessibilityIdentifier("welcome-demo")
                }
                .font(.body.weight(.semibold)).buttonStyle(.plain).padding(.top, 18)
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: 420).padding(.horizontal, 28).padding(.vertical, 40)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
    }
}

/// Says that this is the demo, on every screen of it, with the way out.
struct DemoBar: View {
    let connect: () -> Void
    let leave: () -> Void

    var body: some View {
        HStack(spacing: 14) {
            Text("Demo with sample data").foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.8)
            Spacer(minLength: 0)
            Button("Exit", action: leave).foregroundStyle(.primary).accessibilityLabel("Exit demo").accessibilityIdentifier("demo-exit")
            Button(DemoContent.connect, action: connect).foregroundStyle(AgentControlTheme.accentText)
                .accessibilityIdentifier("demo-connect")
        }
        .font(.footnote.weight(.semibold)).buttonStyle(.plain)
        .padding(.horizontal, 16).frame(minHeight: 40)
        .background(AgentControlTheme.accent.opacity(0.12))
        .accessibilityElement(children: .contain).accessibilityIdentifier("demo-bar")
    }
}
#endif
