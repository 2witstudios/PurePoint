import SwiftUI
import UIKit
import AVFoundation
import VisionKit
import PhotosUI
import UniformTypeIdentifiers

/// Devices: this iPhone's mesh with the state of each machine, notifications, and joining a mesh from
/// an invite (C47) or leaving it.
struct ConnectionView: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    @ObservedObject private var agents: AgentControlModel
    @State private var neverAsk = PhoneNeverAsk()
    @State private var whose: WhoseAgentsState?
    @State private var joining: MeshJoinTarget?
    /// The join the scanner read; its sheet opens once the scanner's sheet has closed.
    @State private var afterScanner: MeshJoinTarget?
    init(mesh: DeviceMesh) { self.mesh = mesh; membership = mesh.membership; agents = mesh.agentControl }
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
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
                        Text(membership.membership?.meshName ?? "PurePoint").font(.title3.weight(.bold)).lineLimit(1)
                        if membership.membership != nil {
                            HStack(spacing: 6) {
                                StatusDot(color: MeshSessionCopy.tone(mesh))
                                Text(MeshSessionCopy.status(mesh)).multilineTextAlignment(.center)
                            }.font(.footnote).foregroundStyle(Theme.muted)
                        }
                        if mesh.failure != nil {
                            Button { mesh.retry(byPerson: true) } label: { Label("Try again", systemImage: "arrow.clockwise").frame(maxWidth: .infinity, minHeight: 44) }
                                .foregroundStyle(Theme.ink).background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
                                .font(.subheadline.weight(.semibold)).buttonStyle(.plain).padding(.top, 4)
                        }
                        if let notice = mesh.connection.policyNotice {
                            MeshPolicyNoticeView(notice: notice)
                                .padding(10).background(Theme.surface, in: RoundedRectangle(cornerRadius: 10))
                        }
                    }.frame(maxWidth: .infinity).accessibilityElement(children: .contain)
                }.listRowBackground(Color.clear)
                PhoneMeshSections(mesh: mesh, neverAsk: neverAsk, whose: whose, showJoin: { joining = MeshJoinTarget(invite: nil) })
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
                        Text("On a machine in your mesh, open Devices in PurePoint and show an invite, or run pu mesh invite --phone. Scan it here, or copy it and tap Paste invite.")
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
            // Joined, Home is where the machines are.
            .sheet(item: $joining, onDismiss: { if membership.membership != nil { dismiss() } }) { target in
                NavigationStack { MeshJoinView(model: membership, invite: target.invite, done: { joining = nil }) }
            }
            .onAppear { membership.resumePendingJoin() }
            .task(id: NeverAskOn(machine: connected?.id, isActive: scenePhase == .active)) {
                guard scenePhase == .active else { return }
                let machine = connected
                await neverAsk.follow(machine) { [agents] in machine.flatMap { agents.daemon(for: $0.id) } }
            }
            .task(id: NeverAskOn(machine: connected?.id, isActive: scenePhase == .active)) {
                whose = nil
                guard scenePhase == .active, let id = connected?.id else { return }
                let reading = WhoseAgentsState { [agents] request in
                    guard let client = agents.daemon(for: id) else { throw ComputerIsRelayed() }
                    return try await ReplyDeadline.within(8) { try await client.send(request) }
                }
                whose = reading
                await reading.follow()
            }
        }
    }
    private struct NeverAskOn: Equatable {
        let machine: String?
        let isActive: Bool
    }
    private var connected: AgentMachine? { agents.machines.first { agents.isConnected(to: $0.id) } }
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
        guard let text = UIPasteboard.general.string, !text.isEmpty else { scanError = "The clipboard has no text. Copy the invite on the machine, then tap Paste invite."; return }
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
                        Text("Point at the mesh invite QR on your machine").font(.subheadline).foregroundStyle(Theme.ink).padding(.bottom, 36)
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
