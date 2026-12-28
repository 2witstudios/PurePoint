import SwiftUI

#if os(macOS)
import AppKit
#else
import UIKit
#endif

// What Settings is built from: the bar over each section, and the buttons, cards and rows
// Machines & devices uses.

/// The bar over a section: its name, a few words, its actions, and the button that closes Settings.
struct SettingsPageHeader<Actions: View>: View {
    let title: String
    var subtitle: String?
    @ViewBuilder var actions: Actions
    @Environment(AppState.self) private var appState

    var body: some View {
        HStack(spacing: 12) {
            Text(title).font(.system(size: 15, weight: .semibold)).lineLimit(1).fixedSize()
                .accessibilityAddTraits(.isHeader)
            if let subtitle {
                Text(subtitle).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            actions
            Button { appState.closeSettings() } label: {
                Image(systemName: "xmark").font(.system(size: 11, weight: .semibold))
            }
            .buttonStyle(SettingsButtonStyle(square: true))
            .help("Close")
            .accessibilityLabel("Close Settings")
            .accessibilityIdentifier("settings-close")
        }
        .padding(.leading, 22).padding(.trailing, 14)
        .frame(height: 54)
        .overlay(alignment: .bottom) { SettingsLine() }
    }
}

extension SettingsPageHeader where Actions == EmptyView {
    init(title: String, subtitle: String? = nil) {
        self.init(title: title, subtitle: subtitle) { EmptyView() }
    }
}

/// A hairline between parts of Settings.
struct SettingsLine: View {
    var vertical = false

    var body: some View {
        Rectangle().fill(Color.primary.opacity(0.09))
            .frame(width: vertical ? 1 : nil, height: vertical ? nil : 1)
            .allowsHitTesting(false)
    }
}

// MARK: - Buttons

/// Its buttons: a filled one for the main action, a quiet one for the rest.
struct SettingsButtonStyle: ButtonStyle {
    enum Kind { case plain, primary, destructive }
    var kind = Kind.plain
    /// As wide as it is tall, for a symbol alone.
    var square = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 12.5, weight: kind == .primary ? .semibold : .medium))
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(foreground)
            .padding(.horizontal, square ? 0 : 12)
            .frame(width: square ? 28 : nil, height: 28)
            .background(background, in: RoundedRectangle(cornerRadius: 7))
            .contentShape(RoundedRectangle(cornerRadius: 7))
            .opacity(isEnabled ? (configuration.isPressed ? 0.7 : 1) : 0.45)
    }

    private var foreground: Color {
        switch kind {
        case .plain: .primary
        case .primary: Color(nsColor: .windowBackgroundColor)
        case .destructive: Color(nsColor: Theme.sidebarErrorText)
        }
    }

    private var background: Color {
        kind == .primary ? Color(nsColor: Theme.brandAccent) : Color(nsColor: Theme.sidebarChip)
    }
}

/// Puts `text` on the clipboard, and says so for a moment.
struct SettingsCopyButton: View {
    var label = "Copy"
    let text: String
    @State private var copied = false

    var body: some View {
        Button(copied ? "Copied" : label) {
            #if os(macOS)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
            #else
            UIPasteboard.general.string = text
            #endif
            copied = true
        }
        .buttonStyle(SettingsButtonStyle())
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.5))
            copied = false
        }
    }
}

// MARK: - Cards

/// A titled card of rows, with an optional action beside its title.
struct SettingsCard<Accessory: View, Content: View>: View {
    let title: String
    @ViewBuilder var accessory: Accessory
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(title.uppercased()).font(.system(size: 11, weight: .semibold)).kerning(0.5)
                    .foregroundStyle(Color(nsColor: Theme.sidebarSectionText))
                    .accessibilityLabel(title).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                accessory
            }
            .padding(.horizontal, 16)
            .frame(minHeight: 38)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: Theme.cardBackground))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .outline(Color.primary.opacity(0.09), in: RoundedRectangle(cornerRadius: 10))
    }
}

extension SettingsCard where Accessory == EmptyView {
    init(title: String, @ViewBuilder content: () -> Content) {
        self.init(title: title, accessory: { EmptyView() }, content: content)
    }
}

/// Anything in a card, under a hairline.
struct SettingsCardSection<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SettingsLine()
            VStack(alignment: .leading, spacing: 10) { content }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 16).padding(.vertical, 12)
        }
    }
}

/// One "name: value" row of a card, with an optional button.
struct SettingsCardRow<Trailing: View>: View {
    let name: String
    let value: String
    var detail: String?
    var monospaced = false
    @ViewBuilder var trailing: Trailing

    var body: some View {
        VStack(spacing: 0) {
            SettingsLine()
            HStack(spacing: 12) {
                Text(name).foregroundStyle(.secondary).frame(width: 112, alignment: .leading)
                VStack(alignment: .leading, spacing: 2) {
                    Text(value).font(.system(size: monospaced ? 11.5 : 12.5, design: monospaced ? .monospaced : .default))
                        .textSelection(.enabled)
                    if let detail {
                        Text(detail).font(.system(size: 11)).foregroundStyle(.secondary).textSelection(.enabled)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                trailing
            }
            .font(.system(size: 12.5))
            .padding(.horizontal, 16).padding(.vertical, 6)
            .frame(minHeight: 40)
        }
    }
}

extension SettingsCardRow where Trailing == EmptyView {
    init(name: String, value: String, detail: String? = nil, monospaced: Bool = false) {
        self.init(name: name, value: value, detail: detail, monospaced: monospaced) { EmptyView() }
    }
}

/// A line under a card.
struct SettingsCaption: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text).font(.system(size: 11.5)).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 2)
    }
}

/// Details folded under a line of a card until asked for.
struct SettingsDisclosure<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SettingsLine()
            Button { open.toggle() } label: {
                HStack(spacing: 8) {
                    Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
                        .rotationEffect(.degrees(open ? 90 : 0))
                    Text(title).font(.system(size: 12.5))
                    Spacer(minLength: 0)
                }
                .foregroundStyle(.secondary)
                .padding(.horizontal, 16)
                .frame(minHeight: 38)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(open ? "Shown" : "Hidden")
            if open { content }
        }
    }
}

/// Something to know or to fix, in a tinted box: what it is, then what to do.
struct SettingsNotice<Actions: View>: View {
    let title: String
    var text = ""
    var steps: [String] = []
    var tone = MachinesPage.Tone.error
    @ViewBuilder var actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).fontWeight(.semibold)
            if !text.isEmpty { Text(text).foregroundStyle(.secondary) }
            ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                Text("\(index + 1). \(step)").foregroundStyle(.secondary)
            }
            actions
        }
        .font(.system(size: 12.5))
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14).padding(.vertical, 12)
        .background(tone.color.opacity(0.08), in: RoundedRectangle(cornerRadius: 9))
        .outline(tone.color.opacity(0.28), in: RoundedRectangle(cornerRadius: 9))
    }
}

extension SettingsNotice where Actions == EmptyView {
    init(title: String, text: String = "", steps: [String] = [], tone: MachinesPage.Tone = .error) {
        self.init(title: title, text: text, steps: steps, tone: tone) { EmptyView() }
    }
}

extension MachinesPage.Tone {
    var color: Color {
        switch self {
        case .ok: Color(nsColor: Theme.sidebarSuccess)
        case .warn: Color(nsColor: Theme.computerYellow)
        case .error: Color(nsColor: Theme.sidebarError)
        case .off: .secondary
        }
    }
}

// MARK: - Sheets

/// A dialog over Settings or the workspace: a title, its content, and its buttons along the bottom.
struct SettingsSheet<Content: View, Buttons: View>: View {
    let title: String
    var width: CGFloat = 440
    @ViewBuilder var content: Content
    @ViewBuilder var buttons: Buttons

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title).font(.system(size: 15, weight: .semibold)).accessibilityAddTraits(.isHeader)
            content
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                buttons
            }
            .buttonStyle(SettingsButtonStyle())
            .padding(.top, 4)
        }
        .font(.system(size: 12.5))
        .padding(20)
        .frame(width: width)
    }
}
