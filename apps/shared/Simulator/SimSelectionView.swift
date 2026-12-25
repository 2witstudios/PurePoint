import SwiftUI

/// Over the picture while an element is being selected: what to do, then the element outlined
/// and a card to add it to the chat.
struct SimSelectionView: View {
    let session: SimSession
    let chat: () -> SimChat?

    var body: some View {
        GeometryReader { space in
            let picture = session.screenSize.map { SimGeometry.fit($0, in: CGRect(origin: .zero, size: space.size)) } ?? .zero
            switch session.selection {
            case .off: EmptyView()
            case .aiming: card(at: .bottom) { hint(Self.prompt) }
            case .asking:
                card(at: .bottom) {
                    ProgressView().controlSize(.small)
                    hint("Looking\u{2026}")
                }
            case .picked(let picked):
                let outline = Self.outline(picked.element.frame, in: picture)
                RoundedRectangle(cornerRadius: 4)
                    .strokeBorder(Color.accentColor, lineWidth: 2)
                    .background(Color.accentColor.opacity(0.12), in: RoundedRectangle(cornerRadius: 4))
                    .frame(width: outline.width, height: outline.height)
                    .position(x: outline.midX, y: outline.midY)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                // Where it covers the element least.
                card(at: outline.midY > space.size.height / 2 ? .top : .bottom) { about(picked.element) }
            }
        }
    }

    #if os(macOS)
    private static let prompt = "Click an element"
    #else
    private static let prompt = "Tap an element"
    #endif

    /// Where to draw the outline: just around the element, on the picture and never too thin to see.
    nonisolated static func outline(_ element: CGRect, in picture: CGRect) -> CGRect {
        let around = CGRect(
            x: picture.minX + element.minX * picture.width, y: picture.minY + element.minY * picture.height,
            width: element.width * picture.width, height: element.height * picture.height
        ).insetBy(dx: -2, dy: -2)
        let shown = around.intersection(picture)
        return shown.isNull ? .zero : shown
    }

    private func hint(_ text: String) -> some View {
        Group {
            Text(text)
            cancel
        }
    }

    private var cancel: some View { Button("Cancel", action: session.stopSelecting).buttonStyle(.bordered) }

    private func about(_ element: SimElement) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title(element)).fontWeight(.medium).lineLimit(2)
                Text(Self.details(element)).font(.caption).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle)
            }
            HStack(spacing: 8) {
                cancel
                Button("Add to Chat") { session.addSelection(to: chat()) }.buttonStyle(.borderedProminent)
            }
        }
    }

    private func title(_ element: SimElement) -> String {
        [element.label, element.value, element.identifier].lazy.compactMap(SimPicked.said).first ?? element.kind.replacingOccurrences(of: "-", with: " ").capitalized
    }

    /// Its kind, and its identifier where the title does not say it: the chat gets that too.
    nonisolated static func details(_ element: SimElement) -> String {
        let words = element.kind.replacingOccurrences(of: "-", with: " ")
        let kind = words.prefix(1).uppercased() + words.dropFirst()
        let state = element.enabled ? kind : "\(kind), disabled"
        guard SimPicked.said(element.label) != nil || SimPicked.said(element.value) != nil,
            let identifier = SimPicked.said(element.identifier)
        else { return state }
        return "\(state) \u{00B7} \(identifier)"
    }

    private func card(at edge: Alignment, @ViewBuilder _ content: () -> some View) -> some View {
        HStack(spacing: 10) { content() }
            .font(.callout)
            .controlSize(.small)
            .padding(.horizontal, 12).padding(.vertical, 8)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            .frame(maxWidth: 320)
            .padding(10)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: edge)
    }
}
