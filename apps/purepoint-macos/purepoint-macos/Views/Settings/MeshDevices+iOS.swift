#if os(iOS)
import AVFoundation
import SwiftUI
import UIKit
import VisionKit

// The iPad's mesh (C45, C46; MESH-PHONE): joining from Add machine, and Settings › Devices' mesh box:
// its machines, the session they are reached over (`TabletMesh`), and the membership.

/// Settings › Devices' mesh box on the iPad.
struct MeshDevicesBox: View {
    @ObservedObject var mesh: TabletMesh
    @ObservedObject var membership: MeshMembershipModel
    let machines: [MachineState]
    let showLog: (MachineState) -> Void
    @State private var showMesh = false
    @State private var showJoin = false

    init(mesh: TabletMesh, machines: [MachineState], showLog: @escaping (MachineState) -> Void) {
        self.mesh = mesh
        membership = mesh.membership
        self.machines = machines
        self.showLog = showLog
    }

    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                if let current = membership.membership {
                    HStack {
                        Text(current.meshName ?? "Member of a mesh").font(.headline)
                        Spacer()
                        if case .failed = mesh.connection.status {
                            Button("Try again") { mesh.retry(byPerson: true) }.accessibilityIdentifier("mesh-retry")
                        }
                        Button("Show mesh…") { showMesh = true }.accessibilityIdentifier("mesh-open")
                    }
                    Text(mesh.statusText)
                        .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    if let notice = mesh.connection.policyNotice { MeshPolicyNoticeView(notice: notice) }
                    ForEach(machines) { machine in
                        Divider()
                        machineRow(machine)
                    }
                } else if membership.isJoining || membership.phase != .idle {
                    HStack {
                        Text(membership.isJoining ? "Waiting to join a mesh" : "Join ended")
                        Spacer()
                        Button("Show…") { showJoin = true }.accessibilityIdentifier("mesh-join-status")
                    }
                } else {
                    Text("Not in a mesh. To join one, choose Add machine › Join a mesh and scan the code a mesh machine shows under Add a phone or tablet.")
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                if let error = membership.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            }
        } label: {
            Label("Mesh", systemImage: "point.3.connected.trianglepath.dotted")
        }
        .groupBoxStyle(SettingsGroupBoxStyle())
        .sheet(isPresented: $showMesh) {
            NavigationStack { MeshMembershipScreen(mesh: mesh, membership: membership) }
                .font(.body).presentationSizing(.page)
        }
        .sheet(isPresented: $showJoin) {
            NavigationStack { MeshJoinView(model: membership, invite: nil, done: { showJoin = false }) }
        }
    }

    private func machineRow(_ machine: MachineState) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: "desktopcomputer").foregroundStyle(.secondary).frame(width: 20).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(machine.machine.name).lineLimit(1)
                    Text(machine.state.offlineDescription ?? machine.deviceStatus)
                        .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            SSHMachineControls(machine: machine, showLog: { showLog(machine) })
        }
    }
}

/// The mesh this iPad is in: its machines, any of which can carry the session, and leaving it.
private struct MeshMembershipScreen: View {
    @ObservedObject var mesh: TabletMesh
    @ObservedObject var membership: MeshMembershipModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Form {
            if let current = membership.membership {
                MeshMembershipSections(
                    model: membership, membership: current, activeComputer: mesh.connection.computer?.id,
                    activeStatus: mesh.statusText, open: { mesh.reach($0.id) })
            } else {
                Text("This iPad isn't in a mesh.").foregroundStyle(.secondary)
            }
        }
        .navigationTitle(membership.membership?.meshName ?? "Mesh")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) { Button("Done") { dismiss() }.fontWeight(.semibold) }
        }
        .onChange(of: membership.membership == nil) { _, left in if left { dismiss() } }
    }
}

/// Add computer › Join a mesh: scan or paste a mesh computer's invite, then join.
struct MeshInviteEntry: View {
    @ObservedObject var membership: MeshMembershipModel
    let onDone: () -> Void
    @State private var showScanner = false
    @State private var requestingCamera = false
    @State private var joining: MeshInvite?
    @State private var showJoin = false
    /// An invite the scanner read; its join sheet opens once the scanner's sheet has closed.
    @State private var afterScanner: MeshInvite?
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("On a machine in the mesh, open Settings › Devices and choose Add a phone or tablet, then scan its code. This iPad joins with its own key, once an admin approves it.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if membership.membership != nil {
                Text("This iPad is already in a mesh. Leave it in Settings › Devices to join another.").foregroundStyle(.secondary)
            } else {
                HStack {
                    Button("Scan invite") { Task { await openScanner() } }
                        .disabled(requestingCamera || membership.isJoining)
                    Button("Paste invite") { paste() }.disabled(membership.isJoining)
                    if membership.isJoining { Button("Show waiting join…") { joining = nil; showJoin = true } }
                }
            }
            if let error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            HStack {
                Spacer()
                Button("Cancel") { onDone() }.keyboardShortcut(.cancelAction)
            }
        }
        .padding(20)
        .sheet(isPresented: $showScanner, onDismiss: {
            // One sheet can't present while another is dismissing; present the join after.
            if let invite = afterScanner { afterScanner = nil; accept(invite) }
        }) {
            DeviceQRScanner(title: "Scan a mesh invite") { payload in
                switch MeshInvite.parse(payload, now: Int64(Date().timeIntervalSince1970)) {
                case let .failure(refusal): return refusal.message
                case let .success(invite):
                    afterScanner = invite
                    showScanner = false
                    return nil
                }
            }
            .font(.body).macControlDefaults().presentationSizing(.page)
        }
        .sheet(isPresented: $showJoin) {
            NavigationStack {
                MeshJoinView(model: membership, invite: joining, done: {
                    showJoin = false
                    if membership.membership != nil { onDone() }
                })
            }
        }
    }

    private func accept(_ invite: MeshInvite) {
        error = nil
        membership.acknowledge()
        joining = invite
        showJoin = true
    }

    private func paste() {
        guard let text = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty,
              text.utf8.count <= 4096
        else { error = "The clipboard has no invite. Copy it on the machine, then choose Paste invite."; return }
        switch MeshInvite.parse(text, now: Int64(Date().timeIntervalSince1970)) {
        case let .failure(refusal): error = refusal.message
        case let .success(invite): accept(invite)
        }
    }

    private func openScanner() async {
        guard DataScannerViewController.isSupported else { error = "QR scanning is unavailable on this iPad. Paste the invite instead."; return }
        requestingCamera = true
        defer { requestingCamera = false }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            error = "Allow camera access for PurePoint in iPad Settings to scan the invite, or paste it."; return
        }
        guard DataScannerViewController.isAvailable else { error = "The camera is unavailable. Try again, or paste the invite."; return }
        error = nil
        showScanner = true
    }
}
#endif
