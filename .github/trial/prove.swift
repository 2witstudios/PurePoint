// Asks the daemon as PurePoint's app does, with the right proof, from a program that isn't the app:
// prove <request as JSON>. Prints each answer. Built with the app's own AppProof.swift.
import Darwin
import Foundation

enum MeshErrors { struct ProveApp { let service: String, once: String } }

@main struct Main {
    static func main() throws {
        let line = Data(CommandLine.arguments[1].utf8)
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        var at = sockaddr_un()
        at.sun_family = sa_family_t(AF_UNIX)
        let path = NSHomeDirectory() + "/.pu/daemon.sock"
        withUnsafeMutableBytes(of: &at.sun_path) { $0.copyBytes(from: path.utf8) }
        let joined = withUnsafePointer(to: &at) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
        }
        guard joined == 0 else { fatalError("no daemon") }
        func ask() -> Data {
            let whole = line + Data("\n".utf8)
            _ = whole.withUnsafeBytes { write(fd, $0.baseAddress, whole.count) }
            var answer = Data(), byte: UInt8 = 0
            while read(fd, &byte, 1) == 1, byte != 10 { answer.append(byte) }
            print(String(decoding: answer, as: UTF8.self))
            return answer
        }
        let first = try JSONSerialization.jsonObject(with: ask()) as? [String: Any]
        guard let prove = (first?["detail"] as? [String: Any])?["prove"] as? [String: Any],
            let service = prove["service"] as? String, let once = prove["once"] as? String
        else { return }
        print("sent the proof:", AppProof.send(for: line, as: .init(service: service, once: once)))
        _ = ask()
    }
}
