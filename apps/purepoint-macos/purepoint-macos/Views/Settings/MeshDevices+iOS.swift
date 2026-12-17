#if os(iOS)
import AVFoundation
import Combine
import SwiftUI
import UIKit
import VisionKit

// The iPad's mesh (C45, C46; MESH-PHONE, MESH-ONE): joining from Add computer, the membership in
// Settings › Devices, and every mesh computer's agents and terminals over this iPad's own
// `pu-device/1` sessions, one per computer, on the same `DeviceMesh` and agent screens as the iPhone.

/// Settings › Devices' mesh box on the iPad.
struct MeshDevicesBox: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    @State private var showMesh = false
    @State private var showJoin = false

    init(mesh: DeviceMesh) {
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
    }
}

/// The mesh on the iPad: how each of its computers is connected, and every computer's agents
/// (MESH-ONE: the iPad is connected to all of them at once).
private struct IPadMeshScreen: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    @State private var showAgent = false
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Form {
            if let current = membership.membership {
                ForEach(mesh.connections) { connection in
                    if let agents = mesh.model(for: MeshDeviceConnection.host(mesh: current.meshID, computer: connection.id)) {
                        IPadComputerSections(connection: connection, agents: agents) { machine, agent in
                            mesh.open(machine.on(agents.bridgeIdentity), agent)
                            showAgent = true
                        }
                    }
                }
                MeshMembershipSections(model: membership, membership: current,
                                       status: { mesh.connection(for: MeshDeviceConnection.host(mesh: current.meshID, computer: $0.id))?.statusLine })
            } else {
                Text("This iPad isn't in a mesh.").foregroundStyle(.secondary)
            }
        }
        .navigationTitle(membership.membership?.meshName ?? "Mesh")
        .navigationBarTitleDisplayMode(.inline)
        .navigationDestination(isPresented: $showAgent) {
            if let active = mesh.active { IPadMeshAgentScreen(model: active) }
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Done") { dismiss() }.fontWeight(.semibold)
            }
        }
        .onAppear { mesh.setInventoryVisible(true) }
        .onDisappear { mesh.setInventoryVisible(false) }
        .onChange(of: membership.membership == nil) { _, left in if left { dismiss() } }
    }
}

/// One computer's session and its agents.
private struct IPadComputerSections: View {
    @ObservedObject var connection: MeshDeviceConnection
    @ObservedObject var agents: AgentControlModel
    let open: (AgentMachine, ControlledAgent) -> Void

    var body: some View {
        Section {
            HStack {
                Text(statusText ?? "Not connected").foregroundStyle(.secondary)
                Spacer()
                if agents.loading { ProgressView() }
                switch connection.status {
                case .connected: Button("Refresh") { Task { await agents.refresh() } }
                case .failed, .idle: Button("Try again") { connection.retry() }
                case .connecting: EmptyView()
                }
            }
            if let notice = connection.policyNotice { MeshPolicyNoticeView(notice: notice) }
            if agents.connected {
                LabeledContent("Agents and terminals", value: agents.permission.rawValue.capitalized)
            }
            if let error = agents.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
        } header: {
            Text(connection.computer.name)
        }
        ForEach(agents.machines) { machine in
            Section {
                if machine.agents.isEmpty {
                    Text(machine.online ? "No agents running." : machine.error ?? "Offline").foregroundStyle(.secondary)
                }
                ForEach(machine.agents) { agent in agentRow(agent, on: machine) }
            } header: {
                Text("Agents on \(machine.name)")
            }
        }
    }

    private func agentRow(_ agent: ControlledAgent, on machine: AgentMachine) -> some View {
        let opens = agents.connected && machine.online && agents.permission != .off && !agent.isChat
        return Button {
            open(machine, agent)
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(agent.displayName).lineLimit(1)
                    Text(agent.isChat ? "Chat agents open on the computer or iPhone" : agent.agentType)
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Text(agent.phase ?? agent.state).font(.caption).foregroundStyle(.secondary)
                if opens { Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary) }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!opens)
        .accessibilityIdentifier("mesh-agent-\(agent.id)")
    }

    private var statusText: String? {
        switch connection.status {
        case .idle: nil
        case .connecting: "Connecting over the mesh…"
        case .connected: connection.route.map { "Connected via \($0)" } ?? "Connected"
        case let .failed(message): message
        }
    }
}

/// One agent's terminal over the mesh session: the iPhone's agent terminal screen.
private struct IPadMeshAgentScreen: View {
    @ObservedObject var model: AgentControlModel
    @State private var visible = false
    @State private var mountedScreen: Int?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        AgentControlView(model: model, screen: model.screenToken)
            .navigationTitle(model.agent?.displayName ?? "Agent")
            .navigationBarTitleDisplayMode(.inline)
            .onAppear {
                visible = true
                mountedScreen = model.screenToken
            }
            .onChange(of: model.screenToken) { _, token in
                if visible, model.selected != nil { mountedScreen = token }
            }
            .onDisappear {
                visible = false
                if let mountedScreen { model.closeScreen(screen: mountedScreen) }
                mountedScreen = nil
            }
            // Losing the selection (permission off, session closed, agent stopped) returns to the list.
            .onChange(of: model.selected) { _, selected in if selected == nil && visible { dismiss() } }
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
