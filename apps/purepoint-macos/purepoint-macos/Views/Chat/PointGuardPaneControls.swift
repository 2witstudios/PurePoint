import SwiftUI
#if os(iOS)
import UIKit
#endif

/// Connection controls live in the standard tab strip; history controls stay in the sidebar.
struct PointGuardPaneControls: View {
    @ObservedObject var model: PiChatModel
    @Environment(AppState.self) private var appState
    @State private var showSetup = false

    var body: some View {
        HStack(spacing: 6) {
            Group {
                if model.busy {
                    TypingDots(diameter: 3, spacing: 1.5)
                } else {
                    Circle().fill(model.connected ? Color.green : Color.secondary).frame(width: 6, height: 6)
                }
            }
            .frame(width: 12)
            .help(model.connectionStatus)
            .accessibilityLabel(model.busy ? "Point Guard is working" : model.connectionStatus)
            Menu {
                // Computers and access live in Settings › Devices.
                Button("Devices…") { appState.openSettings(.devices) }
                Button("Setup") { showSetup = true }
                #if os(macOS)
                // The iPad's session is its mesh's, opened and ended in Devices.
                Divider()
                Button(model.connected ? "Disconnect" : "Connect") {
                    if model.connected { model.disconnect() } else { model.connect() }
                }
                #endif
            } label: {
                Image(systemName: "ellipsis").frame(width: 24, height: 22)
            }
            .menuStyle(.borderlessButton).fixedSize()
            .accessibilityLabel("Point Guard options")
        }
        .buttonStyle(.plain).foregroundStyle(.secondary)
        #if os(iOS) && DEBUG
        .onAppear { if DebugLaunchArguments.current.pointGuardSetup { showSetup = true } }
        #endif
        .sheet(isPresented: $showSetup) {
            VStack(spacing: 0) {
                HStack {
                    Text("Point Guard setup").font(.headline)
                    Spacer()
                    Button("Done") { showSetup = false }.keyboardShortcut(.cancelAction)
                }.padding()
                Divider()
                ScrollView {
                    #if os(macOS)
                    PointGuardSetupView(
                        service: appState.pointGuardService, chat: model, onOpenDevices: openDevices
                    ).padding(24)
                    #else
                    PointGuardSetupView(chat: model, onOpenDevices: openDevices).padding(24)
                    #endif
                }
            }.frame(width: 620, height: 650)
            .presentedControlDefaults()
            #if os(iOS)
            // The strip forces a dark scheme; the sheet follows the window like a Mac sheet window.
            .environment(\.colorScheme, Self.windowColorScheme)
            #endif
        }
    }

    private func openDevices() {
        showSetup = false
        appState.openSettings(.devices)
    }

    #if os(iOS)
    private static var windowColorScheme: ColorScheme {
        let style = UIApplication.shared.connectedScenes.lazy
            .compactMap { ($0 as? UIWindowScene)?.traitCollection.userInterfaceStyle }.first
        return style == .dark ? .dark : .light
    }
    #endif
}
