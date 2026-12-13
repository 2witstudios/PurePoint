#if os(macOS)
import AppKit
import CoreImage.CIFilterBuiltins
import SwiftUI

/// Add device (LANP-12), from Settings › Devices and the sidebar footer: pair a phone or
/// tablet with a one-time QR or code, or add a computer over SSH with the Add Machine flow
/// as it is.
struct AddDeviceSheet: View {
    enum Method: String, CaseIterable, Identifiable {
        case code, ssh
        var id: String { rawValue }
        var title: String {
            switch self {
            case .code: "Phone or tablet"
            case .ssh: "Computer over SSH"
            }
        }
    }

    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var method: Method

    init(method: Method = .code) {
        _method = State(initialValue: method)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Add device").font(.title3.weight(.semibold))
                Picker("Add", selection: $method) {
                    ForEach(Method.allCases) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden()
                .accessibilityIdentifier("add-device-method")
            }
            .padding([.horizontal, .top], 20)
            switch method {
            case .code:
                DevicePairingCodeView(service: appState.pointGuardService, chat: appState.pointGuardChat) { dismiss() }
            case .ssh:
                AddMachineSheet()
            }
        }
        .frame(width: 460)
    }
}

/// A one-time pairing code for a phone or tablet: QR to scan, or text to copy and paste or
/// type. Each code adds one device and carries every route this Mac listens on.
struct DevicePairingCodeView: View {
    @ObservedObject var service: PointGuardServiceModel
    let chat: PiChatModel
    let onDone: () -> Void
    @State private var copied = false

    var body: some View {
        VStack(spacing: 14) {
            Text("On your iPhone or iPad, open PurePoint, go to Devices and choose Add computer. Scan this code, or paste or type it. Both devices must be on the same Wi-Fi or Tailscale network.")
                .font(.callout).fixedSize(horizontal: false, vertical: true)
            if service.enrollmentStatus == "consumed" {
                Label("Device added", systemImage: "checkmark.circle.fill")
            } else if let payload = service.enrollment["payload"].text, let image = qr(payload) {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    let expired = expiry.map { context.date >= $0 } ?? true
                    if expired { Text("This code has expired. Choose New code.") }
                    else {
                        Image(nsImage: image).interpolation(.none).resizable().frame(width: 240, height: 240)
                            .padding(14).background(.white)
                            .accessibilityLabel("Pairing QR code")
                        Text("One-time code · expires " + (expiry?.formatted(date: .omitted, time: .standard) ?? "soon"))
                            .font(.callout).foregroundStyle(.secondary)
                        Button(copied ? "Copied" : "Copy code") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(DevicePairingText.text(payload: payload), forType: .string)
                            copied = true
                        }
                        .help("Copy the code to paste or type on your phone or tablet")
                        // The same code as text, to read or type when the phone can't scan.
                        Text(DevicePairingText.text(payload: payload))
                            .font(.caption.monospaced()).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .accessibilityLabel("Pairing code text")
                    }
                }
            } else {
                Text(service.error ?? (service.ready ? "Preparing a one-time pairing code…" : "Starting Point Guard…"))
                    .textSelection(.enabled)
            }
            if let routes = DeviceRoute.summary(for: service.endpoints) {
                Text("Reachable over " + routes).font(.caption).foregroundStyle(.secondary)
            }
            Text("Each code adds one device. Change access or remove devices in Settings › Devices.")
                .font(.caption).foregroundStyle(.secondary)
            HStack {
                Spacer()
                if service.hasPendingEnrollmentCleanup { Button("Retry revocation") { Task { await service.retryEnrollmentCleanup() } } }
                Button("New code") { copied = false; Task { await service.closeEnrollment(); await service.createPairingCode() } }
                Button("Done") { onDone() }.keyboardShortcut(.cancelAction)
            }
        }
        .multilineTextAlignment(.center)
        .padding(20)
        .frame(maxWidth: .infinity)
        // A stopped service is started here; the code is created once it is ready.
        .task {
            service.error = nil; service.start(chat: chat)
            if service.ready { await service.createPairingCode() }
        }
        .onChange(of: service.ready) { _, ready in
            if ready { Task { await service.createPairingCode() } }
        }
        .task(id: service.enrollment["enrollmentId"].text) {
            copied = false
            while !Task.isCancelled && service.enrollmentStatus == "pending" {
                await service.refreshEnrollment()
                try? await Task.sleep(for: .seconds(1))
            }
        }
        .onDisappear { Task { await service.closeEnrollment(); await service.refresh() } }
    }

    private var expiry: Date? {
        if case .number(let milliseconds) = service.enrollment["expiresAt"] { return Date(timeIntervalSince1970: milliseconds / 1000) }
        return nil
    }

    private func qr(_ payload: String) -> NSImage? {
        let filter = CIFilter.qrCodeGenerator(); filter.message = Data(payload.utf8); filter.correctionLevel = "M"
        guard let output = filter.outputImage,
              let image = CIContext().createCGImage(output.transformed(by: CGAffineTransform(scaleX: 8, y: 8)), from: output.extent.applying(CGAffineTransform(scaleX: 8, y: 8))) else { return nil }
        return NSImage(cgImage: image, size: NSSize(width: image.width, height: image.height))
    }
}
#endif
