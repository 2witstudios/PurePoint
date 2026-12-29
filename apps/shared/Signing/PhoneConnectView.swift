#if os(iOS)
import SwiftUI
import UIKit

extension SigningLink {
    /// A session with `computer` for this alone: the app's own can be with another machine.
    @MainActor
    static func to(_ computer: MeshComputer, over membership: MeshMembershipModel) async throws -> SigningLink {
        let session = try await membership.open(computer)
        let client = session.client(for: computer.id)
        return SigningLink(
            ask: { request, seconds in try await ReplyDeadline.within(seconds) { try await client.send(request) } },
            close: { session.close() })
    }
}

/// thirdhand is what takes signed answers, and it takes them on Windows alone.
nonisolated enum PhoneSigns {
    /// Whether `folders`, a machine's projects and home, are a Windows PC's.
    static func on(_ folders: [String]) -> Bool { folders.contains { !$0.isEmpty && !$0.hasPrefix("/") } }

    static let title = "Answer its questions here"
    static let means = "Connect this device to thirdhand on that PC. When an agent needs your leave there, you can then allow it here with Face ID, Touch ID or your passcode."
}

/// Connecting this device to a tool on a PC, with the code to compare. It stays on while it is open:
/// the person is at the PC meanwhile.
struct PhoneConnectView: View {
    @State private var page: PhoneConnecting
    @State private var trying: Task<Void, Never>?
    @Environment(\.dismiss) private var dismiss

    init(computer: MeshComputer, membership: MeshMembershipModel, keys: any SigningKeyStore = SigningKeychain()) {
        let current = membership.membership
        let device = current.flatMap { $0.memberNames[$0.memberID] } ?? ""
        _page = State(initialValue: PhoneConnecting(
            machine: computer.id, name: computer.name, device: device, keys: keys,
            open: { try await .to(computer, over: membership) }))
    }

    var body: some View {
        NavigationStack {
            Form { content }
                .navigationTitle(page.name).navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() }.fontWeight(.semibold) }
                }
        }
        .task { await page.start() }
        .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            page.close()
            trying?.cancel()
        }
        // The PC would go on asking for a code that nobody sees any more.
        .interactiveDismissDisabled(isComparing)
        .accessibilityIdentifier("phone-connect")
    }

    private var isComparing: Bool { if case .comparing = page.phase { true } else { false } }

    @ViewBuilder private var content: some View {
        switch page.phase {
        case .opening:
            Section {
                HStack(spacing: 12) {
                    ProgressView()
                    Text(verbatim: "Asking \(page.name)…")
                }
            }
        case .failed(let why):
            Section {
                Text(verbatim: why).textSelection(.enabled)
                Button("Try Again") { run { await page.start() } }
            }
        case .choosing(let tools):
            Section("Which one is thirdhand?") {
                ForEach(tools, id: \.self) { tool in
                    Button { run { await page.choose(tool) } } label: { Text(verbatim: SignedQuestion.exactly(tool)) }
                }
            }
        case .ready(_, let code):
            if let code {
                Section {
                    Label("Connected", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
                    codeText(code)
                } footer: {
                    Text(verbatim: "\(page.name) may forget this device when thirdhand ends there. You then connect it again here.")
                }
            }
            Section {
                Text(verbatim: "1. On \(page.name), open thirdhand’s settings and press “Connect a phone”.")
                Text("2. Press Connect here. This device then shows a code of four groups.")
                Text("3. The PC asks for one group after another. Press the one that stands here. If it isn’t among them, press “None of these”.")
                Button(code == nil ? "Connect" : "Connect Again") { run { await page.connect() } }
                    .fontWeight(.semibold).accessibilityIdentifier("phone-connect-start")
            } footer: {
                if let note = page.note { Text(verbatim: note).accessibilityIdentifier("phone-connect-note") }
            }
        case .comparing(let code):
            Section {
                codeText(code)
                Text(verbatim: "\(page.name) asks for these four groups, one after another. Press the one that stands here, or “None of these” if it isn’t there. There are 5 minutes for it.")
            }
        }
    }

    private func codeText(_ code: [String]) -> some View {
        Text(verbatim: code.joined(separator: "-"))
            .font(.system(.title2, design: .monospaced).weight(.bold)).minimumScaleFactor(0.6).lineLimit(1)
            .frame(maxWidth: .infinity)
            .accessibilityLabel(code.map { $0.map(String.init).joined(separator: " ") }.joined(separator: ", "))
            .accessibilityIdentifier("phone-connect-code")
    }

    /// One at a time: a second tap, before the page shows the first one's, doesn't cancel that.
    private func run(_ work: @escaping () async -> Void) {
        guard trying == nil else { return }
        trying = Task {
            await work()
            trying = nil
        }
    }
}
#endif
