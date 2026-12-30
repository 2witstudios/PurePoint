#if os(macOS)
import AppKit
import Sparkle

/// Sparkle's own windows, except while an update another machine asked for runs: then `RequestedUpdate`
/// answers and nothing is shown (C5).
@MainActor
final class UpdateUserDriver: NSObject, SPUUserDriver {
    private let standard = SPUStandardUserDriver(hostBundle: .main, delegate: nil)
    /// Attached once the app is up. Sparkle may be asking something by then, so it hears that first.
    var update: RequestedUpdate? {
        didSet { if let current { update?.step(current.step, current.answer) } }
    }
    private var current: (step: RequestedUpdate.Step, answer: UpdateAnswer)?
    /// One of Sparkle's modal alerts is up.
    private var isAlerting = false
    /// The question about automatic checks was answered for the person, who is still to be asked.
    private var owesQuestion = false

    /// The question about automatic checks waits for it.
    let firstWindow = FirstWindow()

    private var owns: Bool { update?.owns ?? false }

    /// Notes the step, and shows it with `show` unless it is the requested update's.
    private func step(
        _ step: RequestedUpdate.Step, repeats: Bool = false, _ reply: @escaping (UpdateAnswer.Choice) -> Void,
        show: (UpdateAnswer) -> Void
    ) {
        let answer = UpdateAnswer(repeats: repeats, reply)
        current = (step, answer)
        update?.step(step, answer)
        if !owns { show(answer) }
    }

    /// The person's own answer, once a requested update hasn't taken over.
    private func person(_ answer: UpdateAnswer, _ reply: () -> Void) {
        if !owns, answer.take() { reply() }
    }

    /// Closes what Sparkle shows. Nothing it closes answers Sparkle: the requested update does.
    func takeOver() {
        if isAlerting {
            NSApp.stopModal(withCode: .abort)
            // The modal loop looks at that only once an event wakes it.
            if let wake = NSEvent.otherEvent(
                with: .applicationDefined, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
                context: nil, subtype: 0, data1: 0, data2: 0)
            {
                NSApp.postEvent(wake, atStart: true)
            }
        }
        standard.dismissUpdateInstallation()
    }

    /// Has Sparkle ask about automatic checks again at the next launch, if the person never was.
    func restoreQuestion() {
        guard owesQuestion else { return }
        owesQuestion = false
        for key in ["SUEnableAutomaticChecks", "SUSendProfileInfo"] { UserDefaults.standard.removeObject(forKey: key) }
    }

    // MARK: - SPUUserDriver

    func show(_ request: SPUUpdatePermissionRequest, reply: @escaping (SUUpdatePermissionResponse) -> Void) {
        step(.permission) { [weak self] _ in
            self?.owesQuestion = true
            reply(SUUpdatePermissionResponse(automaticUpdateChecks: false, sendSystemProfile: false))
        } show: { answer in
            firstWindow.then { [self] in
                // A requested update may have answered meanwhile.
                guard !owns, !answer.isUsed else { return }
                standard.show(request) { response in self.person(answer) { reply(response) } }
            }
        }
    }

    func showUserInitiatedUpdateCheck(cancellation: @escaping () -> Void) {
        step(.checking) { _ in cancellation() } show: { answer in
            standard.showUserInitiatedUpdateCheck { self.person(answer, cancellation) }
        }
    }

    func showUpdateFound(
        with item: SUAppcastItem, state: SPUUserUpdateState, reply: @escaping (SPUUserUpdateChoice) -> Void
    ) {
        let step: RequestedUpdate.Step =
            if item.isInformationOnlyUpdate {
                .failed("The latest release has to be installed by hand.")
            } else if state.stage == .installing {
                // Unpacked by an earlier session: installing it quits the app at once.
                .ready
            } else {
                .found(version: item.displayVersionString)
            }
        // Dismissing keeps the version on offer to the person; skipping would hide it from them.
        self.step(step) { reply($0 == .proceed && !item.isInformationOnlyUpdate ? .install : .dismiss) } show: { answer in
            standard.showUpdateFound(with: item, state: state) { choice in self.person(answer) { reply(choice) } }
        }
    }

    func showUpdateReleaseNotes(with downloadData: SPUDownloadData) {
        if !owns { standard.showUpdateReleaseNotes(with: downloadData) }
    }

    func showUpdateReleaseNotesFailedToDownloadWithError(_ error: any Error) {
        if !owns { standard.showUpdateReleaseNotesFailedToDownloadWithError(error) }
    }

    func showUpdateNotFoundWithError(_ error: any Error, acknowledgement: @escaping () -> Void) {
        let reason = (error as NSError).userInfo[SPUNoUpdateFoundReasonKey] as? Int
        step(Self.notFound(reason)) { _ in acknowledgement() } show: { answer in
            alert(answer, acknowledgement) { $0.showUpdateNotFoundWithError(error, acknowledgement: $1) }
        }
    }

    func showUpdaterError(_ error: any Error, acknowledgement: @escaping () -> Void) {
        step(.failed(Self.sentence(error))) { _ in acknowledgement() } show: { answer in
            alert(answer, acknowledgement) { $0.showUpdaterError(error, acknowledgement: $1) }
        }
    }

    /// Shows a modal alert from the run loop, not from the main queue's block Sparkle calls in: that
    /// would hold every other main-queue block, a requested update among them, until it is closed.
    private func alert(
        _ answer: UpdateAnswer, _ acknowledgement: @escaping () -> Void,
        _ show: @escaping (SPUStandardUserDriver, @escaping () -> Void) -> Void
    ) {
        RunLoop.main.perform { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.owns, !answer.isUsed else { return }
                self.isAlerting = true
                show(self.standard) {
                    self.isAlerting = false
                    self.person(answer, acknowledgement)
                }
            }
        }
    }

    func showDownloadInitiated(cancellation: @escaping () -> Void) {
        step(.downloading) { _ in cancellation() } show: { answer in
            standard.showDownloadInitiated { self.person(answer, cancellation) }
        }
    }

    func showDownloadDidReceiveExpectedContentLength(_ expectedContentLength: UInt64) {
        update?.dataArrived()
        if !owns { standard.showDownloadDidReceiveExpectedContentLength(expectedContentLength) }
    }

    func showDownloadDidReceiveData(ofLength length: UInt64) {
        update?.dataArrived()
        if !owns { standard.showDownloadDidReceiveData(ofLength: length) }
    }

    func showDownloadDidStartExtractingUpdate() {
        step(.extracting) { _ in } show: { _ in standard.showDownloadDidStartExtractingUpdate() }
    }

    func showExtractionReceivedProgress(_ progress: Double) {
        if !owns { standard.showExtractionReceivedProgress(progress) }
    }

    func showReady(toInstallAndRelaunch reply: @escaping (SPUUserUpdateChoice) -> Void) {
        // Here, unlike for one just found, skipping only cancels.
        step(.ready) { reply($0 == .proceed ? .install : .skip) } show: { answer in
            standard.showReady { choice in self.person(answer) { reply(choice) } }
        }
    }

    func showInstallingUpdate(withApplicationTerminated applicationTerminated: Bool, retryTerminatingApplication: @escaping () -> Void) {
        step(.installing, repeats: true) { _ in retryTerminatingApplication() } show: { answer in
            standard.showInstallingUpdate(withApplicationTerminated: applicationTerminated) {
                self.person(answer, retryTerminatingApplication)
            }
        }
    }

    func showUpdateInstalledAndRelaunched(_ relaunched: Bool, acknowledgement: @escaping () -> Void) {
        if owns { acknowledgement() } else {
            standard.showUpdateInstalledAndRelaunched(relaunched, acknowledgement: acknowledgement)
        }
    }

    func dismissUpdateInstallation() {
        current = nil
        firstWindow.drop()
        update?.sessionEnded()
        standard.dismissUpdateInstallation()
    }

    func showUpdateInFocus() {
        if !owns { standard.showUpdateInFocus() }
    }

    // MARK: - Sparkle's private reminders

    // Sparkle asks its driver for a few methods outside the protocol (gentle reminders); they stay the
    // standard driver's.
    override func responds(to selector: Selector!) -> Bool {
        super.responds(to: selector) || standard.responds(to: selector)
    }

    override func forwardingTarget(for selector: Selector!) -> Any? {
        standard.responds(to: selector) ? standard : super.forwardingTarget(for: selector)
    }

    // MARK: - Words

    /// What no update found means, by Sparkle's reason.
    static func notFound(_ reason: Int?) -> RequestedUpdate.Step {
        switch reason.flatMap({ SPUNoUpdateFoundReason(rawValue: OSStatus($0)) }) {
        case .onLatestVersion, .onNewerThanLatestVersion: .upToDate
        case .systemIsTooOld: .failed("The latest release needs a newer version of macOS.")
        case .systemIsTooNew: .failed("The latest release doesn't support its version of macOS yet.")
        case .hardwareDoesNotSupportARM64: .failed("The latest release needs a Mac with Apple silicon.")
        default: .failed("PurePoint found no release to install.")
        }
    }

    /// Why an update failed, in one plain sentence for the machine that asked.
    static func sentence(_ error: any Error) -> String {
        var underlying: NSError? = error as NSError
        while let next = underlying {
            if next.domain == NSCocoaErrorDomain && next.code == NSFileWriteOutOfSpaceError
                || next.domain == NSPOSIXErrorDomain && next.code == Int(ENOSPC)
            {
                return "There isn't enough free disk space there."
            }
            underlying = next.userInfo[NSUnderlyingErrorKey] as? NSError
        }
        let error = error as NSError
        guard error.domain == SUSparkleErrorDomain, let code = SUError(rawValue: OSStatus(error.code)) else {
            return error.localizedDescription
        }
        switch code {
        case .downloadError, .appcastError, .resumeAppcastError:
            return "PurePoint couldn't download the latest release. Check that machine's internet connection."
        case .signatureError, .validationError, .notValidUpdateError:
            return "The download isn't a release signed by PurePoint, so it wasn't installed."
        case .runningFromDiskImageError, .runningTranslocated:
            return "PurePoint isn't in the Applications folder there. Move it there, then try again."
        default:
            return error.localizedDescription
        }
    }
}
#endif
