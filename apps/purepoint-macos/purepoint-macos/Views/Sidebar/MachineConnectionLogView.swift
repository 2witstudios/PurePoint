import SwiftUI

/// A machine's Connection Log (MACH-018): its last 50 drops and failed attempts, newest first,
/// each with its cause, ssh's message and how long the machine took to recover. Opened from
/// its row in Settings › Devices on both platforms; it follows the log as it changes.
struct MachineConnectionLogView: View {
    let machine: MachineState
    /// Set by the presenting controller, which dismisses the sheet.
    var onClose: () -> Void = {}

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Connection Log \u{2014} \(machine.machine.name)").font(.headline)
            Text("Drops and failed connection attempts since PurePoint started, newest first.")
                .font(.system(size: 11)).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if machine.connectionLog.entries.isEmpty {
                Text("No drops so far.")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                List(machine.connectionLog.newestFirst) { entry in
                    MachineConnectionLogRow(entry: entry)
                }
            }
            HStack {
                Spacer()
                Button("Done") { onClose() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(16)
        .frame(minWidth: 480, idealWidth: 560, minHeight: 320, idealHeight: 420)
    }
}

private struct MachineConnectionLogRow: View {
    let entry: MachineConnectionLogEntry

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 8) {
                Text(entry.time, format: .dateTime.month().day().hour().minute().second())
                    .monospacedDigit()
                Text(entry.cause.label).fontWeight(.semibold)
                if entry.repeats > 0 {
                    Text("\u{00D7}\(entry.repeats + 1)").foregroundStyle(.secondary)
                }
                Spacer()
                Text(MachineConnectionLog.outcome(of: entry))
                    .foregroundStyle(entry.recoveredAfter == nil ? Color.orange : Color.secondary)
            }
            .font(.system(size: 12))
            Text(entry.cause.summary)
                .font(.system(size: 11))
                .fixedSize(horizontal: false, vertical: true)
            if !entry.message.isEmpty {
                Text(entry.message)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.vertical, 2)
    }
}
