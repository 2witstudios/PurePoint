#if os(iOS)
import SwiftUI
import UIKit

// The iPhone's and the iPad's mesh screens (C46, C45; MESH-PHONE): joining from a scanned invite,
// the wait for an admin with the fingerprint to compare (ruling 28), and the membership with its
// key mode (ruling 20) and the mesh's computers. Each app presents them in its own Devices screen.

/// The key mode, always visible where the membership is: "A" or "B2" with what it means.
struct MeshKeyModeRow: View {
    let mode: MeshKeyMode
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(mode.code)
                .font(.system(.caption, design: .monospaced).weight(.bold))
                .padding(.horizontal, 7).padding(.vertical, 3)
                .background(Color.accentColor.opacity(0.18), in: RoundedRectangle(cornerRadius: 6))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(mode.label).font(.subheadline.weight(.semibold))
                Text(mode.detail).font(.caption).foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("mesh-key-mode")
    }
}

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
            LabeledContent("Computer", value: invite.name)
            LabeledContent("Mesh", value: String(invite.meshID.prefix(12)))
                .font(.system(.body, design: .monospaced))
        } footer: {
            Text("An admin approves this device on one of the mesh's computers. Until then it can't reach any of them.")
        }
        Section {
            TextField("Name", text: $name)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .accessibilityIdentifier("mesh-join-name")
            if let problem = MeshDeviceName.problem(name) { Text(problem).font(.footnote).foregroundStyle(.red) }
        } header: { Text("Join as") } footer: {
            Text("The name the mesh shows for this device.")
        }
        Section { MeshKeyModeRow(mode: model.keyMode) } header: { Text("Key") }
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
                    Text(redial ? "Reconnecting to \(model.joiningComputer ?? "the computer")…"
                                : "Contacting \(model.joiningComputer ?? "the computer")…")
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
                if let membership = model.membership { MeshKeyModeRow(mode: membership.keyMode) }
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
                Text("Waiting for approval").font(.headline)
                Text(fingerprint)
                    .font(.system(size: 34, weight: .bold, design: .monospaced))
                    .textSelection(.enabled)
                    .accessibilityLabel("Fingerprint \(fingerprint.map(String.init).joined(separator: " "))")
                    .accessibilityIdentifier("mesh-join-fingerprint")
                Text("On \(model.joiningComputer ?? "the computer"), open Settings › Devices: under Waiting to join, approve the request showing this code, and only if the codes match.")
                    .font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                if let expiresAt {
                    Text("The request waits until \(Date(timeIntervalSince1970: TimeInterval(expiresAt)).formatted(date: .abbreviated, time: .shortened)).")
                        .font(.caption).foregroundStyle(.secondary)
                }
                MeshKeyModeRow(mode: model.keyMode).frame(maxWidth: .infinity, alignment: .leading).padding(.top, 4)
            }.frame(maxWidth: .infinity).padding(.vertical, 8)
        }
    }

    private var cancelSection: some View {
        Section {
            Button("Stop waiting", role: .destructive) { model.cancelJoin() }
        } footer: {
            Text("You can leave this screen: the request keeps waiting, and the app picks it up when it opens again.")
        }
    }
}

/// The membership: the mesh, this device's key mode and fingerprint, and the mesh's computers.
struct MeshMembershipSections: View {
    @ObservedObject var model: MeshMembershipModel
    let membership: MeshMembership
    /// The computer whose session is open or opening, and a line about it.
    var activeComputer: String?
    var activeStatus: String?
    let open: (MeshComputer) -> Void
    @State private var confirmLeave = false

    var body: some View {
        Section {
            ForEach(membership.computers) { computer in
                Button { open(computer) } label: {
                    HStack(spacing: 12) {
                        Image(systemName: "desktopcomputer").foregroundStyle(.secondary).frame(width: 28).accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(computer.name).foregroundStyle(.primary).lineLimit(1)
                            if computer.id == activeComputer, let activeStatus {
                                Text(activeStatus).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                            } else if membership.routes(to: computer.id).isEmpty {
                                Text("No address known: needs a hub").font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        Spacer()
                        Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.tertiary)
                    }.contentShape(Rectangle()).frame(minHeight: 44)
                }
                .buttonStyle(.plain)
                .disabled(membership.routes(to: computer.id).isEmpty)
                .accessibilityIdentifier("mesh-computer-\(computer.id)")
            }
            if membership.computers.isEmpty {
                Text("The mesh's policy lists no computers this device can reach.").foregroundStyle(.secondary)
            }
        } header: {
            Text(membership.meshName.map { "Mesh · \($0)" } ?? "Mesh")
        } footer: {
            Text("Terminals over the mesh use this device's own certificate. Point Guard chat stays on the computers paired above.")
        }
        Section {
            MeshKeyModeRow(mode: membership.keyMode)
            LabeledContent("Fingerprint", value: membership.fingerprint).font(.system(.body, design: .monospaced))
            LabeledContent("Policy", value: "v\(membership.policyVersion)")
            Button("Leave mesh", role: .destructive) { confirmLeave = true }
        } header: { Text("This device") }
        .confirmationDialog("Leave the mesh on this device?", isPresented: $confirmLeave, titleVisibility: .visible) {
            Button("Leave mesh", role: .destructive) { model.leave() }
        } message: {
            Text("This device forgets its mesh key and certificate. Remove it from the roster on a computer too. Joining again needs a new invite.")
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
