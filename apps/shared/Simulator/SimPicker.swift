import SwiftUI

/// The machine's simulators: choose the one to show, turn one off, or read what is missing.
struct SimPicker: View {
    let session: SimSession
    /// False for a person who may only watch: nothing can be turned on or off.
    let drives: Bool
    let agentName: (String) -> String?
    var onChosen: () -> Void = {}

    var body: some View {
        Group {
            if let list = session.list {
                if list.sims.isEmpty, !list.support.contains(where: \.available) {
                    missing(list.support)
                } else {
                    sims(list)
                }
            } else if let error = session.listError {
                VStack(spacing: 12) {
                    Text(error).multilineTextAlignment(.center).foregroundStyle(.secondary)
                    Button("Try Again") { Task { await session.refreshList() } }.buttonStyle(.bordered)
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ProgressView("Looking for simulators\u{2026}").frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .task {
            // Another pane or an agent may turn one on or off while this is open.
            while !Task.isCancelled {
                await session.refreshList()
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }

    private func missing(_ support: [SimSupport]) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "iphone.slash").font(.system(size: 28)).foregroundStyle(.tertiary)
            Text("This machine can\u{2019}t run simulators yet").font(.headline)
            ForEach(support, id: \.platform) { entry in
                if let reason = entry.reason {
                    Text(reason).foregroundStyle(.secondary).multilineTextAlignment(.center).textSelection(.enabled)
                }
            }
        }
        .frame(maxWidth: 380)
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func sims(_ list: SimListPayload) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(SimPlatform.allCases, id: \.self) { platform in
                    let sims = list.sims.filter { $0.platform == platform }
                    let support = list.support.first { $0.platform == platform }
                    if !sims.isEmpty || support != nil {
                        Text(platform.title)
                            .font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                            .padding(.horizontal, 10).padding(.top, 10).padding(.bottom, 4)
                            .accessibilityAddTraits(.isHeader)
                        ForEach(sims) { row($0) }
                        if let support, !support.available {
                            Text(support.reason ?? "Not available on this machine.")
                                .font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                                .padding(.horizontal, 10).padding(.vertical, 4)
                        } else if sims.isEmpty, drives {
                            Button("Set Up \(platform == .ios ? "an iPhone" : "an Android Phone")") {
                                Task {
                                    await session.chooseOwn(platform)
                                    if session.simId != nil { onChosen() }
                                }
                            }
                            .disabled(session.isAsking)
                            .padding(.horizontal, 10).padding(.vertical, 4)
                        }
                    }
                }
            }
            .padding(8)
            .frame(maxWidth: 460, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    private func row(_ sim: SimInfo) -> some View {
        HStack(spacing: 10) {
            Button {
                Task {
                    await session.choose(sim)
                    if session.simId == sim.simId { onChosen() }
                }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: sim.isTablet ? "ipad" : "iphone")
                        .foregroundStyle(sim.power == .on ? Color.accentColor : Color.secondary)
                        .frame(width: 20)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(sim.name).lineLimit(1)
                        Text(Self.detail(sim, agentName: agentName))
                            .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 8)
                    if sim.simId == session.simId {
                        Image(systemName: "checkmark").foregroundStyle(.secondary).accessibilityLabel("Shown here")
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            // Turning one on needs more than watching.
            .disabled(session.isAsking || (!drives && sim.power == .off))
            if drives, sim.power == .on {
                Button("Shut Down", systemImage: "power") { Task { await session.turnOff(sim) } }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .help("Shut down \(sim.name)")
                    .disabled(session.isAsking)
            }
        }
        .padding(.horizontal, 10).padding(.vertical, 6)
        .accessibilityElement(children: .contain)
    }

    /// "iOS 26.3 · On · Used by Claude".
    static func detail(_ sim: SimInfo, agentName: (String) -> String?) -> String {
        var parts = [sim.system]
        switch sim.power {
        case .on: parts.append("On")
        case .booting: parts.append("Starting")
        case .shuttingDown: parts.append("Turning off")
        case .off: break
        }
        if let claim = sim.claim {
            parts.append("Used by \(claim.agentId.flatMap(agentName) ?? "an agent")")
        } else if sim.madeByPurePoint {
            parts.append("Made by PurePoint")
        }
        return parts.joined(separator: " \u{00B7} ")
    }
}
