import SwiftUI

#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// A browser pane: a live view of one of the project's tabs in the browser of its machine
/// (this Mac, or another machine), which runs headless and is shared by every project there.
/// Agents drive the same tab with `pu browser`; "Take Control" stops them until the person hands it back.
struct BrowserPaneView: View {
    let onFocus: () -> Void
    /// The machine whose browser this shows; a sign-in window can only open on this one.
    private let host: BrowserHost
    @State private var session: BrowserSession
    @State private var address = ""
    @FocusState private var addressFocused: Bool
    /// The sign-in banner the person closed; it returns for another site.
    @State private var dismissedSignIn: String?
    private let startsBlank: Bool
    @Environment(AppState.self) private var appState

    init(
        workspaceId: String, surfaceId: Int, client: DaemonClient, projectRoot: String, tabId: String?, url: String?,
        registry: WorkspaceRegistry, isLocal: Bool = false, machineName: String? = nil,
        onFocus: @escaping () -> Void
    ) {
        self.onFocus = onFocus
        #if os(macOS)
        self.host = isLocal ? .here : .machine(machineName)
        #else
        self.host = .machine(machineName)
        #endif
        self.startsBlank = tabId == nil && url == nil
        _session = State(
            initialValue: BrowserSession(
                client: client, projectRoot: projectRoot, tabId: tabId, url: url,
                onTabChange: { [weak registry] tabId, url in
                    registry?.updateBrowser(workspaceId: workspaceId, surfaceId: surfaceId, tabId: tabId, url: url)
                }))
        _address = State(initialValue: BrowserAddress.fieldText(for: url))
    }

    var body: some View {
        VStack(spacing: 0) {
            toolbar
            Divider()
            ZStack(alignment: .top) {
                BrowserCanvas(
                    image: session.frame,
                    cssSize: session.frameSize,
                    onInput: { session.input($0) },
                    onResize: { session.resize(width: $0, height: $1, scale: $2) },
                    onCopy: { session.copySelection() },
                    onFocus: {
                        addressFocused = false
                        onFocus()
                    }
                )
                .background(Color.white)
                overlay
                if let signingIn = session.tab?.signingIn(on: host) {
                    signingInBanner(signingIn.text, canFinish: signingIn.canFinish)
                } else if let tab = session.tab, let text = tab.signInNotice(on: host, dismissed: dismissedSignIn) {
                    signInNeededBanner(text) { dismissedSignIn = tab.signInNeeded?.dismissalKey }
                }
                if let notice = session.notice {
                    Text(notice)
                        .font(.callout)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(.regularMaterial, in: Capsule())
                        .padding(.top, 8)
                        .transition(.opacity)
                }
            }
        }
        .onAppear {
            session.copy = { BrowserPaneView.copyToClipboard($0) }
            session.start()
            if startsBlank, !appState.isWorkspaceCovered { addressFocused = true }
        }
        .onDisappear { session.stop() }
        .onChange(of: session.tab?.url) { _, url in
            if !addressFocused { address = BrowserAddress.fieldText(for: url) }
        }
    }

    // MARK: - Toolbar

    private var toolbar: some View {
        HStack(spacing: 6) {
            Button(action: session.goBack) { Image(systemName: "chevron.left") }
                .disabled(!(session.tab?.canGoBack ?? false))
                .help("Back")
            Button(action: session.goForward) { Image(systemName: "chevron.right") }
                .disabled(!(session.tab?.canGoForward ?? false))
                .help("Forward")
            Button(action: session.reload) {
                if session.tab?.loading == true {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: "arrow.clockwise")
                }
            }
            .help("Reload")

            TextField("Address, e.g. localhost:3000", text: $address)
                .textFieldStyle(.roundedBorder)
                .focused($addressFocused)
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .keyboardType(.URL)
                #endif
                .onSubmit {
                    session.navigate(to: address)
                    addressFocused = false
                }

            if host == .here && session.tab?.isSigningIn != true {
                Button(action: session.signIn) { Image(systemName: "person.badge.key") }
                    .help("Sign in to this site in a browser window, with Google, a passkey or a password manager")
                    .disabled(session.phase != .live)
            }

            driverControl
        }
        .buttonStyle(.borderless)
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
    }

    @ViewBuilder
    private var driverControl: some View {
        if session.isHumanDriving {
            Button {
                session.setHumanDriving(false)
            } label: {
                Label("Hand Back", systemImage: "person.fill")
            }
            .help("You are driving; agents' browser actions wait. Hand the tab back to them.")
        } else {
            Button {
                session.setHumanDriving(true)
            } label: {
                Label("Take Control", systemImage: "hand.raised")
            }
            .help("Stop agents from acting in this tab until you hand it back.")
        }
    }

    /// A sign-in window is open on the machine; agents wait.
    private func signingInBanner(_ text: String, canFinish: Bool) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "person.badge.key").foregroundStyle(.secondary)
            Text(text)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
            if canFinish { Button("Done", action: session.finishSignIn) }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(.bar)
        .overlay(alignment: .bottom) { Divider() }
    }

    // MARK: - States

    @ViewBuilder
    private var overlay: some View {
        switch session.phase {
        case .connecting where session.frame == nil:
            ProgressView("Connecting to the browser…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .closed:
            message("This browser tab was closed.", action: "Reopen", perform: session.reopen)
        case .failed(let reason):
            message(reason, action: "Try Again", perform: session.reopen)
        default:
            EmptyView()
        }
    }

    /// This page can only be signed in to in a browser window. On its machine the banner opens
    /// it; elsewhere it says where to go, since the window would open on that machine's screen.
    private func signInNeededBanner(_ text: String, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "key")
                .foregroundStyle(.secondary)
            Text(text)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
            if host == .here {
                Button("Sign In…", action: session.signIn)
                    .disabled(session.phase != .live)
            }
            Button(action: dismiss) { Image(systemName: "xmark") }
                .buttonStyle(.borderless)
                .help("Dismiss")
                .accessibilityLabel("Dismiss")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(.bar)
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
    }

    private func message(_ text: String, action: String, perform: @escaping () -> Void) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "globe").font(.system(size: 28)).foregroundStyle(.tertiary)
            Text(text)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
                .frame(maxWidth: 360)
            Button(action, action: perform).buttonStyle(.bordered)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.background)
    }

    static func copyToClipboard(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }
}
