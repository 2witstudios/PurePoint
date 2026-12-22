import Combine
import SwiftUI
import UIKit
import PhotosUI
import UniformTypeIdentifiers
import PDFKit
import ImageIO

/// One Point Guard summary for the sidebar's Point Guard row and the Point Guard toolbar.
extension ChatModel {
    var statusTone: Color {
        if connected { return busy ? Color(hex: 0x0A84FF) : Theme.online }
        switch session {
        case .connecting: return Color(hex: 0xFF9F0A)
        case .open: return served ? Color(hex: 0xFF9F0A) : Color(uiColor: .tertiaryLabel)
        case .none, .failed: return Color(uiColor: .tertiaryLabel)
        }
    }
    var statusLabel: String {
        if connected { return demo ? "Preview" : busy ? "Working" : "Connected" }
        switch session {
        case .connecting: return "Connecting"
        case .open: return served ? "Connecting" : "Not on this machine"
        case .failed: return "Offline"
        case .none: return "Not connected"
        }
    }
}

// MARK: - Point Guard

struct PointGuardScreen: View {
    @ObservedObject var model: ChatModel
    @Binding var showPhotos: Bool
    @Binding var showFiles: Bool
    let openHistory: () -> Void
    let openConnection: () -> Void
    @State private var selectedPhoto: PhotosPickerItem?
    @State private var importingAttachment = false
    @State private var confirmNew = false
    @State private var attachmentScope: ChatModel.WriteScope?
    @State private var following = true
    @State private var draggingTranscript = false
    @State private var transcriptBottom: CGFloat = 0
    @State private var viewportBottom: CGFloat = 0
    @FocusState private var composerFocused: Bool

    var body: some View {
        VStack(spacing: 0) {
            if let error = model.error {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.warning).accessibilityHidden(true)
                    Text(error).font(.footnote).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                    Button { model.error = nil } label: { Image(systemName: "xmark").font(.caption.weight(.semibold)).frame(width: 32, height: 32) }.buttonStyle(.plain).accessibilityLabel("Dismiss error")
                }
                .padding(.leading, 12).padding(.trailing, 4).padding(.vertical, 4)
                .background(Theme.warning.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .padding(.horizontal, 12).padding(.top, 6)
            }
            if !model.chatGrant.canRead { chatLocked } else if showsCourt { court } else { transcript }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if model.chatGrant.canSend {
                composer
            } else if model.chatGrant.canRead {
                VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
                    queuePreview
                    readOnlyNotice
                }
                .agentChatColumn()
                .padding(.bottom, AgentChatTheme.space8)
            }
        }
        .background(AgentChatTheme.background)
        .foregroundStyle(AgentChatTheme.textPrimary)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Theme.ground, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                Button(action: openConnection) {
                    VStack(spacing: 1) {
                        Text("Point Guard").font(.headline).foregroundStyle(Theme.ink)
                        HStack(spacing: 4) {
                            StatusDot(color: model.statusTone, size: 6)
                            if let name = model.computerName { Text(name).lineLimit(1).truncationMode(.middle); Text("·") }
                            Text(model.statusLabel).fixedSize(horizontal: true, vertical: false)
                        }.font(.caption2).foregroundStyle(Theme.muted)
                    }.frame(minHeight: 44)
                }
                .buttonStyle(.plain)
                .accessibilityElement(children: .combine)
                .accessibilityHint("Open Devices")
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button { composerFocused = false; openHistory() } label: { Image(systemName: "clock.arrow.circlepath") }.disabled(!model.chatGrant.canRead).accessibilityLabel("Point Guard history")
                Button(action: newConversation) { Image(systemName: "square.and.pencil") }.disabled(!model.connected || model.demo || model.changingSession || !model.chatGrant.canSend).accessibilityLabel("New conversation")
            }
        }
        .confirmationDialog("Stop Point Guard before starting a new conversation?", isPresented: $confirmNew, titleVisibility: .visible) {
            Button("Stop and start new", role: .destructive) { let token = model.selectionToken; Task { await model.changeSession(stopFirst: true, selection: token) } }
            Button("Keep working", role: .cancel) {}
        } message: { Text("Queued messages will be canceled and recoverable. Delegated workers keep running.") }
        .onChange(of: model.chatGrant) { _, _ in composerFocused = false }
        .onChange(of: model.selectionToken) { _, _ in confirmNew = false }
        .onChange(of: model.writeScope) { _, _ in
            attachmentScope = nil; importingAttachment = false
            showFiles = false; showPhotos = false; selectedPhoto = nil
        }
        .photosPicker(isPresented: $showPhotos, selection: $selectedPhoto, matching: .images)
        .onChange(of: selectedPhoto) { _, item in
            guard let item else { return }
            importWithScope {
                guard let data = try await item.loadTransferable(type: Data.self) else {
                    throw ComposerError("This photo could not be opened.")
                }
                return try await Task.detached(priority: .userInitiated) {
                    try AttachmentImport.image(data, name: "Photo.jpg")
                }.value
            }
        }
        .fileImporter(isPresented: $showFiles, allowedContentTypes: [.image, .plainText, .sourceCode, .json, .pdf], allowsMultipleSelection: false) { result in
            importWithScope {
                guard let url = try result.get().first else { return nil }
                return try await Task.detached(priority: .userInitiated) { try AttachmentImport.file(url) }.value
            }
        }
    }

    private func importWithScope(_ load: @escaping @MainActor () async throws -> ComposerAttachment?) {
        guard let scope = attachmentScope, model.writeScope == scope else { return }
        importingAttachment = true
        Task {
            defer {
                if attachmentScope == scope {
                    attachmentScope = nil; importingAttachment = false; selectedPhoto = nil
                }
            }
            do {
                if let file = try await load(), attachmentScope == scope {
                    model.completeAttachmentImport(file, within: scope)
                }
            } catch {
                guard attachmentScope == scope, model.writeScope == scope else { return }
                let failure = error as NSError
                if failure.domain != NSCocoaErrorDomain || failure.code != NSUserCancelledError {
                    model.error = error.localizedDescription
                }
            }
        }
    }

    private var composerStatus: String? {
        var parts: [String] = []
        if let receipt = model.submissions.last, !receipt.recoverable, receipt.status != "Accepted" {
            parts.append(receipt.status == "Queued" ? "Queued · waiting for Point Guard" : receipt.status)
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
    private func newConversation() { let token = model.selectionToken; if model.busy { confirmNew = true } else { Task { if model.isSelected(token) { await model.changeSession(selection: token) } } } }

    /// A new conversation shows the court in place of the transcript, so there is nothing to scroll and no Latest button.
    private var showsCourt: Bool {
        (model.snapshot?.messages ?? []).isEmpty && (model.snapshot?.notices ?? []).isEmpty && !model.busy
    }
    private var court: some View {
        let token = model.selectionToken
        // A new court per session, so a pass still in the air is cancelled rather than landing in the next conversation's draft.
        return PlaysHero(enabled: model.chatGrant.canSend) { prompt in guard model.isSelected(token) else { return }; model.draft = prompt; composerFocused = false }
            .id(model.snapshot?.sessionId)
            .simultaneousGesture(TapGesture().onEnded { composerFocused = false })
            .simultaneousGesture(DragGesture(minimumDistance: 24).onEnded { value in if value.translation.height > 40 { composerFocused = false } })
            .accessibilityAction(named: "Dismiss keyboard") { composerFocused = false }
            .onAppear { following = true }
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ZStack(alignment: .bottomTrailing) {
                ScrollView {
                    let items = model.transcriptRows.flatMap(\.chatItems)
                        + (model.snapshot?.notices ?? []).enumerated().map { index, text in
                            PiChatPresentation.notice(id: "notice:\(index)", text: text)
                        }
                    VStack(alignment: .leading, spacing: AgentChatTheme.space28) {
                        AgentChatTranscriptItems(items: items, context: AgentChatTranscriptContext(agentName: "Point Guard"))
                        if model.busy && !AgentChatTranscriptBuilder.showsLiveActivity(items) {
                            AgentChatWorkingIndicator(agentName: "Point Guard")
                        }
                        Color.clear.frame(height: 1).id("bottom")
                            .background(GeometryReader { geometry in
                                Color.clear.preference(key: TranscriptBottomKey.self, value: geometry.frame(in: .global).maxY)
                            })
                    }
                        .agentChatColumn(width: AgentChatTheme.transcriptWidth)
                        .padding(.top, AgentChatTheme.space32)
                        .padding(.bottom, AgentChatTheme.space16)
                        .background(GeometryReader { geometry in
                            Color.clear.preference(key: TranscriptHeightKey.self, value: geometry.size.height)
                        })
                }
                .background(GeometryReader { geometry in
                    Color.clear.preference(key: TranscriptViewportKey.self, value: geometry.frame(in: .global).maxY)
                })
                .onPreferenceChange(TranscriptViewportKey.self) { bottom in
                    viewportBottom = bottom
                }
                .onPreferenceChange(TranscriptBottomKey.self) { bottom in
                    guard bottom != 0 else { return }
                    let previousBottom = transcriptBottom
                    transcriptBottom = bottom
                    // Resume only when scrolling back to the end, not while a flick
                    // away from the end is still decelerating after DragGesture ends.
                    if !draggingTranscript && bottom < previousBottom && bottom <= viewportBottom + 1 { following = true }
                }
                .onPreferenceChange(TranscriptHeightKey.self) { _ in
                    // Keep following when parsed Markdown changes the reply's height.
                    if following && !draggingTranscript { proxy.scrollTo("bottom", anchor: .bottom) }
                }
                .contentShape(Rectangle())
                .simultaneousGesture(DragGesture().onChanged { value in
                    guard abs(value.translation.height) > abs(value.translation.width) else { return }
                    draggingTranscript = true; following = false
                }.onEnded { value in
                    guard draggingTranscript else { return }
                    draggingTranscript = false
                    // A slow drag back to the end may have no later geometry event.
                    if value.translation.height < 0 && transcriptBottom != 0 && transcriptBottom <= viewportBottom + 1 { following = true }
                })
                .simultaneousGesture(TapGesture().onEnded { composerFocused = false })
                .scrollDismissesKeyboard(.interactively)
                .accessibilityAction(named: "Dismiss keyboard") { composerFocused = false }
                // The transcript is rebuilt after the court or a session load, so it must open at the latest message itself.
                .onAppear { following = true; proxy.scrollTo("bottom", anchor: .bottom) }
                .onChange(of: model.snapshot?.revision) { _, _ in if following { proxy.scrollTo("bottom", anchor: .bottom) } }
                .onChange(of: model.snapshot?.sessionId) { _, _ in following = true; proxy.scrollTo("bottom", anchor: .bottom) }
                if !following {
                    Button { following = true; withAnimation { proxy.scrollTo("bottom", anchor: .bottom) } } label: {
                        Label("Latest", systemImage: "arrow.down").font(.callout.weight(.semibold)).foregroundStyle(Theme.ink)
                            .padding(.horizontal, 14).padding(.vertical, 9).background(Theme.raised, in: Capsule())
                            .shadow(color: .black.opacity(0.4), radius: 12, y: 6)
                    }.padding(16)
                }
            }
        }
    }
    private var chatLocked: some View {
        VStack(spacing: 12) {
            Image(systemName: "lock").font(.title).foregroundStyle(Theme.muted)
                .frame(width: 72, height: 72).background(Color(hex: 0x1F1F23), in: Circle())
                .overlay(Circle().stroke(Color.white.opacity(0.09))).accessibilityHidden(true)
            Text("Point Guard chat is locked").font(.headline)
            Text(model.chatGrant.explanation ?? "").font(.subheadline).foregroundStyle(Theme.muted).multilineTextAlignment(.center)
        }
        .padding(40).frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .combine)
    }
    private var readOnlyNotice: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "eye").foregroundStyle(Theme.muted).accessibilityHidden(true)
            Text(model.chatGrant.explanation ?? "").font(.footnote).foregroundStyle(Theme.muted).frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(12)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 16))
        .padding(.horizontal, 12).padding(.top, 8).padding(.bottom, 8)
        .accessibilityElement(children: .combine)
    }
    @ViewBuilder private var queuePreview: some View {
        if let queue = model.snapshot?.queue, !queue.isEmpty {
            AgentChatQueue(
                messages: queue.map {
                    ConversationQueuedMessage(id: $0.id, text: $0.text, state: "held")
                },
                total: queue.count, maxHeight: 156)
        }
    }
    private var composer: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let offer = model.editorOffer {
                HStack { Text("Extension offered a draft").font(.footnote); Spacer(); Button("Add to draft") { model.useEditorOffer() }; Button("Dismiss") { model.editorOffer = nil } }
                    .font(.footnote).padding(.horizontal, 8).accessibilityHint(String(offer.prefix(200)))
            }
            let dismissible = model.dismissibleRecoveries
            if !dismissible.isEmpty {
                DisclosureGroup("Recover messages (\(dismissible.count))") {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(dismissible) { item in
                                VStack(alignment: .leading, spacing: 8) {
                                    Text(item.text).font(.callout).lineLimit(3).textSelection(.enabled)
                                    if let files = item.attachments, !files.isEmpty {
                                        Text(files.map(\.name).joined(separator: ", "))
                                            .font(.caption).foregroundStyle(Theme.muted)
                                    }
                                    Text(item.status).font(.caption).foregroundStyle(Theme.muted)
                                    HStack {
                                        if model.canRestore(item), let scope = model.writeScope {
                                            Button("Restore to draft") { model.restore(item, within: scope) }
                                                .foregroundStyle(Theme.accentText)
                                        }
                                        Spacer()
                                        Button("Dismiss") { model.dismissSubmission(item.id) }.foregroundStyle(Theme.muted)
                                    }
                                    .font(.footnote.weight(.semibold))
                                }
                                .padding(.vertical, 8)
                            }
                        }
                    }
                    .frame(maxHeight: 156)
                }
                .font(.footnote.weight(.semibold)).tint(Theme.warning).foregroundStyle(Theme.warning)
                .padding(.horizontal, 14).padding(.vertical, 10)
                .background(Theme.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            if let status = composerStatus { Text(status).font(.caption).foregroundStyle(Theme.muted).padding(.horizontal, 8) }
            queuePreview
            VStack(alignment: .leading, spacing: AgentChatTheme.space12) {
                if !model.attachments.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 6) {
                            ForEach(model.attachments) { file in
                                AttachmentChip(file: file) { model.attachments.removeAll { $0.id == file.id } }
                            }
                        }
                    }
                }
                TextField(showsCourt ? "Call it…" : "Message Point Guard", text: $model.draft, axis: .vertical)
                    .textFieldStyle(.plain).font(AgentChatTheme.bodyFont).lineLimit(1...6).focused($composerFocused)
                    .frame(minHeight: 20)
                    .accessibilityLabel("Message draft")
                HStack(spacing: 6) {
                    Menu {
                        Button("Photos", systemImage: "photo") { composerFocused = false; attachmentScope = model.writeScope; showPhotos = true }
                        Button("Files", systemImage: "doc") { composerFocused = false; attachmentScope = model.writeScope; showFiles = true }
                    } label: {
                        AgentChatComposerAttachmentIcon(importing: importingAttachment)
                            .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                    }.buttonStyle(.plain).menuIndicator(.hidden).disabled(importingAttachment || model.attachments.count >= 4).accessibilityLabel("Add attachment")
                    Spacer(minLength: 0)
                    if model.busy {
                        Menu {
                            Button("Steer now") { model.submit(mode: "steer"); following = true }
                            Button("After reply") { model.submit(mode: "after"); following = true }
                        } label: {
                            Image(systemName: "chevron.down").font(AgentChatTheme.captionFont)
                                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                        }.buttonStyle(.plain).menuIndicator(.hidden).disabled(!model.canSend || importingAttachment)
                            .accessibilityLabel("Send options")
                        Button { let token = model.selectionToken; Task { _ = await model.stop(selection: token) } } label: {
                            AgentChatComposerActionIcon(stop: true)
                                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                        }.buttonStyle(.plain).disabled(!model.connected || model.demo).accessibilityLabel("Stop Point Guard")
                    } else {
                        let ready = model.canSend && !importingAttachment
                        Button { model.submit(mode: "send"); following = true } label: {
                            AgentChatComposerActionIcon(enabled: ready)
                                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                        }.buttonStyle(.plain).disabled(!ready).accessibilityLabel("Send message")
                    }
                }
                if model.busy && !model.attachments.isEmpty { Text("Attachments are ready for your next message.").font(.caption).foregroundStyle(Theme.muted) }
            }
            .agentChatComposerSurface(focused: composerFocused)
        }
        .agentChatColumn()
        .padding(.vertical, AgentChatTheme.space8)
    }
}

/// New-conversation court: four plays to call. Put a thumb on the logo and a ball appears under it to pass to one.
struct PlaysHero: View {
    let enabled: Bool
    let call: (String) -> Void
    /// The thumb on the logo; resets on its own when the system cancels the drag, so the ball can't get stuck.
    @GestureState private var grab: CGPoint?
    /// The ball flying to a play after release.
    @State private var flight: CGPoint?
    @State private var passed: Int?
    @State private var passTask: Task<Void, Never>?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private struct Play { let label: String; let icon: String; let prompt: String }
    // Same built-in plays as the desktop court (PointGuardPlay.builtIns), slot order left/right wing, left/right block.
    private static let plays = [
        Play(label: "Catch me up", icon: "square.stack.3d.up", prompt: "Give me an update on all my projects — what moved, what's blocked, and what needs me next."),
        Play(label: "What's next?", icon: "safari", prompt: "Look across my projects and tell me what I should work on next, and why."),
        Play(label: "Tidy my desktop", icon: "square.grid.2x2", prompt: "Organize my desktop — group the files into folders that make sense and clear the clutter. Show me the plan before you move anything."),
        Play(label: "What's running?", icon: "waveform.path.ecg", prompt: "What's running on my machine right now? Agents, apps, and anything using a lot of memory or CPU."),
    ]
    /// How close the ball must be for a play to light up.
    private static let reach: CGFloat = 72
    /// Below this height (landscape) the court can't hold the logo, heading and plays, so they stack instead.
    private static let minimumCourtHeight: CGFloat = 400

    var body: some View {
        GeometryReader { geometry in
            if geometry.size.height < Self.minimumCourtHeight { stacked(height: geometry.size.height) } else { court(open: geometry.frame(in: .global)) }
        }
        .ignoresSafeArea(.keyboard)
        .sensoryFeedback(trigger: passed) { _, new in new == nil ? nil : .impact(weight: .light) }
        .onDisappear { passTask?.cancel(); passTask = nil; flight = nil }
    }

    /// `open` is the space between the toolbar and composer. The court ignores the safe area, where its own proxy reports no insets,
    /// so the insets are measured against it instead.
    private func court(open: CGRect) -> some View {
        // Fills the screen under the toolbar and composer so the court lines run edge to edge; the plays stay in the open space between.
        GeometryReader { geometry in
            let size = geometry.size
            let top = max(0, open.minY - geometry.frame(in: .global).minY)
            let height = open.height
            let column = min(size.width, 520)
            let logo = CGPoint(x: size.width / 2, y: top + height * 0.22)
            let spots = [
                CGPoint(x: size.width / 2 - column * 0.29, y: top + height * 0.63), CGPoint(x: size.width / 2 + column * 0.29, y: top + height * 0.63),
                CGPoint(x: size.width / 2 - 65, y: top + height * 0.83), CGPoint(x: size.width / 2 + 65, y: top + height * 0.83),
            ]
            let target = grab.flatMap { nearest(to: $0, among: spots) }
            let ball = grab ?? flight
            let lean = grab.map { reduceMotion ? 0 : max(-8, min(8, ($0.x / size.width * 100 - 50) * 0.18)) } ?? 0
            let flip: CGFloat = grab.map { !reduceMotion && $0.x < size.width * 0.4 } == true ? -1 : 1
            let court = Court(logo: logo, top: top)
            ZStack {
                court.stroke(Color.white.opacity(0.065), lineWidth: 1.25)
                if let grab {
                    let center = UnitPoint(x: grab.x / size.width, y: grab.y / size.height)
                    RadialGradient(colors: [Theme.accent.opacity(0.08), .clear], center: center, startRadius: 0, endRadius: 320)
                    court.stroke(Theme.accent, lineWidth: 1.5)
                        .mask(RadialGradient(colors: [.black, .clear], center: center, startRadius: 0, endRadius: 200))
                    Path { path in path.move(to: logo); path.addLine(to: target.map { spots[$0] } ?? grab) }
                        .stroke(target == nil ? Color.white.opacity(0.22) : Theme.accent, style: StrokeStyle(lineWidth: target == nil ? 1 : 1.75, lineCap: .round, dash: target == nil ? [2, 7] : []))
                }
                LogoRing(size: 96)
                    .rotation3DEffect(.degrees(flip < 0 ? 180 : 0), axis: (x: 0, y: 1, z: 0))
                    .rotationEffect(.degrees(lean))
                    .animation(.spring(response: 0.4, dampingFraction: 0.8), value: flip)
                    .animation(.spring(response: 0.4, dampingFraction: 0.8), value: lean)
                    .contentShape(Circle())
                    .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .named("court"))
                        .updating($grab) { value, grab, _ in if enabled { grab = value.location } }
                        .onChanged { _ in
                            // A new grab takes the ball back from a pass still in the air.
                            guard enabled, passTask != nil || passed != nil else { return }
                            passTask?.cancel(); passTask = nil; flight = nil; passed = nil
                        }
                        .onEnded { value in
                            guard enabled, let index = nearest(to: value.location, among: spots) else { return }
                            pass(index, flying: (value.location, spots[index]))
                        })
                    .position(logo)
                Text("What play do you\nwant to run?").font(.system(size: 30, weight: .bold)).tracking(-0.6)
                    .multilineTextAlignment(.center).foregroundStyle(Color(hex: 0xF4F4F5))
                    .position(x: size.width / 2, y: top + height * 0.443)
                ForEach(Self.plays.indices, id: \.self) { index in
                    spot(index, lit: index == (target ?? passed))
                        .position(x: spots[index].x, y: spots[index].y + 13)
                }
                if let ball {
                    ZStack {
                        Circle().fill(Color.white.opacity(0.07)).frame(width: 56, height: 56)
                        Circle()
                            .fill(RadialGradient(colors: [Color.white.opacity(0.55), Theme.accent], center: UnitPoint(x: 0.35, y: 0.3), startRadius: 0, endRadius: 9))
                            .frame(width: 18, height: 18).scaleEffect(1.25)
                            .shadow(color: Theme.accent.opacity(0.6), radius: 8)
                    }
                    .position(ball)
                    .allowsHitTesting(false).accessibilityHidden(true)
                }
            }
            .coordinateSpace(name: "court")
            .sensoryFeedback(trigger: target) { _, new in new == nil ? nil : .selection }
        }
        .ignoresSafeArea(.container, edges: .vertical)
    }

    private func stacked(height: CGFloat) -> some View {
        ScrollView {
            VStack(spacing: 14) {
                LogoRing(size: 56)
                Text("What play do you want to run?").font(.system(size: 22, weight: .bold)).tracking(-0.4)
                    .multilineTextAlignment(.center).foregroundStyle(Color(hex: 0xF4F4F5))
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible())], spacing: 8) {
                    ForEach(Self.plays.indices, id: \.self) { index in pill(index, lit: index == passed) }
                }
                .frame(maxWidth: 440)
            }
            .padding(16).frame(maxWidth: .infinity, minHeight: height)
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    /// The play within reach of a point, if any.
    private func nearest(to point: CGPoint, among spots: [CGPoint]) -> Int? {
        let distances = spots.map { hypot($0.x - point.x, $0.y - point.y) }
        return distances.indices.min { distances[$0] < distances[$1] }.flatMap { distances[$0] < Self.reach ? $0 : nil }
    }
    /// Lights the play and calls it; a pass released from the thumb flies the ball there first.
    private func pass(_ index: Int, flying path: (from: CGPoint, to: CGPoint)? = nil) {
        let prompt = Self.plays[index].prompt
        passTask?.cancel(); passTask = nil
        withAnimation(.easeOut(duration: 0.2)) { passed = index }
        guard let path, !reduceMotion else { flight = nil; call(prompt); return }
        flight = path.from
        withAnimation(.spring(response: 0.45, dampingFraction: 0.8)) { flight = path.to }
        passTask = Task {
            // A pass interrupted by the court going away or a new grab never calls.
            guard (try? await Task.sleep(for: .milliseconds(450))) != nil, !Task.isCancelled else { return }
            flight = nil; passTask = nil; call(prompt)
        }
    }
    private func pill(_ index: Int, lit: Bool) -> some View {
        let play = Self.plays[index]
        return Button { pass(index) } label: {
            Label(play.label, systemImage: play.icon).font(.system(size: 14, weight: .medium)).lineLimit(1)
                .foregroundStyle(lit ? Theme.ground : Theme.muted)
                .frame(maxWidth: .infinity, minHeight: 44)
                .background(lit ? Theme.accent : Theme.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay { RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Color.white.opacity(lit ? 0 : 0.09)) }
                .contentShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        }
        .buttonStyle(.plain).disabled(!enabled)
        .accessibilityLabel(play.label).accessibilityHint(play.prompt)
    }
    private func spot(_ index: Int, lit: Bool) -> some View {
        let play = Self.plays[index]
        return Button { pass(index) } label: {
            VStack(spacing: 10) {
                Image(systemName: play.icon).font(.system(size: 16, weight: .medium))
                    .foregroundStyle(lit ? Theme.ground : Theme.muted)
                    .frame(width: 44, height: 44)
                    .background(lit ? Theme.accent : Theme.surface, in: Circle())
                    .overlay(Circle().stroke(lit ? Color.clear : Color.white.opacity(0.16), lineWidth: 1.5))
                    .shadow(color: lit ? Theme.accent.opacity(0.5) : .clear, radius: 14)
                    .scaleEffect(lit ? 1.08 : 1)
                Text(play.label).font(.system(size: 13, weight: lit ? .semibold : .medium)).foregroundStyle(lit ? Theme.accent : Theme.muted).fixedSize()
            }
        }
        .buttonStyle(.plain).disabled(!enabled)
        .animation(.easeOut(duration: 0.2), value: lit)
        .accessibilityLabel(play.label).accessibilityHint(play.prompt)
    }
}

/// Faint half-court lines matching the desktop court: midcourt and center circles on the logo,
/// the far three-point line under the toolbar, and the basket end behind the composer.
private struct Court: Shape {
    let logo: CGPoint
    /// Where the open court starts, below the toolbar.
    let top: CGFloat
    func path(in rect: CGRect) -> Path {
        var path = Path()
        let edge = rect.insetBy(dx: 12, dy: 12)
        path.addRoundedRect(in: edge, cornerSize: CGSize(width: 6, height: 6))
        path.move(to: CGPoint(x: edge.minX, y: logo.y)); path.addLine(to: CGPoint(x: edge.maxX, y: logo.y))
        path.addEllipse(in: CGRect(x: logo.x - 86, y: logo.y - 86, width: 172, height: 172))
        path.addEllipse(in: CGRect(x: logo.x - 30, y: logo.y - 30, width: 60, height: 60))
        path.move(to: CGPoint(x: rect.width * 0.18, y: top))
        path.addQuadCurve(to: CGPoint(x: rect.width * 0.82, y: top), control: CGPoint(x: rect.midX, y: top + 60))
        // Three-point line, lane and free-throw circle at the basket end.
        let arc = CGPoint(x: rect.midX, y: edge.maxY - 92)
        let radius = min(rect.midX - 22, 240)
        path.move(to: CGPoint(x: arc.x - radius, y: edge.maxY)); path.addLine(to: CGPoint(x: arc.x - radius, y: arc.y))
        path.addArc(center: arc, radius: radius, startAngle: .degrees(180), endAngle: .degrees(360), clockwise: false)
        path.addLine(to: CGPoint(x: arc.x + radius, y: edge.maxY))
        path.addRect(CGRect(x: rect.midX - 60, y: edge.maxY - 150, width: 120, height: 150))
        path.addEllipse(in: CGRect(x: rect.midX - 60, y: edge.maxY - 210, width: 120, height: 120))
        return path
    }
}

struct AttachmentChip: View {
    let file: ComposerAttachment
    let remove: () -> Void
    @State private var thumbnail: UIImage?
    var body: some View {
        HStack(spacing: 6) {
            if file.isImage, let image = thumbnail {
                Image(uiImage: image).resizable().scaledToFill().frame(width: 24, height: 24).clipShape(RoundedRectangle(cornerRadius: 5)).accessibilityHidden(true)
            }
            Text(file.isImage ? "IMAGE" : "TEXT").font(.system(size: 10, weight: .semibold)).tracking(0.3).foregroundStyle(Theme.muted)
            Text(file.name).font(.caption).lineLimit(1).frame(maxWidth: 120, alignment: .leading)
            Button(action: remove) { Image(systemName: "xmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Theme.muted).frame(width: 30, height: 30).contentShape(Rectangle()) }.buttonStyle(.plain).accessibilityLabel("Remove \(file.name)")
        }.padding(.leading, 10).frame(minHeight: 32).background(Color(hex: 0x2E2E33), in: RoundedRectangle(cornerRadius: 9))
        .task(id: file.id) {
            guard file.isImage else { return }
            let data = file.data
            thumbnail = await Task.detached(priority: .utility) { UIImage(data: data)?.preparingForDisplay() }.value
        }
    }
}
extension TranscriptRow {
    var chatItems: [ConversationItem] {
        switch self {
        case .message(let message):
            return PiChatPresentation.message(id: message.id, role: message.role, text: message.text, error: message.error)
        case .activity(let tools):
            return tools.map { PiChatPresentation.tool(id: $0.id, name: $0.name, state: $0.state, text: $0.text) }
        }
    }
}

#Preview { let model = ChatModel(); model.exploreDemo(); return PhoneRootView(chat: model) }

// Geometry preferences support iOS 17 without treating streaming layout as a user scroll.
private struct TranscriptBottomKey: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}
private struct TranscriptViewportKey: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}
private struct TranscriptHeightKey: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}

/// Keep the host selection and the grant bound to the same authenticated connection.
struct PointGuardRouteView: View {
    @ObservedObject var model: ChatModel
    @Binding var showPhotos: Bool
    @Binding var showFiles: Bool
    let openHistory: () -> Void
    let openConnection: () -> Void

    @State private var selection: PointGuardConversationSelection?
    @State private var conversation: PhoneConversation?
    @State private var selectionHost: Int?
    @State private var history: String?
    @State private var showHistory = false
    @State private var actionError: String?

    private struct Scope: Equatable {
        let host: Int
        let connected: Bool
        let grant: ChatGrant
    }

    var body: some View {
        let scope = Scope(host: model.selectionToken, connected: model.connected, grant: model.chatGrant)
        Group {
            if selectionHost == scope.host, let selection, let session = selection.session, let conversation, scope.grant.canRead {
                VStack(spacing: 0) {
                    if let actionError { Text(actionError).font(.footnote).padding(8) }
                    if history != nil {
                        Button("Back to current conversation") { show(nil, using: selection, scope: scope) }
                            .padding(8)
                    }
                    if history == nil && !scope.grant.canSend {
                        Text("Read only on this phone").font(.footnote).foregroundStyle(.secondary).padding(8)
                    }
                    if let history, scope.connected, scope.grant.canSend {
                        Button("Resume conversation") { changeSession(session, to: history) }.padding(8)
                    }
                    AgentConversationView(
                        conversation: conversation, agentName: "Point Guard", agentType: selection.label ?? "",
                        allowRetry: false, onClose: { conversation.stop() }
                    )
                    .id(conversation.scope)
                    .onAppear { conversation.start() }
                }
                .toolbar {
                    ToolbarItemGroup(placement: .topBarTrailing) {
                        Button("History", systemImage: "clock.arrow.circlepath") { showHistory = true }
                        if scope.connected && scope.grant.canSend && history == nil {
                            Button("New chat", systemImage: "square.and.pencil") { changeSession(session, to: nil) }
                                .disabled(conversation.isRunning || !conversation.requests.isEmpty)
                        }
                    }
                }
                .sheet(isPresented: $showHistory) {
                    NavigationStack {
                        List(Array((selection.sessions ?? []).enumerated()), id: \.element) { index, id in
                            Button(id == session ? "Current conversation" : "Conversation \((selection.sessions?.count ?? 0) - index)") {
                                showHistory = false
                                show(id == session ? nil : id, using: selection, scope: scope)
                            }
                        }
                        .navigationTitle("Point Guard history")
                    }
                }
            } else {
                PointGuardScreen(model: model, showPhotos: $showPhotos, showFiles: $showFiles,
                                 openHistory: openHistory, openConnection: openConnection)
            }
        }
        .task(id: scope) {
            if selectionHost != scope.host || !scope.grant.canRead {
                conversation?.setAccess(.off)
                conversation = nil; selection = nil; history = nil; showHistory = false
            }
            guard scope.grant.canRead else { return }
            guard scope.connected else {
                conversation?.setAccess(.read)
                conversation?.stop()
                return
            }
            conversation?.setAccess(scope.grant.canSend && history == nil ? .act : .read)
            conversation?.start()
            while !Task.isCancelled {
                do {
                    let data = try await model.pointGuardRequest("point_guard_state")
                    let updated = try data.decode(PointGuardConversationSelection.self)
                    guard !Task.isCancelled, model.isSelected(scope.host) else { return }
                    if updated.session != selection?.session {
                        if updated.session == nil { _ = try? await model.pointGuardRequest("sync") }
                        guard !Task.isCancelled, model.isSelected(scope.host) else { return }
                        show(nil, using: updated, scope: scope)
                    }
                    selection = updated
                    selectionHost = scope.host
                } catch {
                    // The original Pi bridge predates backend discovery.
                }
                do { try await Task.sleep(for: .seconds(2)) } catch { return }
            }
        }
        .onDisappear { conversation?.stop() }
    }

    private func show(_ previous: String?, using selection: PointGuardConversationSelection, scope: Scope) {
        conversation?.stop()
        history = previous
        guard let current = selection.session else { conversation = nil; return }
        let target = previous ?? current
        let connection = AgentScope(host: String(scope.host), machine: "point-guard", agent: target)
        let controls = PhoneConversation(
            scope: connection, access: scope.grant.canSend && previous == nil ? .act : .read,
            request: { op, original in
            guard model.isSelected(scope.host), op.hasPrefix("conversation_") else {
                throw MobileError("Point Guard connection changed.")
            }
            var fields = original
            fields.removeValue(forKey: "machine")
            fields.removeValue(forKey: "agent_id")
            fields.removeValue(forKey: "agentId")
            fields.removeValue(forKey: "include_health")
            fields["session"] = current
            if let previous { fields["history"] = previous }
            return try await model.pointGuardRequest("point_guard_" + op.dropFirst("conversation_".count), fields: fields)
        })
        conversation = controls
    }

    private func changeSession(_ current: String, to next: String?) {
        Task {
            do {
                actionError = nil
                var fields = ["session": current]
                if let next { fields["selected"] = next }
                _ = try await model.pointGuardRequest(next == nil ? "point_guard_new" : "point_guard_select", fields: fields)
            } catch {
                actionError = error.localizedDescription
            }
        }
    }
}

// MARK: - Attachments, history and extension dialogs

enum AttachmentImport {
    static func image(_ data: Data, name: String) throws -> ComposerAttachment {
        guard data.count <= 20 * 1024 * 1024, let source = CGImageSourceCreateWithData(data as CFData, nil) else { throw ComposerError("Choose an image smaller than 20 MB.") }
        for dimension in [1600, 1200, 800] {
            let options: [CFString: Any] = [kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true, kCGImageSourceThumbnailMaxPixelSize: dimension]
            guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else { throw ComposerError("This image could not be opened.") }
            for quality in [0.8, 0.6, 0.4] {
                if let encoded = UIImage(cgImage: image).jpegData(compressionQuality: CGFloat(quality)), encoded.count <= 256 * 1024 {
                    return ComposerAttachment(id: UUID().uuidString, name: name, mimeType: "image/jpeg", data: encoded)
                }
            }
        }
        throw ComposerError("This image could not be prepared. Choose a smaller image.")
    }
    static func file(_ url: URL) throws -> ComposerAttachment {
        let access = url.startAccessingSecurityScopedResource()
        defer { if access { url.stopAccessingSecurityScopedResource() } }
        let values = try url.resourceValues(forKeys: [.fileSizeKey, .contentTypeKey])
        guard (values.fileSize ?? Int.max) <= 20 * 1024 * 1024 else { throw ComposerError("Choose a file smaller than 20 MB.") }
        let name = String(url.lastPathComponent.prefix(120))
        if values.contentType?.conforms(to: .image) == true { return try image(Data(contentsOf: url), name: name) }
        let text: String
        if values.contentType?.conforms(to: .pdf) == true {
            guard let document = PDFDocument(url: url), document.pageCount <= 30, let extracted = document.string, !extracted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw ComposerError("Choose a PDF with selectable text and up to 30 pages. For scanned pages, attach images instead.") }
            text = extracted
        } else {
            guard (values.fileSize ?? Int.max) <= 32 * 1024, let decoded = String(data: try Data(contentsOf: url), encoding: .utf8), !decoded.contains("\0") else { throw ComposerError("Choose a UTF-8 text file smaller than 32 KiB.") }
            text = decoded
        }
        guard text.utf8.count <= 32 * 1024 else { throw ComposerError("The extracted text exceeds 32 KiB. Choose a shorter document.") }
        return ComposerAttachment(id: UUID().uuidString, name: name, mimeType: "text/plain", data: Data(text.utf8))
    }
}
/// Point Guard history, pushed over the chat. Reading a past conversation keeps it read-only until resumed.
struct ConversationView: View {
    @ObservedObject var model: ChatModel
    let selection: Int
    var closeOverlay: (() -> Void)? = nil
    @Environment(\.dismiss) private var dismiss
    @State private var confirmResume = false
    @State private var confirmNew = false
    @State private var search = ""
    var body: some View {
        // A ZStack, not a Group: Group would apply onDisappear to each branch, so switching
        // from the list to a transcript would clear `browsing` immediately.
        ZStack {
            if let history = model.browsing {
                ScrollView {
                    AgentChatTranscriptItems(
                        items: TranscriptRows.make(messages: history.messages, tools: []).flatMap(\.chatItems),
                        context: AgentChatTranscriptContext(agentName: "Point Guard"))
                        .agentChatColumn(width: AgentChatTheme.transcriptWidth)
                        .padding(.vertical, AgentChatTheme.space32)
                }
                .background(AgentChatTheme.background)
                .foregroundStyle(AgentChatTheme.textPrimary)
                    .safeAreaInset(edge: .bottom) {
                        Button(model.busy ? "Stop and resume this conversation" : "Resume this conversation") {
                            if model.busy { confirmResume = true } else { Task { await model.changeSession(to: history.sessionId, selection: selection); if model.browsing == nil { finish() } } }
                        }.buttonStyle(NeutralPrimaryButtonStyle()).disabled(!model.connected || model.demo || model.changingSession || !model.chatGrant.canSend).padding(.horizontal, 12).padding(.vertical, 10).frame(maxWidth: .infinity).background(Theme.ground.ignoresSafeArea(edges: .bottom))
                    }
            } else {
                List {
                    if model.conversations.isEmpty { ContentUnavailableView("No conversations", systemImage: "bubble.left.and.bubble.right").listRowBackground(Color.clear) }
                    ForEach(model.conversations.filter { search.isEmpty || $0.title.localizedCaseInsensitiveContains(search) }) { conversation in
                        Button { Task { await model.browse(conversation, selection: selection) } } label: {
                            HistoryRow(title: conversation.title, date: conversation.date.map { String($0.prefix(10)) }, preview: conversation.preview, current: conversation.id == model.snapshot?.sessionId)
                        }.listRowBackground(Theme.ground).listRowSeparatorTint(Theme.line)
                    }
                }
                .listStyle(.plain).scrollContentBackground(.hidden)
                .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "Find a conversation").refreshable { await model.loadConversations(selection: selection) }
                .safeAreaInset(edge: .bottom) {
                    Button {
                        if model.busy { confirmNew = true } else { Task { await model.changeSession(selection: selection); finish() } }
                    } label: { Label("New conversation", systemImage: "square.and.pencil").font(.body.weight(.semibold)).foregroundStyle(Theme.ink).frame(maxWidth: .infinity, minHeight: 50).background(Theme.surface, in: RoundedRectangle(cornerRadius: 14)) }
                        .buttonStyle(.plain).disabled(!model.connected || model.demo || model.changingSession || !model.chatGrant.canSend)
                        .padding(.horizontal, 12).padding(.vertical, 10).background(Theme.ground.ignoresSafeArea(edges: .bottom))
                }
            }
        }
        .background(Theme.ground)
        .safeAreaInset(edge: .top) { if let error = model.error { NoticeBanner(text: error).padding(.horizontal, 12).padding(.vertical, 6).background(Theme.ground) } }
        .navigationTitle(model.browsing?.title ?? "History").navigationBarTitleDisplayMode(.inline)
        .navigationBarBackButtonHidden(model.browsing != nil)
        .toolbar {
            if model.browsing != nil {
                ToolbarItem(placement: .topBarLeading) {
                    Button { model.browsing = nil } label: { Image(systemName: "chevron.backward").fontWeight(.semibold) }.accessibilityLabel("Back to history")
                }
            }
        }
        .onDisappear { model.browsing = nil }
        .confirmationDialog("Stop Point Guard before starting a new conversation?", isPresented: $confirmNew, titleVisibility: .visible) {
            Button("Stop and start new", role: .destructive) { Task { await model.changeSession(stopFirst: true, selection: selection); finish() } }
            Button("Keep working", role: .cancel) {}
        } message: { Text("Queued messages remain recoverable. Delegated workers keep running.") }
        .confirmationDialog("Stop Point Guard and resume this conversation?", isPresented: $confirmResume, titleVisibility: .visible) {
            Button("Stop and resume", role: .destructive) { if let history = model.browsing { Task { await model.changeSession(to: history.sessionId, stopFirst: true, selection: selection); if model.browsing == nil { finish() } } } }
            Button("Keep working", role: .cancel) {}
        } message: { Text("Queued messages will be recoverable. Delegated workers keep running.") }
    }
    private func finish() { model.browsing = nil; if let closeOverlay { closeOverlay() } else { dismiss() } }
}
private struct HistoryRow: View {
    let title: String
    let date: String?
    let preview: String?
    let current: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(title).font(.body.weight(.semibold)).foregroundStyle(Theme.ink).lineLimit(2)
                Spacer(minLength: 4)
                if let date { Text(date).font(.caption).foregroundStyle(Theme.muted).fixedSize() }
            }
            if let preview, !preview.isEmpty { Text(preview).font(.footnote).foregroundStyle(Theme.muted).lineLimit(2) }
            if current {
                HStack(spacing: 5) { StatusDot(color: Theme.accent, size: 6); Text("Current conversation") }.font(.caption.weight(.semibold)).foregroundStyle(Theme.accentText)
            }
        }.padding(.vertical, 6).accessibilityElement(children: .combine)
    }
}
struct NeutralPrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.body.weight(.semibold))
            .foregroundStyle(Theme.ground)
            .padding(.horizontal, 18).padding(.vertical, 15).frame(maxWidth: .infinity)
            .background(Theme.accent, in: RoundedRectangle(cornerRadius: 14))
            .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.45)
    }
}
struct ExtensionDialogView: View {
    @ObservedObject var model: ChatModel
    let dialog: ExtensionDialog
    let selection: Int
    @State private var text = ""
    @State private var answering = false
    var body: some View {
        NavigationStack {
            Form {
                if let message = dialog.message, !message.isEmpty {
                    Section {
                        HStack(alignment: .top, spacing: 10) {
                            LogoRing(size: 32)
                            Text(message).textSelection(.enabled)
                        }
                    }.listRowBackground(Color.clear)
                }
                if dialog.method == "select" {
                    Section("Choose one") { ForEach(Array((dialog.options ?? []).enumerated()), id: \.offset) { index, option in
                        Button(option) {
                            if let ids = dialog.optionIds, ids.indices.contains(index) { answer(optionId: ids[index]) }
                            else if model.isSelected(selection) { model.error = "This dialog has no option ID. Refresh the conversation." }
                        }.foregroundStyle(Theme.ink).disabled(answering)
                    } }.listRowBackground(Theme.surface)
                } else if dialog.method == "confirm" {
                    Section {
                        Button("Allow") { answer(confirmed: true) }.fontWeight(.semibold).foregroundStyle(Theme.accentText)
                        Button("Decline", role: .cancel) { answer(confirmed: false) }.foregroundStyle(Theme.muted)
                    }.disabled(answering).listRowBackground(Theme.surface)
                } else {
                    Section {
                        if dialog.method == "editor" { TextEditor(text: $text).frame(minHeight: 240).scrollContentBackground(.hidden).accessibilityLabel(dialog.title ?? "Extension editor") }
                        else { TextField(dialog.placeholder ?? "Your answer", text: $text).accessibilityLabel(dialog.title ?? "Extension input") }
                        Button("Send answer") { answer(value: text) }.fontWeight(.semibold).foregroundStyle(Theme.accentText).disabled(answering)
                    }.listRowBackground(Theme.surface)
                }
            }
            .scrollContentBackground(.hidden).background(Theme.ground)
            .safeAreaInset(edge: .top) { if let error = model.error { Text(error).font(.footnote).foregroundStyle(Theme.danger).padding(12).frame(maxWidth: .infinity).background(Theme.ground) } }
            .navigationTitle(dialog.title ?? "Point Guard needs your input").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .topBarLeading) { Button("Cancel") { answer(cancelled: true) }.disabled(answering) } }
            .onAppear { text = dialog.prefill ?? "" }
        }
    }
    private func answer(value: String? = nil, optionId: String? = nil, confirmed: Bool? = nil, cancelled: Bool = false) {
        answering = true; Task { await model.answer(dialog, value: value, optionId: optionId, confirmed: confirmed, cancelled: cancelled, selection: selection); answering = false }
    }
}


/// The device session drives the Point Guard chat beside the agent model (C47).
extension ChatModel: DeviceSessionClient {
    func sessionOpened(_ link: DeviceSessionLink) {
        open(host: link.host, clientId: link.memberID, pointGuard: link.features.contains(DeviceFeature.pointGuard), request: link.request)
    }
    func sessionEnded(host: String) { end(host: host) }
    func sessionEvent(_ bytes: Data) { receive(event: bytes) }

    /// The connection's state as the chat shows it.
    func show(_ status: MeshDeviceConnection.Status, computer: MeshComputer?) {
        switch status {
        case .idle: show(.none, computer: computer?.name)
        case .connecting: show(.connecting, computer: computer?.name)
        case .connected: show(.open, computer: computer?.name)
        case let .failed(message): show(.failed(message), computer: computer?.name)
        }
    }
}
