#if os(iOS)
import ImageIO
import PDFKit
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

// The agent terminal screen (the terminal, quick keys, prompt and recoveries), one view for the
// iPhone and the iPad over the shared `AgentControlModel`, whichever transport carries it.

/// The agent screens' palette, the same on iPhone and iPad (the iPhone's `Theme` takes these).
enum AgentControlTheme {
    static let ground = Color(hex: 0x18181B)
    static let chrome = Color(hex: 0x121214)
    static let surface = Color(hex: 0x222226)
    static let raised = Color(hex: 0x2A2A2F)
    static let ink = Color(hex: 0xECECEE)
    static let muted = Color(hex: 0xA1A1AA)
    static let line = Color.white.opacity(0.06)
    static let accent = Color(hex: 0xFF7A1A)
    static let accentText = Color(hex: 0xFF8A3D)
    static let warning = Color(hex: 0xFFB340)
    static let danger = Color(hex: 0xFF7A70)
    static let terminalBackground = UIColor(red: 0x18 / 255, green: 0x18 / 255, blue: 0x1B / 255, alpha: 1)
}

extension Color {
    init(hex: UInt32) {
        self.init(.sRGB, red: Double((hex >> 16) & 0xFF) / 255, green: Double((hex >> 8) & 0xFF) / 255, blue: Double(hex & 0xFF) / 255, opacity: 1)
    }
}

/// One-line notice used instead of free-floating paragraphs of status text.
struct NoticeBanner: View {
    let text: String
    var systemImage = "exclamationmark.triangle.fill"
    var tint: Color = AgentControlTheme.warning
    var actionTitle: String? = nil
    var action: (() -> Void)? = nil
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: systemImage).font(.footnote).foregroundStyle(tint).accessibilityHidden(true)
            Text(text).font(.footnote).foregroundStyle(AgentControlTheme.ink).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let actionTitle, let action {
                Button(actionTitle, action: action).font(.footnote.weight(.semibold)).foregroundStyle(AgentControlTheme.accentText).buttonStyle(.borderless)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 9)
        .background(tint.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .accessibilityElement(children: .combine)
    }
}

/// Prepares photos and files for an agent, which reads them by path on its own machine.
nonisolated enum AgentAttachmentImport {
    /// JPEG with the long edge at most 2048 px: quick to send from a phone, sharp enough for an agent to read.
    static func photo(_ data: Data, name: String) throws -> AgentAttachment {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { throw AgentControlFailure(message: "This photo could not be opened.") }
        let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true, kCGImageSourceThumbnailMaxPixelSize: 2048]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
            let jpeg = UIImage(cgImage: image).jpegData(compressionQuality: 0.85)
        else { throw AgentControlFailure(message: "This photo could not be prepared.") }
        return AgentAttachment(name: name, data: jpeg)
    }
    /// A file as it is, up to `AgentAttachment.maxBytes`. Blocking: call it off the main thread.
    static func file(_ url: URL) throws -> AgentAttachment {
        let access = url.startAccessingSecurityScopedResource()
        defer { if access { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
        let name = AgentAttachment.fittedName(url.lastPathComponent)
        guard values.isRegularFile == true else { throw AgentControlFailure(message: "\(name) is not a file.") }
        guard (values.fileSize ?? Int.max) <= AgentAttachment.maxBytes else { throw AgentControlFailure(message: "\(name) is larger than 20 MB.") }
        // Read the bytes now rather than mapping them: the upload reads them later, after the
        // security-scoped access ends, and a mapped file truncated meanwhile would crash the app.
        return AgentAttachment(name: name, data: try Data(contentsOf: url))
    }
    /// "Photo 2026-10-23 at 14.05.09.jpg", numbered when several are picked together.
    static func photoName(at date: Date = Date(), index: Int? = nil) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd 'at' HH.mm.ss"
        return "Photo \(formatter.string(from: date))\(index.map { " \($0)" } ?? "").jpg"
    }
}

struct AgentControlView: View {
    @ObservedObject var model: AgentControlModel
    let screen: Int
    var body: some View {
        VStack(spacing: 0) {
            if let notice {
                NoticeBanner(text: notice).padding(.horizontal, 8).padding(.vertical, 6).background(AgentControlTheme.ground)
            }
            AgentTerminalView(model: model).frame(maxWidth: .infinity, maxHeight: .infinity)
                .overlay(alignment: .topTrailing) {
                    if model.hasSize {
                        Text("\(model.cols)×\(model.rows)").font(.system(.caption2, design: .monospaced))
                            .foregroundStyle(Color.white.opacity(0.6))
                            .padding(.horizontal, 7).padding(.vertical, 2)
                            .background(Color.white.opacity(0.08), in: Capsule())
                            .padding(8).allowsHitTesting(false)
                            .accessibilityLabel("Agent terminal \(model.cols) columns by \(model.rows) rows")
                    }
                }
        }
        .background(AgentControlTheme.ground)
        .safeAreaInset(edge: .bottom, spacing: 0) { AgentControlBar(model: model) }
    }
    // Only one banner at a time: errors win over display-accuracy warnings.
    private var notice: String? {
        if let error = model.error { return error }
        if model.screenMayBeInexact { return "Legacy daemon: replay may be incomplete and the screen size may be inexact." }
        if !model.hasSize && model.streamId != nil { return "Waiting for agent size. Display may be inexact until it arrives." }
        return nil
    }
}

/// Everything below the terminal: quick keys, delivery status and the prompt.
/// Kept to two compact rows so the terminal keeps most of the screen, even with the keyboard up.
private struct AgentControlBar: View {
    @ObservedObject var model: AgentControlModel
    @State private var showRecoveries = false
    @State private var confirmResend = false
    @State private var showPhotos = false
    @State private var showFiles = false
    @State private var photoItems: [PhotosPickerItem] = []
    /// Reading picked photos or files, before the upload starts.
    @State private var preparing = false
    private enum Field: Hashable { case prompt, raw }
    @FocusState private var field: Field?
    private var focused: Bool { field != nil }
    var body: some View {
        let token = model.screenToken
        VStack(alignment: .leading, spacing: 6) {
            // Saved recoveries stay reachable even when control is lost: copy, restore or dismiss.
            if !model.recoveries.isEmpty {
                Button { showRecoveries = true } label: {
                    Label("\(model.recoveries.count) saved prompt\(model.recoveries.count == 1 ? "" : "s")", systemImage: "tray.full")
                        .font(.caption.weight(.semibold)).foregroundStyle(AgentControlTheme.accentText).frame(minHeight: 32)
                }.buttonStyle(.borderless).padding(.horizontal, 8)
            }
            if model.permission == .control {
                AgentQuickKeys(model: model)
                if let status { Text(status.text).font(.caption).foregroundStyle(status.warning ? AgentControlTheme.warning : AgentControlTheme.muted).lineLimit(2).textSelection(.enabled).padding(.horizontal, 8) }
                composerRow(token)
                if model.rawTyping && model.controlEnabled { rawRow(token) }
            } else {
                Label(model.sendExplanation ?? "Terminal access is view only. Change this device’s grants in Devices on a computer in your mesh.", systemImage: "eye")
                    .font(.footnote).foregroundStyle(AgentControlTheme.muted).frame(maxWidth: .infinity, minHeight: 40, alignment: .leading)
                    .padding(.horizontal, 12).background(AgentControlTheme.surface, in: RoundedRectangle(cornerRadius: 12))
            }
        }
        .padding(.horizontal, 8).padding(.top, 6).padding(.bottom, 8)
        .background(AgentControlTheme.chrome)
        .overlay(alignment: .top) { Rectangle().fill(AgentControlTheme.line).frame(height: 1) }
        .sheet(isPresented: $showRecoveries) { AgentPromptRecoveries(model: model, screen: token) }
        .photosPicker(isPresented: $showPhotos, selection: $photoItems, maxSelectionCount: 10, matching: .images)
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            photoItems = []
            attach(screen: token) {
                var files: [AgentAttachment] = []
                let date = Date()
                for (index, item) in items.enumerated() {
                    guard let data = try await item.loadTransferable(type: Data.self) else { throw AgentControlFailure(message: "This photo could not be opened.") }
                    let name = AgentAttachmentImport.photoName(at: date, index: items.count > 1 ? index + 1 : nil)
                    files.append(try await Task.detached(priority: .userInitiated) { try AgentAttachmentImport.photo(data, name: name) }.value)
                }
                return files
            }
        }
        .fileImporter(isPresented: $showFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            attach(screen: token) {
                let urls = try result.get()
                return try await Task.detached(priority: .userInitiated) { try urls.map(AgentAttachmentImport.file) }.value
            }
        }
    }
    /// Reads the picked items, then hands them to the model to upload. A cancelled picker is not an error.
    private func attach(screen token: Int, _ read: @escaping @MainActor () async throws -> [AgentAttachment]) {
        Task {
            preparing = true
            defer { preparing = false }
            do {
                let files = try await read()
                guard !files.isEmpty else { return }
                model.attach(files, screen: token)
            } catch {
                let failure = error as NSError
                if failure.domain != NSCocoaErrorDomain || failure.code != NSUserCancelledError { model.error = error.localizedDescription }
            }
        }
    }
    private var attaching: Bool {
        if preparing { return true }
        if case .uploading = model.attachState { return true }
        return false
    }
    private var status: (text: String, warning: Bool)? {
        switch model.attachState {
        case .uploading(let text): return (text, false)
        case .failed(let text): return ("Attachment failed · " + text, true)
        case .idle: break
        }
        if let outcome = model.composer.outcome {
            let text = (model.composer.deliveryUncertain ? "Delivery uncertain" : outcome.label) + (model.composer.reason.map { " · " + $0 } ?? "")
            return (text, outcome == .failed || outcome == .blocked || model.composer.deliveryUncertain)
        }
        if model.composer.pending != nil { return ("Sending…", false) }
        // Routine agent readiness (busy, dialog) is explained once there is a draft to send;
        // storage, connection and permission problems are always shown.
        if let explanation = model.sendExplanation, !model.draft.isEmpty || explanation != model.agent?.promptBlockReason {
            return (explanation, false)
        }
        return nil
    }
    private func composerRow(_ token: Int) -> some View {
        HStack(alignment: .bottom, spacing: 6) {
            if focused {
                Button { field = nil } label: {
                    Image(systemName: "keyboard.chevron.compact.down").font(.body)
                        .foregroundStyle(AgentControlTheme.muted).frame(width: 36, height: 40).contentShape(Rectangle())
                }.buttonStyle(.plain).accessibilityLabel("Hide keyboard")
            }
            Menu {
                Button("Photos", systemImage: "photo") { field = nil; model.dismissAttachError(); showPhotos = true }
                Button("Files", systemImage: "doc") { field = nil; model.dismissAttachError(); showFiles = true }
            } label: {
                Group { if attaching { ProgressView() } else { Image(systemName: "plus").font(.body.weight(.medium)) } }
                    .foregroundStyle(AgentControlTheme.muted).frame(width: 36, height: 40).contentShape(Rectangle())
            }.disabled(attaching || !model.controlEnabled).accessibilityLabel("Attach photos or files")
            TextField(
                "Message \(model.agent?.displayName ?? "agent")", text: Binding(get: { model.draft }, set: { model.editDraft($0, screen: token) }),
                axis: .vertical
            )
            .lineLimit(1...4).autocorrectionDisabled(false).focused($field, equals: .prompt)
            .padding(.horizontal, 14).padding(.vertical, 9)
            .background(AgentControlTheme.surface, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(Color.white.opacity(0.07)))
            .accessibilityLabel("Agent prompt. Return inserts a new line.")
            Button {
                // A failed send may still have reached the agent; never repeat it on one tap.
                if model.resendNeedsConfirmation { confirmResend = true } else { model.sendPrompt(screen: token) }
            } label: {
                Image(systemName: "arrow.up").font(.body.weight(.semibold))
                    .foregroundStyle(model.canSend ? AgentControlTheme.ground : Color(hex: 0x85858D))
                    .frame(width: 38, height: 38)
                    .background(model.canSend ? AgentControlTheme.accent : Color(hex: 0x303034), in: Circle())
                    .frame(width: 44, height: 44).contentShape(Rectangle())
            }.disabled(!model.canSend).accessibilityLabel("Send prompt")
        }
        .confirmationDialog("Send this prompt again?", isPresented: $confirmResend, titleVisibility: .visible) {
            Button("Send again") { model.sendPrompt(screen: token) }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The last send of this text may have reached the agent anyway. Check its terminal first so the same turn isn't submitted twice.")
        }
    }
    private func rawRow(_ token: Int) -> some View {
        HStack(spacing: 6) {
            TextField(
                "Raw text · typed without Enter",
                text: Binding(get: { model.rawText }, set: { model.editRawText($0, screen: token) }),
                axis: .vertical
            ).lineLimit(1...3).font(.system(.callout, design: .monospaced)).focused($field, equals: .raw)
                .autocorrectionDisabled().textInputAutocapitalization(.never)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(AgentControlTheme.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .accessibilityHint("Raw text goes directly to the terminal without submitting. Use the Enter key to submit.")
            Button("Type") { model.sendRaw(screen: token) }.font(.subheadline.weight(.semibold)).foregroundStyle(AgentControlTheme.ink)
                .padding(.horizontal, 14).frame(minHeight: 40).background(AgentControlTheme.raised, in: RoundedRectangle(cornerRadius: 10))
                .disabled(model.rawText.isEmpty || model.rawText.utf8.count > 65536)
        }
    }
}

/// Answering keys come first: prompts in the terminal are answered with Enter, arrows, y and n.
private struct AgentQuickKeys: View {
    @ObservedObject var model: AgentControlModel
    private static let order: [AgentQuickKey] = [.enter, .up, .down, .yes, .no, .escape, .interrupt, .tab, .left, .right]
    var body: some View {
        let token = model.screenToken
        HStack(spacing: 5) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(Self.order) { key in
                        Button {
                            model.sendKey(key, screen: token)
                        } label: {
                            Self.keyFace(Text(Self.face(key)))
                        }.buttonStyle(.plain).accessibilityLabel(key.rawValue)
                    }
                }
            }
            // Editing keys stay pinned outside the scroller so a swipe never starts a delete.
            Button { model.sendEditKey(.clearLine, screen: token) } label: { Self.keyFace(Text("clear")) }
                .buttonStyle(.plain).accessibilityLabel(AgentEditKey.clearLine.rawValue)
                .accessibilityHint("Deletes the agent's current input line.")
            RepeatingKey(enabled: model.controlEnabled) { model.sendEditKey(.backspace, screen: token) } label: {
                Self.keyFace(Image(systemName: "delete.left"))
            }
            .accessibilityLabel(AgentEditKey.backspace.rawValue)
            .accessibilityHint("Deletes one character in the agent's input. Hold to keep deleting.")
        }.disabled(!model.controlEnabled).opacity(model.controlEnabled ? 1 : 0.4)
    }
    private static func keyFace(_ face: some View) -> some View {
        face.font(.system(.footnote, design: .monospaced).weight(.medium))
            .foregroundStyle(AgentControlTheme.ink)
            .frame(minWidth: 38, minHeight: 34).padding(.horizontal, 2)
            .background(Color(hex: 0x26262A), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            // Compact key face, full 44-point hit area.
            .frame(minHeight: 44).contentShape(Rectangle())
    }
    private static func face(_ key: AgentQuickKey) -> String {
        switch key {
        case .enter: return "⏎"
        case .escape: return "esc"
        case .interrupt: return "^C"
        case .tab: return "tab"
        default: return key.label
        }
    }
}

/// Fires on touch-down, then repeats while held, like the keyboard's delete key.
private struct RepeatingKey<Label: View>: View {
    let enabled: Bool
    let action: () -> Void
    @ViewBuilder let label: () -> Label
    @State private var repeater: Task<Void, Never>?
    var body: some View {
        label()
            .onLongPressGesture(minimumDuration: 3600, maximumDistance: 30, perform: {}, onPressingChanged: { pressing in
                repeater?.cancel(); repeater = nil
                guard pressing, enabled else { return }
                action()
                repeater = Task { @MainActor in
                    try? await Task.sleep(nanoseconds: 450_000_000)
                    // Bounded so a stuck touch cannot erase an unbounded amount.
                    for count in 0..<400 {
                        guard !Task.isCancelled else { return }
                        action()
                        try? await Task.sleep(nanoseconds: count < 12 ? 90_000_000 : 40_000_000)
                    }
                }
            })
            .onDisappear { repeater?.cancel(); repeater = nil }
            .accessibilityElement(children: .ignore)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { if enabled { action() } }
    }
}

private struct AgentPromptRecoveries: View {
    @ObservedObject var model: AgentControlModel
    let screen: Int
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            List {
                ForEach(model.recoveries) { item in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(item.status).font(.caption.weight(.semibold)).foregroundStyle(item.status.contains("uncertain") ? AgentControlTheme.warning : AgentControlTheme.muted)
                        Text(item.text).font(.callout).lineLimit(4).textSelection(.enabled)
                        if let reason = item.reason { Text(reason).font(.caption).foregroundStyle(AgentControlTheme.muted) }
                        HStack(spacing: 20) {
                            Button("Recover") { model.restoreRecovery(item.id, screen: screen); dismiss() }
                                .foregroundStyle(AgentControlTheme.accentText)
                                .accessibilityHint("Append saved text below your current draft. Does not send.")
                            Button("Copy") {
                                guard model.screenToken == screen else { return }
                                UIPasteboard.general.string = item.text
                            }.foregroundStyle(AgentControlTheme.ink)
                            Spacer()
                            Button("Dismiss", role: .destructive) { model.dismissRecovery(item.id, screen: screen) }
                                .foregroundStyle(AgentControlTheme.danger)
                                .disabled(model.composer.pending?.id == item.id)
                        }.font(.callout.weight(.semibold)).buttonStyle(.borderless).frame(minHeight: 44)
                    }.padding(.vertical, 4).listRowBackground(AgentControlTheme.surface)
                }
                Section { } footer: { Text("Recover adds the text below your current draft. Nothing is sent.") }
            }
            .scrollContentBackground(.hidden).background(AgentControlTheme.ground)
            .overlay { if model.recoveries.isEmpty { ContentUnavailableView("No saved prompts", systemImage: "tray") } }
            .navigationTitle("Saved prompts").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Done") { dismiss() } } }
        }.presentationDetents([.medium, .large])
    }
}
#endif
