// Stands where thirdhand listens for PurePoint's introduction, and writes down whom it is told of.
import Foundation
import XPC

func say(_ line: String) { print(line); fflush(stdout) }
let service = xpc_connection_create_mach_service("dev.purepoint.thirdhand.introduce", nil, UInt64(XPC_CONNECTION_MACH_SERVICE_LISTENER))
xpc_connection_set_event_handler(service) { peer in
    guard xpc_get_type(peer) == XPC_TYPE_CONNECTION else { return }
    let from = xpc_connection_get_pid(peer)
    xpc_connection_set_event_handler(peer) { message in
        guard xpc_get_type(message) == XPC_TYPE_DICTIONARY else { return }
        var size = 0
        guard let data = xpc_dictionary_get_data(message, "daemon", &size), size == MemoryLayout<audit_token_t>.size else {
            return say("introduced by \(from): no token, \(size) bytes")
        }
        let token = data.loadUnaligned(as: audit_token_t.self)
        say("introduced by \(from): \(token.val.5) version \(xpc_dictionary_get_int64(message, "version"))")
        if let reply = xpc_dictionary_create_reply(message) {
            xpc_dictionary_set_bool(reply, "vouched", false)
            xpc_dictionary_set_string(reply, "why", "only the trial listens")
            xpc_connection_send_message(peer, reply)
        }
    }
    xpc_connection_activate(peer)
}
xpc_connection_activate(service)
dispatchMain()
