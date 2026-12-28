#if os(macOS)
import CryptoKit
import Darwin
import Foundation

/// Proves to the daemon of this Mac that a request is this app's own (Rust: `app_proof`): the proof
/// goes to the daemon as a Mach message, which the kernel marks with who sent it.
nonisolated enum AppProof {
    /// What the daemon expects for the request whose line is `line`, without the line break.
    static func hash(for line: Data, as prove: MeshErrors.ProveApp) -> [UInt8] {
        var hash = SHA256()
        hash.update(data: Data("\(prove.service)\n\(prove.once)\n".utf8))
        hash.update(data: line)
        return Array(hash.finalize())
    }

    /// False when the daemon can't be told: its refusal stands then.
    static func send(for line: Data, as prove: MeshErrors.ProveApp) -> Bool {
        var (names, port) = (mach_port_t(MACH_PORT_NULL), mach_port_t(MACH_PORT_NULL))
        guard task_get_special_port(mach_task_self_, TASK_BOOTSTRAP_PORT, &names) == KERN_SUCCESS else {
            return false
        }
        defer { mach_port_deallocate(mach_task_self_, names) }
        guard bootstrapLookUp(names, prove.service, &port) == KERN_SUCCESS else { return false }
        defer { mach_port_deallocate(mach_task_self_, port) }
        let headerSize = MemoryLayout<mach_msg_header_t>.size
        let proof = hash(for: line, as: prove)
        let size = headerSize + proof.count
        let message = UnsafeMutableRawPointer.allocate(
            byteCount: size, alignment: MemoryLayout<mach_msg_header_t>.alignment)
        defer { message.deallocate() }
        let header = message.initializeMemory(as: mach_msg_header_t.self, repeating: .init(), count: 1)
        header.pointee.msgh_bits = mach_msg_bits_t(MACH_MSG_TYPE_COPY_SEND)
        header.pointee.msgh_size = mach_msg_size_t(size)
        header.pointee.msgh_remote_port = port
        header.pointee.msgh_id = proofMessage
        (message + headerSize).copyMemory(from: proof, byteCount: proof.count)
        // A daemon whose queue is full gets one second to make room.
        return mach_msg(
            header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, mach_msg_size_t(size), 0,
            mach_port_name_t(MACH_PORT_NULL), 1000, mach_port_name_t(MACH_PORT_NULL)) == MACH_MSG_SUCCESS
    }

    /// `PuAP`, as the daemon knows it.
    private static let proofMessage: mach_msg_id_t = 0x5075_4150
}

/// `bootstrap_look_up` of `servers/bootstrap.h`, which Darwin's Swift module leaves out.
@_silgen_name("bootstrap_look_up")
nonisolated private func bootstrapLookUp(
    _ bootstrap: mach_port_t, _ service: UnsafePointer<CChar>, _ port: UnsafeMutablePointer<mach_port_t>
) -> kern_return_t
#endif
