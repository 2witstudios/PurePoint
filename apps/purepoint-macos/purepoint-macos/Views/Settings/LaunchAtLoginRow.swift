#if os(macOS)
import ServiceManagement
import SwiftUI

struct LaunchAtLoginRow: View {
    var login = LaunchAtLogin.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Launch at login", isOn: Binding(get: { login.isOn }, set: { login.choose($0) }))
            Text(
                "After this Mac restarts, you have to log in to this account before you can reach its agents from your phone and other computers. "
                    + "PurePoint has to be open for that. Agents in your projects that it paused when it quit then go on. "
                    + "After a crash or Force Quit, PurePoint opens again by itself, whether this is on or off."
            )
                .font(.caption).foregroundStyle(.secondary)
            if login.status == .requiresApproval {
                Text("macOS doesn’t open PurePoint at login until you allow it.").font(.caption)
                Button("Open Login Items…") { SMAppService.openSystemSettingsLoginItems() }
                    .buttonStyle(SettingsButtonStyle())
            }
            if let failure = login.failure {
                Text(verbatim: "That didn’t work: \(failure)").font(.caption)
                    .foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                    .accessibilityIdentifier("launch-at-login-failure")
            }
        }
        .onAppear { login.refresh() }
        // It may have been changed in System Settings meanwhile.
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            login.refresh()
        }
    }
}
#endif
