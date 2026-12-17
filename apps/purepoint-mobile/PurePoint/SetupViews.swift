import SwiftUI
import UIKit
import AVFoundation
import VisionKit
import PhotosUI
import UniformTypeIdentifiers
import PDFKit
import ImageIO


enum AttachmentImport {
    static func image(_ data: Data, name: String) throws -> ComposerAttachment {
        guard data.count <= 20 * 1024 * 1024, let source = CGImageSourceCreateWithData(data as CFData, nil) else { throw ComposerError("Choose an image smaller than 20 MB.") }
        for dimension in [1600, 1200, 800] {
            let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true, kCGImageSourceThumbnailMaxPixelSize: dimension]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { throw ComposerError("This image could not be opened.") }
            for quality in [0.8, 0.6, 0.4] {
                if let encoded = UIImage(cgImage: image).jpegData(compressionQuality: CGFloat(quality)), encoded.count <= 256 * 1024 {
                    return ComposerAttachment(id: UUID().uuidString, name: name, mimeType: "image/jpeg", data: encoded)
                }
            }
        }
        throw ComposerError("This image could not be prepared. Choose a smaller image.")
    }
    static func file(_ url: URL) throws -> ComposerAttachment {
        let access = url.startAccessingSecurityScopedResource()
        defer { if access { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.fileSizeKey, .contentTypeKey])
        guard (values.fileSize ?? Int.max) <= 20 * 1024 * 1024 else { throw ComposerError("Choose a file smaller than 20 MB.") }
        let name = String(url.lastPathComponent.prefix(120))
        if values.contentType?.conforms(to: .image) == true { return try image(Data(contentsOf: url), name: name) }
        let text: String
        if values.contentType?.conforms(to: .pdf) == true {
            guard let document = PDFDocument(url: url), document.pageCount <= 30, let extracted = document.string, !extracted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw ComposerError("Choose a PDF with selectable text and up to 30 pages. For scanned pages, attach images instead.") }
            text = extracted
        } else {
            guard (values.fileSize ?? Int.max) <= 32 * 1024, let decoded = String(data: try Data(contentsOf: url), encoding: .utf8), !decoded.contains("\0") else { throw ComposerError("Choose a UTF-8 text file smaller than 32 KiB.") }
            text = decoded
        }
        guard text.utf8.count <= 32 * 1024 else { throw ComposerError("The extracted text exceeds 32 KiB. Choose a shorter document.") }
        return ComposerAttachment(id: UUID().uuidString, name: name, mimeType: "text/plain", data: Data(text.utf8))
    }
}

/// Devices: this iPhone's mesh, its computers, and joining one from an invite (C47). The computer
/// opened here is the one whose Point Guard and agents the app shows.
struct ConnectionView: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    @ObservedObject var connection: MeshDeviceConnection
    @State private var joining: MeshJoinTarget?
    /// The join the scanner read; its sheet opens once the scanner's sheet has closed.
    @State private var afterScanner: MeshJoinTarget?
    /// Opens the launch sheet in a computer's Home (MESH-ONE); Devices closes first.
    let openHome: (AgentMachine) -> Void
    init(mesh: DeviceMesh, openHome: @escaping (AgentMachine) -> Void = { _ in }) {
        self.mesh = mesh; membership = mesh.membership; connection = mesh.connection; self.openHome = openHome
    }
    @Environment(\.dismiss) private var dismiss
    @State private var invite = ""
    @State private var showScanner = false
    @State private var requestingCamera = false
    @State private var scanError: String?
    var body: some View {
        NavigationStack {
            Form {
                Section {
                    VStack(spacing: 10) {
                        LogoRing(size: 64).padding(.top, 4)
                        Text(connection.computer?.name ?? "PurePoint").font(.title3.weight(.bold)).lineLimit(1)
                        HStack(spacing: 6) {
                            StatusDot(color: MeshSessionCopy.tone(connection.status))
                            Text(MeshSessionCopy.status(connection)).lineLimit(2).multilineTextAlignment(.center)
                        }.font(.footnote).foregroundStyle(Theme.muted)
                        if connection.computer != nil {
                            HStack(spacing: 8) {
                                if case .failed = connection.status {
                                    Button { connection.retry() } label: { Label("Try again", systemImage: "arrow.clockwise").frame(maxWidth: .infinity, minHeight: 44) }
                                        .foregroundStyle(Theme.ink).background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
                                }
                                Button(role: .destructive) { connection.close() } label: { Label("Close", systemImage: "bolt.horizontal.circle").frame(maxWidth: .infinity, minHeight: 44) }
                                    .foregroundStyle(Theme.danger).background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
                            }.font(.subheadline.weight(.semibold)).buttonStyle(.plain).padding(.top, 4)
                        }
                        if let notice = connection.policyNotice {
                            MeshPolicyNoticeView(notice: notice)
                                .padding(10).background(Theme.surface, in: RoundedRectangle(cornerRadius: 10))
                        }
                    }.frame(maxWidth: .infinity).accessibilityElement(children: .contain)
                }.listRowBackground(Color.clear)
                PhoneMeshSections(mesh: mesh, showJoin: { joining = MeshJoinTarget(invite: nil) }, openHome: openHome)
                if membership.membership != nil { PhonePushSection() }
                if membership.membership == nil {
                    Section {
                        Button { Task { await openScanner() } } label: { Label("Scan invite", systemImage: "qrcode.viewfinder").font(.body.weight(.semibold)).foregroundStyle(Theme.accentText) }
                            .disabled(requestingCamera).accessibilityIdentifier("devices-add-scan")
                        Button { pasteFromClipboard() } label: { Label("Paste invite", systemImage: "doc.on.clipboard").font(.body.weight(.medium)).foregroundStyle(Theme.ink) }
                            .accessibilityIdentifier("devices-add-paste")
                        DisclosureGroup("Enter invite manually") {
                            TextField("Invite", text: $invite, axis: .vertical).textInputAutocapitalization(.never).autocorrectionDisabled().accessibilityLabel("Mesh invite").accessibilityIdentifier("devices-add-code")
                            Button("Join") { readPasted(invite) }.accessibilityIdentifier("devices-add-submit")
                        }.tint(Theme.muted).accessibilityIdentifier("devices-add-manual")
                        if let scanError { Text(scanError).foregroundStyle(Theme.danger).textSelection(.enabled) }
                    } header: { Text("Join a mesh") } footer: {
                        Text("On a computer in your mesh, open Devices in PurePoint and show an invite, or run pu mesh device invite. Scan it here, or copy it and tap Paste invite.")
                    }.listRowBackground(Theme.surface)
                }
            }
            .scrollContentBackground(.hidden).background(Theme.ground)
            .navigationTitle("Devices").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Done") { dismiss() }.fontWeight(.semibold) } }
            .sheet(isPresented: $showScanner, onDismiss: {
                // One sheet can't present while another is dismissing; present the join after.
                if let next = afterScanner { afterScanner = nil; joining = next }
            }) {
                InviteScannerView { invite in
                    showScanner = false; accept(invite, scanned: true)
                }
            }
            .sheet(item: $joining) { target in
                NavigationStack { MeshJoinView(model: membership, invite: target.invite, done: { joining = nil }) }
            }
            .onAppear { membership.resumePendingJoin() }
            .onReceive(connection.$computer.dropFirst()) { computer in if computer != nil { dismiss() } }
        }
    }
    /// Paste and manual entry share the scanner's validation through `PhoneScan.read`.
    @MainActor private func readPasted(_ text: String) {
        switch PhoneScan.read(text) {
        case .success(let read): invite = ""; accept(read)
        case .failure(let failure): scanError = failure.message
        }
    }
    @MainActor private func accept(_ read: MeshInvite, scanned: Bool = false) {
        guard membership.membership == nil else {
            scanError = "This iPhone is already in a mesh. Leave it first to join another."
            return
        }
        scanError = nil
        // A join already under way is shown, not replaced.
        let target = MeshJoinTarget(invite: membership.isJoining ? nil : read)
        membership.acknowledge()
        if scanned { afterScanner = target } else { joining = target }
    }
    @MainActor private func pasteFromClipboard() {
        guard let text = UIPasteboard.general.string, !text.isEmpty else { scanError = "The clipboard has no text. Copy the invite on the computer, then tap Paste invite."; return }
        readPasted(text)
    }
    @MainActor private func openScanner() async {
        #if DEBUG
        // UI tests: the simulator has no camera scanner; `TestScan` stands in for it.
        if TestScan.payload != nil { showScanner = true; return }
        #endif
        guard DataScannerViewController.isSupported else { scanError = "QR scanning is unavailable on this device. Tap Paste invite or enter it manually (including in the simulator)."; return }
        requestingCamera = true
        defer { requestingCamera = false }
        let allowed = await AVCaptureDevice.requestAccess(for: .video)
        guard allowed else { scanError = "Allow camera access for PurePoint in iPhone Settings to scan, or tap Paste invite."; return }
        guard DataScannerViewController.isAvailable else { scanError = "The camera is unavailable. Try again or tap Paste invite."; return }
        showScanner = true
    }
}

private struct InviteScannerView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var error: String?
    let onScan: (MeshInvite) -> Void
    var body: some View {
        NavigationStack {
            scanner
                .ignoresSafeArea(edges: .bottom)
                .overlay {
                    VStack(spacing: 0) {
                        Spacer()
                        Viewfinder().stroke(Theme.accent, style: StrokeStyle(lineWidth: 4, lineCap: .round)).frame(width: 236, height: 236)
                        Spacer()
                        Text("Point at the mesh invite QR on your computer").font(.subheadline).foregroundStyle(Theme.ink).padding(.bottom, 36)
                    }.allowsHitTesting(false).accessibilityHidden(true)
                }
                .safeAreaInset(edge: .bottom) {
                    if let error { Text(error).font(.callout).foregroundStyle(Theme.ink).padding(20).frame(maxWidth: .infinity, alignment: .leading).background(Theme.surface) }
                }
                .navigationTitle("Scan QR code").navigationBarTitleDisplayMode(.inline)
                .toolbarBackground(Theme.ground.opacity(0.92), for: .navigationBar).toolbarBackground(.visible, for: .navigationBar)
                .toolbar { ToolbarItem(placement: .topBarTrailing) { Button("Cancel") { dismiss() } } }
        }
    }
}

extension InviteScannerView {
    @ViewBuilder fileprivate var scanner: some View {
        #if DEBUG
        if let payload = TestScan.payload {
            Button("Scan the test code") {
                switch PhoneScan.read(payload) {
                case .success(let invite): onScan(invite)
                case .failure(let failure): error = failure.message
                }
            }.accessibilityIdentifier("test-scan")
        } else {
            QRScanner(onScan: onScan, onError: { error = $0 })
        }
        #else
        QRScanner(onScan: onScan, onError: { error = $0 })
        #endif
    }
}

#if DEBUG
/// A QR payload a UI test gives in place of the camera (`PUREPOINT_TEST_SCAN`).
enum TestScan {
    static var payload: String? { ProcessInfo.processInfo.environment["PUREPOINT_TEST_SCAN"] }
}
#endif

/// Four rounded corner brackets marking where to hold the QR code.
private struct Viewfinder: Shape {
    func path(in rect: CGRect) -> Path {
        var path = Path()
        let arm: CGFloat = 40, radius: CGFloat = 14
        for (corner, dx, dy) in [(CGPoint(x: rect.minX, y: rect.minY), 1.0, 1.0), (CGPoint(x: rect.maxX, y: rect.minY), -1.0, 1.0),
                                 (CGPoint(x: rect.minX, y: rect.maxY), 1.0, -1.0), (CGPoint(x: rect.maxX, y: rect.maxY), -1.0, -1.0)] {
            path.move(to: CGPoint(x: corner.x, y: corner.y + dy * arm))
            path.addLine(to: CGPoint(x: corner.x, y: corner.y + dy * radius))
            path.addQuadCurve(to: CGPoint(x: corner.x + dx * radius, y: corner.y), control: corner)
            path.addLine(to: CGPoint(x: corner.x + dx * arm, y: corner.y))
        }
        return path
    }
}

private struct QRScanner: UIViewControllerRepresentable {
    let onScan: (MeshInvite) -> Void
    let onError: (String) -> Void
    func makeUIViewController(context: Context) -> ScannerController {
        ScannerController(onScan: onScan, onError: onError)
    }
    func updateUIViewController(_ uiViewController: ScannerController, context: Context) {}
    static func dismantleUIViewController(_ uiViewController: ScannerController, coordinator: ()) { uiViewController.scanner.stopScanning() }

    final class ScannerController: UIViewController, DataScannerViewControllerDelegate {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .accurate, recognizesMultipleItems: false, isHighFrameRateTrackingEnabled: false, isPinchToZoomEnabled: true, isGuidanceEnabled: true, isHighlightingEnabled: true)
        private let onScan: (MeshInvite) -> Void
        private let onError: (String) -> Void
        private var finished = false
        private var lastPayload: String?
        init(onScan: @escaping (MeshInvite) -> Void, onError: @escaping (String) -> Void) {
            self.onScan = onScan; self.onError = onError
            super.init(nibName: nil, bundle: nil)
        }
        required init?(coder: NSCoder) { fatalError("Not used") }
        override func viewDidLoad() {
            super.viewDidLoad()
            scanner.delegate = self
            addChild(scanner); view.addSubview(scanner.view)
            scanner.view.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([scanner.view.topAnchor.constraint(equalTo: view.topAnchor), scanner.view.bottomAnchor.constraint(equalTo: view.bottomAnchor), scanner.view.leadingAnchor.constraint(equalTo: view.leadingAnchor), scanner.view.trailingAnchor.constraint(equalTo: view.trailingAnchor)])
            scanner.didMove(toParent: self)
        }
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            do { try scanner.startScanning() } catch { onError("Could not start the camera. Close this screen and try again, or tap Paste invite.") }
        }
        override func viewWillDisappear(_ animated: Bool) { scanner.stopScanning(); super.viewWillDisappear(animated) }
        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) { read(addedItems) }
        func dataScanner(_ dataScanner: DataScannerViewController, didUpdate updatedItems: [RecognizedItem], allItems: [RecognizedItem]) { read(updatedItems) }
        func dataScanner(_ dataScanner: DataScannerViewController, didTapOn item: RecognizedItem) { read([item]) }
        func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) { onError("The camera is unavailable. Close this screen and try again, or tap Paste invite.") }
        private func read(_ items: [RecognizedItem]) {
            guard !finished else { return }
            for item in items {
                guard case .barcode(let barcode) = item, let payload = barcode.payloadStringValue, payload != lastPayload else { continue }
                lastPayload = payload
                let scan: MeshInvite
                switch PhoneScan.read(payload) {
                case .success(let read): scan = read
                case .failure(let failure): onError(failure.message); continue
                }
                finished = true; scanner.stopScanning(); onScan(scan); return
            }
        }
    }
}
/// Point Guard history, pushed over the chat. Reading a past conversation keeps it read-only until resumed.
struct ConversationView: View {
    @ObservedObject var model: ChatModel
    let selection: Int
    var closeOverlay: (() -> Void)? = nil
    @Environment(\.dismiss) private var dismiss
    @State private var confirmResume = false
    @State private var confirmNew = false
    @State private var search = ""
    var body: some View {
        // A ZStack, not a Group: Group would apply onDisappear to each branch, so switching
        // from the list to a transcript would clear `browsing` immediately.
        ZStack {
            if let history = model.browsing {
                ScrollView {
                    AgentChatTranscriptItems(
                        items: TranscriptRows.make(messages: history.messages, tools: []).flatMap(\.chatItems),
                        context: AgentChatTranscriptContext(agentName: "Point Guard"))
                        .agentChatColumn(width: AgentChatTheme.transcriptWidth)
                        .padding(.vertical, AgentChatTheme.space32)
                }
                .background(AgentChatTheme.background)
                .foregroundStyle(AgentChatTheme.textPrimary)
                    .safeAreaInset(edge: .bottom) {
                        Button(model.busy ? "Stop and resume this conversation" : "Resume this conversation") {
                            if model.busy { confirmResume = true } else { Task { await model.changeSession(to: history.sessionId, selection: selection); if model.browsing == nil { finish() } } }
                        }.buttonStyle(NeutralPrimaryButtonStyle()).disabled(!model.connected || model.demo || model.changingSession || !model.chatGrant.canSend).padding(.horizontal, 12).padding(.vertical, 10).frame(maxWidth: .infinity).background(Theme.ground.ignoresSafeArea(edges: .bottom))
                    }
            } else {
                List {
                    if model.conversations.isEmpty { ContentUnavailableView("No conversations", systemImage: "bubble.left.and.bubble.right").listRowBackground(Color.clear) }
                    ForEach(model.conversations.filter { search.isEmpty || $0.title.localizedCaseInsensitiveContains(search) }) { conversation in
                        Button { Task { await model.browse(conversation, selection: selection) } } label: {
                            HistoryRow(title: conversation.title, date: conversation.date.map { String($0.prefix(10)) }, preview: conversation.preview, current: conversation.id == model.snapshot?.sessionId)
                        }.listRowBackground(Theme.ground).listRowSeparatorTint(Theme.line)
                    }
                }
                .listStyle(.plain).scrollContentBackground(.hidden)
                .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "Find a conversation").refreshable { await model.loadConversations(selection: selection) }
                .safeAreaInset(edge: .bottom) {
                    Button {
                        if model.busy { confirmNew = true } else { Task { await model.changeSession(selection: selection); finish() } }
                    } label: { Label("New conversation", systemImage: "square.and.pencil").font(.body.weight(.semibold)).foregroundStyle(Theme.ink).frame(maxWidth: .infinity, minHeight: 50).background(Theme.surface, in: RoundedRectangle(cornerRadius: 14)) }
                        .buttonStyle(.plain).disabled(!model.connected || model.demo || model.changingSession || !model.chatGrant.canSend)
                        .padding(.horizontal, 12).padding(.vertical, 10).background(Theme.ground.ignoresSafeArea(edges: .bottom))
                }
            }
        }
        .background(Theme.ground)
        .safeAreaInset(edge: .top) { if let error = model.error { NoticeBanner(text: error).padding(.horizontal, 12).padding(.vertical, 6).background(Theme.ground) } }
        .navigationTitle(model.browsing?.title ?? "History").navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(model.browsing != nil)
        .toolbar {
            if model.browsing != nil {
                ToolbarItem(placement: .topBarLeading) {
                    Button { model.browsing = nil } label: { Image(systemName: "chevron.backward").fontWeight(.semibold) }.accessibilityLabel("Back to history")
                }
            }
        }
        .onDisappear { model.browsing = nil }
        .confirmationDialog("Stop Point Guard before starting a new conversation?", isPresented: $confirmNew, titleVisibility: .visible) {
            Button("Stop and start new", role: .destructive) { Task { await model.changeSession(stopFirst: true, selection: selection); finish() } }
            Button("Keep working", role: .cancel) {}
        } message: { Text("Queued messages remain recoverable. Delegated workers keep running.") }
        .confirmationDialog("Stop Point Guard and resume this conversation?", isPresented: $confirmResume, titleVisibility: .visible) {
            Button("Stop and resume", role: .destructive) { if let history = model.browsing { Task { await model.changeSession(to: history.sessionId, stopFirst: true, selection: selection); if model.browsing == nil { finish() } } } }
            Button("Keep working", role: .cancel) {}
        } message: { Text("Queued messages will be recoverable. Delegated workers keep running.") }
    }
    private func finish() { model.browsing = nil; if let closeOverlay { closeOverlay() } else { dismiss() } }
}
private struct HistoryRow: View {
    let title: String
    let date: String?
    let preview: String?
    let current: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(title).font(.body.weight(.semibold)).foregroundStyle(Theme.ink).lineLimit(2)
                Spacer(minLength: 4)
                if let date { Text(date).font(.caption).foregroundStyle(Theme.muted).fixedSize() }
            }
            if let preview, !preview.isEmpty { Text(preview).font(.footnote).foregroundStyle(Theme.muted).lineLimit(2) }
            if current {
                HStack(spacing: 5) { StatusDot(color: Theme.accent, size: 6); Text("Current conversation") }.font(.caption.weight(.semibold)).foregroundStyle(Theme.accentText)
            }
        }.padding(.vertical, 6).accessibilityElement(children: .combine)
    }
}
struct NeutralPrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.body.weight(.semibold))
            .foregroundStyle(Theme.ground)
            .padding(.horizontal, 18).padding(.vertical, 15).frame(maxWidth: .infinity)
            .background(Theme.accent, in: RoundedRectangle(cornerRadius: 14))
            .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.45)
    }
}
struct ExtensionDialogView: View {
    @ObservedObject var model: ChatModel
    let dialog: ExtensionDialog
    let selection: Int
    @State private var text = ""
    @State private var answering = false
    var body: some View {
        NavigationStack {
            Form {
                if let message = dialog.message, !message.isEmpty {
                    Section {
                        HStack(alignment: .top, spacing: 10) {
                            LogoRing(size: 32)
                            Text(message).textSelection(.enabled)
                        }
                    }.listRowBackground(Color.clear)
                }
                if dialog.method == "select" {
                    Section("Choose one") { ForEach(Array((dialog.options ?? []).enumerated()), id: \.offset) { index, option in
                        Button(option) {
                            if let ids = dialog.optionIds, ids.indices.contains(index) { answer(optionId: ids[index]) }
                            else if model.isSelected(selection) { model.error = "This dialog has no option ID. Refresh the conversation." }
                        }.foregroundStyle(Theme.ink).disabled(answering)
                    } }.listRowBackground(Theme.surface)
                } else if dialog.method == "confirm" {
                    Section {
                        Button("Allow") { answer(confirmed: true) }.fontWeight(.semibold).foregroundStyle(Theme.accentText)
                        Button("Decline", role: .cancel) { answer(confirmed: false) }.foregroundStyle(Theme.muted)
                    }.disabled(answering).listRowBackground(Theme.surface)
                } else {
                    Section {
                        if dialog.method == "editor" { TextEditor(text: $text).frame(minHeight: 240).scrollContentBackground(.hidden).accessibilityLabel(dialog.title ?? "Extension editor") }
                        else { TextField(dialog.placeholder ?? "Your answer", text: $text).accessibilityLabel(dialog.title ?? "Extension input") }
                        Button("Send answer") { answer(value: text) }.fontWeight(.semibold).foregroundStyle(Theme.accentText).disabled(answering)
                    }.listRowBackground(Theme.surface)
                }
            }
            .scrollContentBackground(.hidden).background(Theme.ground)
            .safeAreaInset(edge: .top) { if let error = model.error { Text(error).font(.footnote).foregroundStyle(Theme.danger).padding(12).frame(maxWidth: .infinity).background(Theme.ground) } }
            .navigationTitle(dialog.title ?? "Point Guard needs your input").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarLeading) { Button("Cancel") { answer(cancelled: true) }.disabled(answering) } }
            .onAppear { text = dialog.prefill ?? "" }
        }
    }
    private func answer(value: String? = nil, optionId: String? = nil, confirmed: Bool? = nil, cancelled: Bool = false) {
        answering = true; Task { await model.answer(dialog, value: value, optionId: optionId, confirmed: confirmed, cancelled: cancelled, selection: selection); answering = false }
    }
}
