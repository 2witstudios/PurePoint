#if os(iOS)
import AVFoundation
import SwiftUI
import UIKit
import VisionKit

/// Add computer on the iPad (LANP-13), from Settings › Devices and the sidebar footer: pair a
/// Mac by scanning, pasting or typing its one-time code, or add any computer over SSH with the
/// Add Machine flow as it is (REQ-IPAD-029, 030, 032).
struct AddDeviceSheet: View {
    enum Method: String, CaseIterable, Identifiable {
        case code, mesh, ssh
        var id: String { rawValue }
        var title: String {
            switch self {
            case .code: "Mac with a code"
            case .mesh: "Join a mesh"
            case .ssh: "Computer over SSH"
            }
        }
    }

    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var method: Method
    private let sshFlow: AddMachineFlow?

    /// `sshFlow` is given when something else already drives Add Machine (the DEBUG launch argument).
    init(method: Method = .code, sshFlow: AddMachineFlow? = nil) {
        _method = State(initialValue: method)
        self.sshFlow = sshFlow
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Add computer").font(.title3.weight(.semibold))
                Picker("Add", selection: $method) {
                    ForEach(Method.allCases) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden()
                .accessibilityIdentifier("add-device-method")
            }
            .padding([.horizontal, .top], 20)
            switch method {
            case .code:
                MacPairingCodeEntry(chat: appState.pointGuardChat) { dismiss() }
            case .mesh:
                MeshInviteEntry(membership: appState.deviceMesh.membership) { dismiss() }
            case .ssh:
                AddMachineSheet(flow: sshFlow)
            }
        }
        .frame(width: 460)
        // Presented as a sheet, which does not inherit the root's Mac control defaults.
        .presentedControlDefaults()
    }
}

/// Scan, paste or type a Mac's one-time pairing code (the QR from Add device on the Mac).
private struct MacPairingCodeEntry: View {
    @ObservedObject var chat: PiChatModel
    let onDone: () -> Void
    @State private var showScanner = false
    @State private var requestingCamera = false
    @State private var typedCode = ""
    @State private var awaitingPair = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("On your Mac, open Settings › Devices and choose Add device. Both devices must be on the same Wi-Fi or Tailscale network.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                Button("Scan QR code") { Task { await openScanner() } }
                    .disabled(requestingCamera || chat.pairing)
                Button("Paste code") { pasteFromClipboard() }
                    .disabled(chat.pairing)
            }
            HStack {
                TextField("Type the code: purepoint-pair:…", text: $typedCode).textFieldStyle(.roundedBorder)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityLabel("Pairing code")
                    .onSubmit { pair(typedCode) }
                Button("Pair") { pair(typedCode) }.disabled(chat.pairing || typedCode.isEmpty)
            }
            if chat.pairing {
                HStack {
                    ProgressView().controlSize(.small)
                    Text("Pairing with your Mac…")
                    Spacer()
                    Button("Cancel pairing") { awaitingPair = false; chat.cancelPairing() }
                }
            }
            if let error = chat.pairingError { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            HStack {
                Spacer()
                Button("Cancel") { chat.cancelPairing(); onDone() }.keyboardShortcut(.cancelAction)
            }
        }
        .padding(20)
        // Only a pairing that saved the Mac closes the sheet, including a re-pair that leaves
        // `pairedMacs` unchanged. A failure or a cancel (also by backgrounding) keeps it open.
        .onChange(of: chat.pairingCompletions) { _, _ in
            if awaitingPair { awaitingPair = false; onDone() }
        }
        // Switching to SSH or dismissing the sheet ends a pairing started here, so it cannot
        // save and activate a Mac after the sheet is gone. Success clears `awaitingPair` first.
        .onDisappear {
            if awaitingPair { awaitingPair = false; chat.cancelPairing() }
        }
        .sheet(isPresented: $showScanner) {
            DeviceQRScanner(title: "Pair with your Mac") { payload in
                guard let code = PiEnrollmentCode.parse(DevicePairingText.json(from: payload)) else {
                    return "This code is expired or unsupported. On your Mac, choose Add device in Settings › Devices for a new code."
                }
                showScanner = false; start(code)
                return nil
            }
            // The camera has no content size, so a fitted sheet collapses it to a sliver; give it a page.
            .font(.body).macControlDefaults().presentationSizing(.page)
        }
    }

    private func start(_ code: PiEnrollmentCode) {
        awaitingPair = true
        chat.pair(code)
    }

    /// Paste and typing share the scanner's validation; the text form's prefix is optional.
    private func pair(_ text: String) {
        guard let code = PiEnrollmentCode.parse(DevicePairingText.json(from: text)) else {
            chat.pairingError = "Paste or type the whole current code from Add device on your Mac. Codes expire after a few minutes."
            return
        }
        typedCode = ""
        start(code)
    }

    private func pasteFromClipboard() {
        guard let text = UIPasteboard.general.string, !text.isEmpty else {
            chat.pairingError = "The clipboard has no text. Copy the code on your Mac, then choose Paste code."
            return
        }
        pair(text)
    }

    private func openScanner() async {
        guard DataScannerViewController.isSupported else {
            chat.pairingError = "QR scanning is unavailable on this iPad. Paste or type the code instead."; return
        }
        requestingCamera = true
        defer { requestingCamera = false }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            chat.pairingError = "Allow camera access for PurePoint in iPad Settings to scan your Mac's QR code, or paste the code."; return
        }
        guard DataScannerViewController.isAvailable else {
            chat.pairingError = "The camera is unavailable. Try again, or paste the code."; return
        }
        chat.pairingError = nil
        showScanner = true
    }
}
#endif
