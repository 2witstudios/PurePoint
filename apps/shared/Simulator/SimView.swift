import SwiftUI
import UniformTypeIdentifiers

#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// A simulator pane: a live view of a simulator on the project's machine, which the person can
/// touch and agents drive with `pu sim`. Touching it takes control; "Hand Back" returns it.
/// The Mac, iPad and iPhone apps show this same view.
struct SimView: View {
    let session: SimSession
    /// Whether this person may do more than watch, as far as the app knows.
    let mayDrive: Bool
    /// The simulator runs on this machine, so its files can be shown here.
    var isLocal = false
    var machineName: String? = nil
    let agentName: (String) -> String?
    /// The chat a selected element goes to: the one of this pane's workspace used last.
    var chat: () -> SimChat? = { nil }
    var onFocus: () -> Void = {}
    @State private var showsPicker = false
    @State private var asksLink = false
    @State private var asksLocation = false
    @State private var typed = ""
    @State private var showsKeyboard = false

    private var drives: Bool { mayDrive && !session.isRefused }
    private var isOn: Bool { session.phase == .live && session.isOn }

    var body: some View {
        VStack(spacing: 0) {
            if session.phase == .choosing {
                SimPicker(session: session, drives: drives, agentName: agentName)
                    .contentShape(Rectangle())
                    .simultaneousGesture(TapGesture().onEnded { onFocus() })
                    .overlay(alignment: .top) { notice.padding(.top, 8) }
            } else {
                header
                Divider()
                screen.overlay(alignment: .top) { notice.padding(.top, 8) }
            }
        }
        .onChange(of: mayDrive, initial: true) { _, may in session.mayDrive = may }
        // The on-screen keyboard goes with the control it was typing with, and stays away until asked for.
        .onChange(of: session.isDrivingHere) { _, driving in if !driving { showsKeyboard = false } }
        .onChange(of: isOn) { _, on in if !on { showsKeyboard = false } }
        .onChange(of: drives) { _, drives in if !drives { session.stopSelecting() } }
        .onDrop(of: [.fileURL], isTargeted: nil) { items in
            guard drives else { return false }
            return drop(items)
        }
        .alert("Open Link", isPresented: $asksLink) {
            TextField("Web address or app link", text: $typed).autocorrectionDisabled()
            Button("Open") { session.openLink(typed) }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Set Location", isPresented: $asksLocation) {
            TextField("Latitude, longitude", text: $typed).autocorrectionDisabled()
            Button("Set") { session.setLocation(typed) }
            Button("Clear Location") { session.clearLocation() }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func drop(_ items: [NSItemProvider]) -> Bool {
        let files = items.filter { $0.canLoadObject(ofClass: URL.self) }
        guard !files.isEmpty else { return false }
        Task {
            var urls: [URL] = []
            for item in files {
                let url = await withCheckedContinuation { done in
                    _ = item.loadObject(ofClass: URL.self) { url, _ in done.resume(returning: url) }
                }
                if let url { urls.append(url) }
            }
            session.install(urls, isLocal: isLocal, machine: machineName)
        }
        return true
    }

    // MARK: - Header

    private var header: some View {
        ViewThatFits(in: .horizontal) {
            bar(wide: true)
            bar(wide: false)
            stacked
        }
        // The picture needs the room more than the controls do.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .buttonStyle(.borderless)
        .padding(.horizontal, 8)
        .padding(.vertical, 5)
    }

    private func bar(wide: Bool) -> some View {
        HStack(spacing: wide ? 10 : 8) {
            title
            Spacer(minLength: 4)
            if isOn, drives {
                buttons
                select
                if wide { tools }
                more(wide: wide)
                #if os(iOS)
                typing
                #endif
            }
            if session.phase == .live, session.sim != nil { driverControl }
        }
    }

    /// Two rows, for a narrow pane or an iPhone.
    private var stacked: some View {
        VStack(spacing: 8) {
            HStack(spacing: 8) {
                title
                Spacer(minLength: 4)
                if session.phase == .live, session.sim != nil { driverControl }
            }
            if isOn, drives {
                HStack(spacing: 20) {
                    buttons
                    select
                    more(wide: false)
                    Spacer(minLength: 4)
                    #if os(iOS)
                    typing
                    #endif
                }
            }
        }
    }

    /// The simulator's name, which opens the list of others, over who is driving it.
    private var title: some View {
        VStack(alignment: .leading, spacing: 1) {
            Button {
                showsPicker = true
            } label: {
                HStack(spacing: 4) {
                    Text(session.name).font(.callout.weight(.medium)).lineLimit(1)
                    Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
                }
            }
            .help("Choose another simulator, or shut one down")
            .popover(isPresented: $showsPicker, arrowEdge: .bottom) {
                SimPicker(session: session, drives: drives, agentName: agentName) { showsPicker = false }
                    .frame(minWidth: 320, minHeight: 360)
                    // An iPhone shows this as a sheet.
                    .presentationDragIndicator(.visible)
            }
            let driver = isOn ? session.driverText(agent: session.sim?.claim?.agentId.flatMap(agentName)) : ""
            if !driver.isEmpty {
                Text(driver)
                    .font(.caption).lineLimit(1)
                    .foregroundStyle(session.isDrivingHere ? Color.accentColor : Color.secondary)
            }
        }
        .frame(minWidth: 90, alignment: .leading)
    }

    @ViewBuilder private var buttons: some View {
        if has(.back) { icon("Back", "chevron.backward") { session.input(.button(.back)) } }
        if has(.home) {
            // Apple's own Home symbol is a house; Android's is a circle.
            icon("Home", session.sim?.platform == .android ? "circle" : "house", shortcut: .home) { session.input(.button(.home)) }
        }
        if has(.appSwitcher) {
            icon("App Switcher", "square.stack") { session.input(.button(.appSwitcher)) }
        }
    }

    private func has(_ button: SimButton) -> Bool { session.has(button) }

    private var select: some View {
        let isOn = session.selection.isOn
        return Button { isOn ? session.stopSelecting() : session.startSelecting() } label: {
            Label("Select Element", systemImage: "viewfinder").labelStyle(.iconOnly)
                .foregroundStyle(isOn ? Color.accentColor : Color.primary)
        }
        .help("Select an element on the screen to add it to the chat")
        .accessibilityAddTraits(isOn ? .isSelected : [])
    }

    /// Everything else, side by side where there is room.
    @ViewBuilder private var tools: some View {
        Divider().frame(height: 16)
        icon("Rotate", "rotate.right", shortcut: .rotateRight, session.rotate)
        if session.sim?.appearance != nil {
            icon(appearanceTitle, "circle.lefthalf.filled", session.toggleAppearance)
        }
        icon("Take Screenshot", "camera", shortcut: .screenshot, session.screenshot)
        recordButton
        if has(.lock) { icon("Lock", "lock", shortcut: .lock) { session.input(.button(.lock)) } }
    }

    /// The rest, and what is beside it only where there is room.
    @ViewBuilder private func more(wide: Bool) -> some View {
        // A recording under way must be easy to end.
        if !wide, session.sim?.recording == true { recordButton }
        Menu {
            if !wide { hiddenTools }
            Section {
                Button("Open Link\u{2026}", systemImage: "link") { ask($asksLink) }
                Button("Set Location\u{2026}", systemImage: "location") { ask($asksLocation) }
                Menu("Text Size", systemImage: "textformat.size") {
                    ForEach(SimTextSize.allCases, id: \.self) { size in
                        Button(size.title) { session.setTextSize(size) }
                    }
                }
            }
            Section {
                if has(.volumeUp) { Button("Volume Up", systemImage: "speaker.plus") { session.input(.button(.volumeUp)) } }
                if has(.volumeDown) { Button("Volume Down", systemImage: "speaker.minus") { session.input(.button(.volumeDown)) } }
                if has(.shake) {
                    Button("Shake", systemImage: "iphone.radiowaves.left.and.right") { session.input(.button(.shake)) }
                }
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        #if os(macOS)
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        #endif
        .fixedSize()
        .accessibilityLabel("More")
    }

    private func ask(_ question: Binding<Bool>) {
        typed = ""
        question.wrappedValue = true
    }

    private var hiddenTools: some View {
        Section {
            Button("Rotate", systemImage: "rotate.right", action: session.rotate)
            if session.sim?.appearance != nil {
                Button(appearanceTitle, systemImage: "circle.lefthalf.filled", action: session.toggleAppearance)
            }
            Button("Take Screenshot", systemImage: "camera", action: session.screenshot)
            Button(recordTitle, systemImage: "record.circle") {
                session.setRecording(session.sim?.recording != true)
            }
            if has(.lock) { Button("Lock", systemImage: "lock") { session.input(.button(.lock)) } }
        }
    }

    private var appearanceTitle: String {
        session.sim?.appearance == .dark ? "Switch to Light" : "Switch to Dark"
    }
    private var recordTitle: String { session.sim?.recording == true ? "Stop Recording" : "Record" }

    private var recordButton: some View {
        let recording = session.sim?.recording == true
        return Button { session.setRecording(!recording) } label: {
            Image(systemName: recording ? "stop.circle.fill" : "record.circle")
                .foregroundStyle(recording ? Color.red : Color.primary)
        }
        .help("\(recordTitle) (\(SimShortcut.record.keys))")
        .accessibilityLabel(recordTitle)
    }

    #if os(iOS)
    @ViewBuilder private var typing: some View {
        icon(showsKeyboard ? "Hide Keyboard" : "Show Keyboard", showsKeyboard ? "keyboard.chevron.compact.down" : "keyboard") {
            showsKeyboard.toggle()
        }
        // Reads the clipboard only on this tap, without a prompt.
        PasteButton(payloadType: String.self) { strings in
            Task { @MainActor in if let text = PhoneBrowserPaste.text(from: strings) { session.paste(text) } }
        }
        .labelStyle(.iconOnly)
        .buttonBorderShape(.capsule)
        .controlSize(.small)
        .tint(.secondary)
        .accessibilityLabel("Paste into the simulator")
    }
    #endif

    private func icon(
        _ title: String, _ image: String, shortcut: SimShortcut? = nil, _ action: @escaping () -> Void
    ) -> some View {
        Button(title, systemImage: image, action: action)
            .labelStyle(.iconOnly)
            .help(shortcut.map { "\(title) (\($0.keys))" } ?? title)
    }

    /// Takes the same room whoever drives, and with no agent there: a touch takes control, and
    /// the picture must not move under the finger.
    @ViewBuilder private var driverControl: some View {
        if !drives {
            Label("View Only", systemImage: "eye")
                .font(.caption).foregroundStyle(.secondary)
                .fixedSize()
                .help(viewOnlyReason)
        } else {
            ZStack(alignment: .trailing) {
                Group {
                    Label("Take Control", systemImage: "hand.raised")
                    Label("Hand Back", systemImage: "person.fill")
                }
                .hidden()
                if session.isHumanDriving {
                    Button { session.setHumanDriving(false) } label: { Label("Hand Back", systemImage: "person.fill") }
                        .help("Agents\u{2019} actions wait while you drive. Hand the simulator back to them.")
                } else if session.sim?.claim != nil, isOn {
                    Button { session.setHumanDriving(true) } label: { Label("Take Control", systemImage: "hand.raised") }
                        .help("Stop agents from acting here until you hand it back. Touching the simulator does this too.")
                }
            }
            .fixedSize()
        }
    }

    private var viewOnlyReason: String {
        "You can watch this simulator. Driving it needs Control access to \(machineName ?? "its machine")."
    }

    // MARK: - Screen

    private var screen: some View {
        ZStack {
            Color.primary.opacity(0.04)
            SimPicture(
                session: session, drives: drives && isOn, selects: session.selection.isOn, showsKeyboard: showsKeyboard,
                onFocus: onFocus)
                .overlay { if session.selection.isOn { SimSelectionView(session: session, chat: chat) } }
                .padding(8)
                .opacity(session.cover == nil ? 1 : 0)
                .accessibilityHidden(session.cover != nil)
            if let cover = session.cover {
                ViewThatFits(in: .vertical) {
                    covering(cover)
                    ScrollView { covering(cover) }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
                .simultaneousGesture(TapGesture().onEnded { onFocus() })
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipped()
    }

    private func covering(_ cover: SimSession.Cover) -> some View {
        VStack(spacing: 12) {
            if let percent = cover.percent {
                ProgressView(value: Double(min(100, percent)), total: 100).frame(maxWidth: 220)
            } else if cover.isWorking {
                ProgressView().controlSize(.small)
            } else {
                Image(systemName: "iphone").font(.system(size: 28)).foregroundStyle(.tertiary)
            }
            Text(cover.text)
                .multilineTextAlignment(.center).foregroundStyle(.secondary)
                .frame(maxWidth: 360)
            if let action = cover.action {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { actions(action, for: cover) }.fixedSize()
                    VStack(spacing: 8) { actions(action, for: cover) }
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(24)
    }

    @ViewBuilder private func actions(_ action: SimSession.Cover.Action, for cover: SimSession.Cover) -> some View {
        switch action {
        case .turnOn:
            if drives {
                Button("Start") { Task { await session.turnOn() } }.disabled(session.isAsking)
            } else {
                Text(viewOnlyReason).font(.caption).foregroundStyle(.tertiary).frame(maxWidth: 360)
            }
        case .tryAgain:
            Button("Try Again", action: session.tryAgain)
        }
        if cover.offersOthers { Button("Choose Another\u{2026}") { showsPicker = true } }
    }

    // MARK: - Notice

    @ViewBuilder private var notice: some View {
        if let notice = session.notice {
            HStack(spacing: 10) {
                switch notice {
                case .text(let text):
                    Text(text)
                case .saved(let path, let recording):
                    let what = recording ? "Recording saved" : "Screenshot saved"
                    #if os(macOS)
                    if isLocal {
                        Text(what)
                        Button("Show in Finder") {
                            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                            session.hideNotice()
                        }
                    } else {
                        elsewhere(what, path)
                    }
                    #else
                    elsewhere(what, path)
                    #endif
                }
            }
            .font(.callout)
            .padding(.horizontal, 12).padding(.vertical, 6)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            .padding(.horizontal, 12)
            .transition(.opacity)
        }
    }

    /// A file on another machine: where it is, and its path to use there.
    @ViewBuilder private func elsewhere(_ what: String, _ path: String) -> some View {
        Text("\(what) on \(machineName ?? "its machine")").lineLimit(2)
        Button("Copy Path") {
            #if os(macOS)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(path, forType: .string)
            #else
            UIPasteboard.general.string = path
            #endif
            session.hideNotice()
        }
    }
}

/// The live picture, apart so that a new frame draws only this again and not the pane's
/// controls: an open menu would be rebuilt with every frame.
private struct SimPicture: View {
    let session: SimSession
    let drives: Bool
    let selects: Bool
    let showsKeyboard: Bool
    let onFocus: () -> Void

    var body: some View {
        SimCanvas(
            session: session, image: session.frame, screen: session.screenSize, drives: drives, selects: selects,
            showsKeyboard: showsKeyboard, onFocus: onFocus)
    }
}
