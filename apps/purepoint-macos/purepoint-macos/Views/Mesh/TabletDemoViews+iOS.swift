#if os(iOS)
import SwiftUI

/// The iPad's window outside a mesh: the way to connect a computer or try the demo, in place of an
/// empty workspace.
struct TabletWelcome: ViewModifier {
    @ObservedObject var mesh: TabletMesh
    @ObservedObject private var membership: MeshMembershipModel
    @Environment(AppState.self) private var appState

    init(mesh: TabletMesh) {
        self.mesh = mesh
        membership = mesh.membership
    }

    private var isShown: Bool { membership.membership == nil && mesh.demo == nil }

    func body(content: Content) -> some View {
        content
            .accessibilityHidden(isShown)
            .overlay {
                if isShown {
                    WelcomeView(connect: { appState.openSettings(.devices) }, tryDemo: { mesh.startDemo() })
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(Color(nsColor: .windowBackgroundColor).ignoresSafeArea())
                }
            }
    }
}

/// The demo's bar below the window's content, which moves up for it.
struct TabletDemoBar: View {
    @ObservedObject var mesh: TabletMesh
    @Environment(AppState.self) private var appState

    var body: some View {
        if mesh.demo != nil {
            DemoBar(connect: { appState.openSettings(.devices) }, leave: { mesh.endDemo() })
                .background(Color(nsColor: .windowBackgroundColor).ignoresSafeArea())
        }
    }
}
#endif
