import SwiftUI

#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// A browser pane: a live view of a tab of the project's browser, which runs headless on the
/// project's machine (this Mac, or a remote machine over SSH). Agents drive the same tab with
/// `pu browser`; "Take Control" stops them until the person hands it back.
struct BrowserPaneView: View {
    let onFocus: () -> Void
    /// The project runs on this machine, so a sign-in window can open on this screen.
    private let canSignIn: Bool
    @State private var session: BrowserSession
    @State private var address = ""
    @FocusState private var addressFocused: Bool
    /// The site whose passkey banner the person closed; it returns for another site.
    @State private var dismissedPasskeySite: String?
    private let startsBlank: Bool

    init(
        workspaceId: String, surfaceId: Int, client: DaemonClient, projectRoot: String, tabId: String?, url: String?,
        registry: WorkspaceRegistry, isLocal: Bool = false, onFocus: @escaping () -> Void
    ) {
        self.onFocus = onFocus
        #if os(macOS)
        self.canSignIn = isLocal
        #else
        self.canSignIn = false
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
                if session.tab?.isSigningIn == true {
                    signInBanner
                } else if let tab = session.tab, let text = tab.passkeyNotice(dismissedSite: dismissedPasskeySite) {
                    passkeyBanner(text) { dismissedPasskeySite = tab.passkeyRefused }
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
            if startsBlank { addressFocused = true }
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

            if canSignIn && session.tab?.isSigningIn != true {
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

    /// The page is in a visible window while the person signs in; agents wait.
    private var signInBanner: some View {
        HStack(spacing: 8) {
            Image(systemName: "person.badge.key").foregroundStyle(.secondary)
            Text("Signing in, in a browser window. Close the window or click Done when you're finished. Agents wait until then.")
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
            Button("Done", action: session.finishSignIn)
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

    /// Why a passkey sign-in did nothing: the browser is headless, with no window for the prompt.
    private func passkeyBanner(_ text: String, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "key")
                .foregroundStyle(.secondary)
            Text(text)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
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
