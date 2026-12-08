#if os(macOS)
import AppKit
import SwiftUI

/// Point Guard's agent options. Pairing, devices and their access live in Settings › Devices
/// (LANP-12); this links there and keeps only the network toggle that the service applies.
struct PointGuardSetupView: View {
    @ObservedObject var service: PointGuardServiceModel
    @ObservedObject var chat: PiChatModel
    /// Opens Settings › Devices; the caller closes any sheet this view is in first.
    var onOpenDevices: (() -> Void)?
    @State private var provider = ""
    @State private var model = ""
    @State private var response = ""
    @State private var workingDirectory = ""
    private var selected: PiJSONValue { service.providers.first { $0["id"].text == provider } ?? .null }
    private func flag(_ value: PiJSONValue) -> Bool { if case .bool(true) = value { return true }; return false }
    private func values(_ value: PiJSONValue) -> [PiJSONValue] { if case .array(let result) = value { return result }; return [] }
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Label(service.phase, systemImage: service.ready ? "checkmark.circle" : "circle")
                Spacer()
                if service.ready {
                    Button("Stop Point Guard") { Task { do { try await service.stop() } catch { service.error = error.localizedDescription } } }.disabled(chat.busy)
                    Button("Restart Point Guard") { Task { await service.restart(chat: chat) } }.disabled(chat.busy)
                } else {
                    Button("Start / Retry") { service.start(chat: chat) }
                }
            }
            Text("Point Guard is included with PurePoint and updated with the app. Your provider and conversations are saved on this Mac.")
                .font(.callout).foregroundStyle(.secondary)
            if let error = service.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if service.hasPendingAuthCleanup { Button("Retry pending login cancellations") { Task { await service.retryAuthCleanup() } } }
            if service.restartRequired {
                HStack {
                    Text("Setup saved. Apply when Point Guard is idle.")
                    Button("Apply and restart") { Task { await service.restart(chat: chat) } }.disabled(chat.busy)
                }
            }
                GroupBox("Working folder") {
                    HStack {
                        Text(workingDirectory.isEmpty ? service.cwd : workingDirectory).lineLimit(2).textSelection(.enabled)
                        Spacer()
                        Button("Choose…") {
                            let panel = NSOpenPanel(); panel.canChooseDirectories = true; panel.canChooseFiles = false
                            panel.allowsMultipleSelection = false
                            if panel.runModal() == .OK, let url = panel.url {
                                workingDirectory = url.path
                                Task { await service.configure(cwd: url.path) }
                            }
                        }.disabled(chat.busy)
                    }.padding(8)
                }
                GroupBox("Phones and tablets") {
                    VStack(alignment: .leading, spacing: 8) {
                        Toggle("Allow phones on this network", isOn: Binding(
                            get: { service.allowsLAN },
                            set: { allowed in Task { await service.setAllowsLAN(allowed, chat: chat) } }
                        ))
                        .toggleStyle(.switch)
                        Text(service.allowsLAN
                             ? "Phones and tablets on the same Wi-Fi or Tailscale network can reach this Mac. Turn off to allow Tailscale only."
                             : "Only phones and tablets on your Tailscale network can reach this Mac.")
                            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        if let onOpenDevices {
                            HStack {
                                Text("Add devices and choose what each may do in Devices.")
                                    .font(.callout).foregroundStyle(.secondary)
                                Spacer()
                                Button("Open Devices") { onOpenDevices() }
                            }
                        }
                    }.padding(8)
                }
            if service.ready {
                GroupBox("Provider") {
                    VStack(alignment: .leading, spacing: 10) {
                        Picker("Provider", selection: $provider) {
                            Text("Choose provider").tag("")
                            ForEach(service.providers.indices, id: \.self) { index in
                                let item = service.providers[index]
                                Text(item["name"].text ?? item["id"].text ?? "Provider").tag(item["id"].text ?? "")
                            }
                        }
                        HStack {
                            if flag(selected["oauth"]) {
                                Button("Sign in with browser") { response = ""; Task { await service.login(provider: provider, type: "oauth") } }
                            }
                            if flag(selected["apiKey"]) {
                                Button("Use API key") { response = ""; Task { await service.login(provider: provider, type: "api_key") } }
                            }
                            if flag(selected["configured"]) { Label("Credentials saved", systemImage: "checkmark.circle.fill") }
                        }.disabled(chat.busy)
                        loginInteraction
                        let models = values(selected["models"])
                        if !models.isEmpty {
                            HStack {
                                Picker("Model", selection: $model) {
                                    Text("Choose model").tag("")
                                    ForEach(models.indices, id: \.self) { index in
                                        Text(models[index]["name"].text ?? models[index]["id"].text ?? "Model").tag(models[index]["id"].text ?? "")
                                    }
                                }
                                Button("Use model") { Task { await service.selectModel(provider: provider, model: model) } }
                                    .disabled(model.isEmpty || chat.busy)
                            }
                        }
                    }.padding(8)
                }
            }
        }
        .task { service.start(chat: chat); if service.ready { await service.refresh() } }
         .onAppear { provider = service.selectedProvider; model = service.selectedModel }
        .onChange(of: provider) { _, value in
            model = value == service.selectedProvider ? service.selectedModel : ""
            response = ""
            Task {
                if provider == value, service.auth["provider"].text != value { await service.cancelLogin() }
            }
        }
        .onChange(of: service.selectedProvider) { old, value in
            if provider.isEmpty || provider == old { provider = value; model = service.selectedModel }
        }
        .onChange(of: service.selectedModel) { _, value in if provider == service.selectedProvider { model = value } }
        .onChange(of: service.auth["prompt"]["id"].text) { _, _ in response = "" }
        .onChange(of: service.auth["status"].text) { _, value in if value != "pending" { response = "" } }
    }

    @ViewBuilder private var loginInteraction: some View {
        if service.auth["provider"].text == provider, let status = service.auth["status"].text {
            if status == "complete" {
                Label(service.authMessage ?? "Sign-in complete", systemImage: "checkmark.circle.fill")
                    .foregroundStyle(.green).accessibilityAddTraits(.updatesFrequently)
                Text(service.restartRequired ? "Choose Apply and restart when Point Guard is idle to use these credentials." : "Choose a model to start chatting.")
                    .font(.callout).foregroundStyle(.secondary)
            } else {
                Text(service.authMessage ?? "Sign-in status unavailable").font(.callout).foregroundStyle(.secondary)
            }
            if status == "pending" {
                ForEach(values(service.auth["events"]).indices, id: \.self) { index in
                    let event = values(service.auth["events"])[index]
                    if let message = event["message"].text { Text(message).textSelection(.enabled) }
                    if let code = event["userCode"].text { Text("Code: " + code).font(.system(.body, design: .monospaced)).textSelection(.enabled) }
                    if let text = event["url"].text ?? event["verificationUri"].text,
                       let url = URL(string: text), url.scheme == "https" {
                        Link("Open provider sign-in", destination: url)
                    }
                    if let instructions = event["instructions"].text { Text(instructions).font(.callout) }
                }
                if let promptId = service.auth["prompt"]["id"].text {
                    let prompt = service.auth["prompt"]
                    Text(prompt["message"].text ?? "Provider response")
                    if prompt["type"].text == "select" {
                        ForEach(values(prompt["options"]).indices, id: \.self) { index in
                            let option = values(prompt["options"])[index]
                            Button(option["label"].text ?? option["id"].text ?? "Select") {
                                if let id = option["id"].text { Task { await service.respond(id) } }
                            }
                        }
                    } else {
                        HStack {
                            SecureField(prompt["placeholder"].text ?? "Response", text: $response).textFieldStyle(.roundedBorder)
                            Button("Continue") { let value = response; response = ""; Task { await service.respond(value) } }.disabled(response.isEmpty)
                        }.id(promptId)
                    }
                }
            }
            if let message = service.auth["error"].text ?? service.auth["error"]["message"].text { Text(message).foregroundStyle(.red) }
            if status == "pending" { Button("Cancel login") { response = ""; Task { await service.cancelLogin() } } }
        }
    }
}

#endif
