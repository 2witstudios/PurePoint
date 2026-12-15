#if os(iOS)
import AVFoundation
import Combine
import SwiftUI
import UIKit
import VisionKit

// The iPad's mesh (C45, C46; MESH-PHONE): joining from Add computer, the membership in Settings ›
// Devices with its key mode, and each mesh computer's agents over this iPad's own `pu-device/1`
// session. Opening their terminals over the session follows (the iPad's terminals run on daemon
// IPC over SSH today).

@MainActor final class IPadMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    /// The computer's grant for this device's terminals, from `permissions`.
    @Published private(set) var terminals: String?
    @Published private(set) var machines: [MeshDeviceMachine] = []
    @Published private(set) var loading = false
    @Published private(set) var error: String?
    private weak var channel: MeshDeviceChannel?
    private var forward: AnyCancellable?

    /// `membership` is nil for the device's own (tests give one).
    init(membership: MeshMembershipModel? = nil) {
        let membership = membership ?? MeshMembershipModel()
        self.membership = membership
        connection = MeshDeviceConnection(membership: membership)
        connection.onOpen = { [weak self] channel, _ in
            guard let self else { return }
            self.channel = channel
            Task { await self.refresh() }
        }
        connection.onEnd = { [weak self] _ in
            self?.channel = nil
            self?.loading = false
        }
        forward = connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
    }

    func open(_ computer: MeshComputer) {
        terminals = nil
        machines = []
        error = nil
        connection.open(computer)
    }

    func refresh() async {
        guard let channel, channel.isOpen else { return }
        loading = true
        defer { loading = false }
        do {
            let permissions = try await channel.request("permissions")
            let grant = ((try? JSONSerialization.jsonObject(with: permissions)) as? [String: Any])?["terminals"] as? String
            terminals = grant
            guard grant != "off" else { machines = []; return }
            let agents = try await channel.request("agents", timeout: 150)
            guard let inventory = MeshDeviceMachine.inventory(agents) else {
                error = "The computer's agent list couldn't be read. Update PurePoint on both."
                return
            }
            machines = inventory
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}

/// Settings › Devices' mesh box on the iPad.
struct MeshDevicesBox: View {
    @ObservedObject var mesh: IPadMesh
    @ObservedObject var membership: MeshMembershipModel
    @State private var showMesh = false
    @State private var showJoin = false

    init(mesh: IPadMesh) {
        self.mesh = mesh
        membership = mesh.membership
    }

    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                if let current = membership.membership {
                    HStack {
                        Text(current.meshName ?? "Member of a mesh").font(.headline)
                        Spacer()
                        Button("Open mesh…") { showMesh = true }.accessibilityIdentifier("mesh-open")
                    }
                    MeshKeyModeRow(mode: current.keyMode)
                    Text("\(current.computers.count) computer\(current.computers.count == 1 ? "" : "s") · fingerprint \(current.fingerprint)")
                        .font(.caption.monospaced()).foregroundStyle(.secondary)
                } else if membership.isJoining || membership.phase != .idle {
                    HStack {
                        Text(membership.isJoining ? "Waiting to join a mesh" : "Join ended")
                        Spacer()
                        Button("Show…") { showJoin = true }.accessibilityIdentifier("mesh-join-status")
                    }
                } else {
                    Text("Not in a mesh. To join one, choose Add computer › Join a mesh and scan the code a mesh computer shows under Add a phone or tablet.")
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    MeshKeyModeRow(mode: membership.keyMode)
                }
                if let error = membership.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            }
        } label: {
            Label("Mesh", systemImage: "point.3.connected.trianglepath.dotted")
        }
        .groupBoxStyle(SettingsGroupBoxStyle())
        .sheet(isPresented: $showMesh) {
            NavigationStack { IPadMeshScreen(mesh: mesh, membership: membership) }
                .font(.body).presentationSizing(.page)
        }
        .sheet(isPresented: $showJoin) {
            NavigationStack { MeshJoinView(model: membership, invite: nil, done: { showJoin = false }) }
        }
        .onAppear { membership.resumePendingJoin() }
    }
}

/// The mesh on the iPad: its computers, the open session, and that computer's agents.
private struct IPadMeshScreen: View {
    @ObservedObject var mesh: IPadMesh
    @ObservedObject var membership: MeshMembershipModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Form {
            if let current = membership.membership {
                if mesh.connection.computer != nil { sessionSections }
                MeshMembershipSections(model: membership, membership: current,
                                       activeComputer: mesh.connection.computer?.id, activeStatus: statusText,
                                       open: { mesh.open($0) })
            } else {
                Text("This iPad isn't in a mesh.").foregroundStyle(.secondary)
            }
        }
        .navigationTitle(membership.membership?.meshName ?? "Mesh")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Done") { mesh.connection.close(); dismiss() }.fontWeight(.semibold)
            }
        }
        .onChange(of: membership.membership == nil) { _, left in if left { dismiss() } }
    }

    @ViewBuilder private var sessionSections: some View {
        Section {
            HStack {
                Text(statusText ?? "Not connected").foregroundStyle(.secondary)
                Spacer()
                if mesh.loading { ProgressView() }
                switch mesh.connection.status {
                case .connected: Button("Refresh") { Task { await mesh.refresh() } }
                case .failed, .idle: Button("Try again") { mesh.connection.retry() }
                case .connecting: EmptyView()
                }
                Button("Close", role: .destructive) { mesh.connection.close() }
            }
            if let notice = mesh.connection.policyNotice { MeshPolicyNoticeView(notice: notice) }
            if let terminals = mesh.terminals {
                LabeledContent("Agents and terminals", value: terminals.capitalized)
            }
            if let error = mesh.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
        } header: {
            Text(mesh.connection.computer?.name ?? "Computer")
        }
        ForEach(mesh.machines) { machine in
            Section {
                if machine.agents.isEmpty {
                    Text(machine.online ? "No agents running." : machine.error ?? "Offline").foregroundStyle(.secondary)
                }
                ForEach(machine.agents) { agent in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(agent.name).lineLimit(1)
                            Text(agent.agentType).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Text(agent.phase ?? agent.state).font(.caption).foregroundStyle(.secondary)
                    }
                    .accessibilityElement(children: .combine)
                }
            } header: {
                Text("Agents on \(machine.name)")
            } footer: {
                Text("Opening these terminals from the iPad over the mesh comes next. The iPhone opens them today.")
            }
        }
    }

    private var statusText: String? {
        switch mesh.connection.status {
        case .idle: nil
        case .connecting: "Connecting over the mesh…"
        case .connected: mesh.connection.route.map { "Connected via \($0)" } ?? "Connected"
        case let .failed(message): message
        }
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
            Text("On a computer in the mesh, open Settings › Devices and choose Add a phone or tablet, then scan its code. This iPad joins with its own key, once an admin approves it.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            MeshKeyModeRow(mode: membership.keyMode)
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
        else { error = "The clipboard has no invite. Copy it on the computer, then choose Paste invite."; return }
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
