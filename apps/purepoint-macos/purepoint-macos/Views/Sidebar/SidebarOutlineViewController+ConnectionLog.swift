import SwiftUI

#if os(macOS)
import AppKit
#else
import UIKit
#endif

// The machine menu's Connection Log (MACH-018): the shared `MachineConnectionLogView`, as a
// sheet on the Mac window and a form sheet on the iPad.

@MainActor
extension SidebarOutlineViewController {
    #if os(macOS)
    func showConnectionLog(_ machine: MachineState) {
        let host = NSHostingController(rootView: MachineConnectionLogView(machine: machine))
        host.rootView.onClose = { [weak self, weak host] in
            guard let self, let host else { return }
            self.dismiss(host)
        }
        presentAsSheet(host)
    }
    #else
    func showConnectionLog(_ machine: MachineState) {
        let host = UIHostingController(rootView: MachineConnectionLogView(machine: machine))
        host.rootView.onClose = { [weak host] in host?.dismiss(animated: true) }
        host.modalPresentationStyle = .formSheet

        var presenter: UIViewController = view.window?.rootViewController ?? self
        while let presented = presenter.presentedViewController { presenter = presented }
        presenter.present(host, animated: true)
    }
    #endif
}
