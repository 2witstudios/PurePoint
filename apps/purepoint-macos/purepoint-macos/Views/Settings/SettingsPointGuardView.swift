import SwiftUI

struct SettingsPointGuardView: View {
    @Environment(AppState.self) private var appState

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            Text("Point Guard")
                .font(.system(size: 18, weight: .semibold))

            // Agent options only; devices and their access are in Settings › Devices (LANP-12/13).
            #if os(macOS)
            PointGuardBackendSettings(service: appState.pointGuardService)
            PointGuardSetupView(
                service: appState.pointGuardService, chat: appState.pointGuardChat,
                onOpenDevices: { appState.openSettings(.devices) }
            )
            #else
            // The iPad uses a Mac's Point Guard instead of hosting one (IPAD-011).
            PointGuardSetupView(chat: appState.pointGuardChat, onOpenDevices: { appState.openSettings(.devices) })
            #endif

        }
    }
}

#if os(macOS)
private struct PointGuardBackendSettings: View {
    @ObservedObject var service: PointGuardServiceModel
    @State private var backend: Backend = .native
    @State private var path = ""
    @State private var arguments = ""
    @State private var error: String?
    @State private var loaded = false
    @State private var saving = false

    private enum Backend: String, CaseIterable, Identifiable {
        case native, pi, claude, custom
        var id: String { rawValue }
        var label: String {
            switch self {
            case .native: "Pi"
            case .pi: "Pi (ACP)"
            case .claude: "Claude Code (ACP)"
            case .custom: "Custom ACP agent"
            }
        }
        var summary: String {
            switch self {
            case .native: "Use the bundled Pi runtime and its saved conversations."
            case .pi: "Choose the installed Pi ACP adapter executable, such as pi-acp from @rivet-dev/pi-acp."
            case .claude: "Choose the installed claude-agent-acp executable from @agentclientprotocol/claude-agent-acp."
            case .custom: "Choose a local Agent Client Protocol v1 stdio executable. Sign in with its own setup tools."
            }
        }
    }

    var body: some View {
        if service.ready {
            VStack(alignment: .leading, spacing: 8) {
                Picker("Chat backend", selection: $backend) {
                    ForEach(Backend.allCases) { Text($0.label).tag($0) }
                }
                if backend != .native {
                    TextField("Absolute adapter path", text: $path)
                    TextField("Arguments, one per line", text: $arguments, axis: .vertical)
                }
                Text(backend.summary).font(.caption).foregroundStyle(.secondary)
                Button(saving ? "Applying…" : "Apply backend") { Task { await save() } }
                    .disabled(backend != .native && path.isEmpty)
                if let error { Text(error).font(.caption).foregroundStyle(.red).textSelection(.enabled) }
            }
            .disabled(!loaded || saving)
            .task { await load() }
        }
    }

    private func load() async {
        do {
            let selection = try await service.request("backend.get")["backend"]
            backend = selection["kind"].text.flatMap(Backend.init(rawValue:)) ?? .native
            path = selection["command"].text ?? ""
            arguments = selection["args"].strings.joined(separator: "\n")
            loaded = true
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func save() async {
        saving = true
        error = nil
        defer { saving = false }
        do {
            _ = try await service.request("backend.configure", fields: [
                "kind": .string(backend.rawValue), "command": .string(path.trimmingCharacters(in: .whitespaces)),
                "args": .array(arguments.split(separator: "\n").map { .string(String($0)) }),
            ])
        } catch {
            self.error = error.localizedDescription
        }
    }
}
#endif
