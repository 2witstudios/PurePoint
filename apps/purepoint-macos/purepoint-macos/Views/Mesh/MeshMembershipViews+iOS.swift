#if os(iOS)
import SwiftUI
import UIKit

// The iPhone's and the iPad's mesh screens (C46, C45; MESH-PHONE): joining from a scanned invite,
// the wait for an admin with the fingerprint to compare (ruling 28), and the membership with the
// mesh's computers. Each app presents them in its own Devices screen.

/// A roster name for this device: the device's name, with what a roster name can't hold replaced.
enum MeshDeviceName {
    static func suggested(_ deviceName: String = UIDevice.current.name) -> String {
        let cleaned = deviceName.unicodeScalars.map { scalar -> String in
            if scalar.properties.isWhitespace || scalar == ":" { return "-" }
            if scalar.properties.generalCategory == .control { return "" }
            return String(scalar)
        }.joined()
        let name = String(cleaned.prefix(60))
        return MeshMemberName.problem(name) == nil ? name : "device"
    }

    static func problem(_ name: String) -> String? {
        switch MeshMemberName.problem(name) {
        case nil: nil
        case .empty?: "Enter a name."
        case .reserved?: "That name is reserved. Choose another."
        case .colon?: "A name can't contain a colon."
        case .whitespace?: "A name can't contain spaces. Use a hyphen instead."
        }
    }
}

/// Joining a mesh: the name to join as, then the wait and its outcome.
struct MeshJoinView: View {
    @ObservedObject var model: MeshMembershipModel
    /// The scanned invite; nil when showing a join already under way.
    let invite: MeshInvite?
    let done: () -> Void
    @State private var name = MeshDeviceName.suggested()

    var body: some View {
        Form {
            if model.isJoining || model.phase != .idle {
                progress
            } else if let invite {
                confirm(invite)
            }
        }
        .navigationTitle("Join a mesh")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button(model.isJoining ? "Hide" : "Done") {
                    if !model.isJoining { model.acknowledge() }
                    done()
                }.fontWeight(.semibold)
            }
        }
    }

    @ViewBuilder private func confirm(_ invite: MeshInvite) -> some View {
        Section {
            LabeledContent("Machine", value: invite.name)
            LabeledContent("Mesh", value: String(invite.meshID.prefix(12)))
                .font(.system(.body, design: .monospaced))
        }
        Section {
            TextField("Name", text: $name)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .accessibilityIdentifier("mesh-join-name")
            if let problem = MeshDeviceName.problem(name) { Text(problem).font(.footnote).foregroundStyle(.red) }
        } header: { Text("Name") }
        Section {
            Button("Join") { model.join(invite: invite, name: name) }
                .fontWeight(.semibold)
                .disabled(MeshDeviceName.problem(name) != nil)
                .accessibilityIdentifier("mesh-join-submit")
        }
    }

    @ViewBuilder private var progress: some View {
        switch model.phase {
        case .idle:
            EmptyView()
        case let .dialing(redial):
            Section {
                HStack(spacing: 12) {
                    ProgressView()
                    Text(redial ? "Reconnecting to \(model.joiningComputer ?? "the machine")…"
                                : "Contacting \(model.joiningComputer ?? "the machine")…")
                }
            }
            cancelSection
        case let .pending(expiresAt, fingerprint):
            fingerprintSection(fingerprint, waitingUntil: expiresAt)
            cancelSection
        case let .waiting(seconds, fingerprint):
            if let fingerprint { fingerprintSection(fingerprint, waitingUntil: nil) }
            Section {
                Text("The connection dropped. Trying again in \(Int(seconds.rounded(.up))) s.").foregroundStyle(.secondary)
            }
            cancelSection
        case .approved:
            Section {
                Label("This device joined the mesh.", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
            }
        case let .ended(message):
            Section {
                Label { Text(message).textSelection(.enabled) } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                }
            }
        }
    }

    private func fingerprintSection(_ fingerprint: String, waitingUntil expiresAt: Int64?) -> some View {
        Section {
            VStack(spacing: 12) {
                // The Settings page's words; the iPhone doesn't compile `MachinesPage`.
                Text("Waiting for an admin to approve this \(UIDevice.current.model)").multilineTextAlignment(.center).font(.headline)
                Text(fingerprint)
                    .font(.system(size: 34, weight: .bold, design: .monospaced))
                    .textSelection(.enabled)
                    .accessibilityLabel("Fingerprint \(fingerprint.map(String.init).joined(separator: " "))")
                    .accessibilityIdentifier("mesh-join-fingerprint")
                Text("Approve on \(model.joiningComputer ?? "the machine"). Check it shows this code.")
                    .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                if let expiresAt {
                    Text("The request waits until \(Date(timeIntervalSince1970: TimeInterval(expiresAt)).formatted(date: .abbreviated, time: .shortened)).")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }.frame(maxWidth: .infinity).padding(.vertical, 8)
        }
    }

    private var cancelSection: some View {
        Section {
            Button("Cancel Request", role: .destructive) { model.cancelJoin() }
        }
    }
}

/// The membership: the mesh, this device's fingerprint, and the mesh's computers.
struct MeshMembershipSections: View {
    @ObservedObject var model: MeshMembershipModel
    let membership: MeshMembership
    /// The computer whose session is open or opening, and a line about it.
    var activeComputer: String?
    var activeStatus: String?
    let open: (MeshComputer) -> Void
    /// Home on a computer's row (MESH-ONE): its action, or nil where it has none.
    var home: (MeshComputer) -> (() -> Void)? = { _ in nil }
    @State private var confirmLeave = false

    var body: some View {
        Section {
            ForEach(membership.computers) { computer in
                HStack(spacing: 8) {
                    Button { open(computer) } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "desktopcomputer").foregroundStyle(.secondary).frame(width: 28).accessibilityHidden(true)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(computer.name).foregroundStyle(.primary).lineLimit(1)
                                if computer.id == activeComputer, let activeStatus {
                                    Text(activeStatus).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                                } else if membership.routes(to: computer.id).isEmpty {
                                    Text("Offline").font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                        }.contentShape(Rectangle()).frame(minHeight: 44)
                    }
                    .buttonStyle(.plain)
                    .disabled(membership.routes(to: computer.id).isEmpty)
                    .accessibilityIdentifier("mesh-computer-\(computer.id)")
                    if let openHome = home(computer) {
                        Button("Home", action: openHome).buttonStyle(.borderless)
                            .accessibilityIdentifier("mesh-computer-home-\(computer.id)")
                    }
                    Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.tertiary)
                        .accessibilityHidden(true)
                }
            }
            if membership.computers.isEmpty {
                Text("No machines yet.").foregroundStyle(.secondary)
            }
        } header: {
            Text(membership.meshName.map { "Mesh · \($0)" } ?? "Mesh")
        }
        Section {
            LabeledContent("Fingerprint", value: membership.fingerprint).font(.system(.body, design: .monospaced))
            LabeledContent("Policy", value: membership.policy.description)
            Button("Leave mesh", role: .destructive) { confirmLeave = true }
        } header: { Text("This device") }
        .confirmationDialog("Leave the mesh on this device?", isPresented: $confirmLeave, titleVisibility: .visible) {
            Button("Leave mesh", role: .destructive) { model.leave() }
        } message: {
            Text("You'll need a new invite to rejoin.")
        }
    }
}

/// The deferred policy nit: say plainly when a computer has a newer policy than this device.
struct MeshPolicyNoticeView: View {
    let notice: MeshPolicyNotice
    var body: some View {
        Label { Text(notice.message).font(.footnote) } icon: {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        }
        .accessibilityIdentifier("mesh-policy-notice")
    }
}
#endif
