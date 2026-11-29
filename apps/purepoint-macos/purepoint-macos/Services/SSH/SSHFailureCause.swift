import Foundation

/// Why an ssh connection attempt failed (MACH-018), from ssh's exit status and stderr.
///
/// "Offline" alone does not tell a user whether to fix their network, their keys or their
/// server, so every failure is classified into one cause and the machine shows its `summary`.
/// Mirrors `crates/pu-core/src/ssh_failure.rs` exactly: the same causes, the same stderr
/// fragments in the same order, the same exit-code precedence and the same summaries. Keep the
/// two in step.
nonisolated enum SSHFailureCause: String, CaseIterable, Hashable, Sendable {
    /// The server closed or reset the connection before authentication: sshd `MaxStartups`,
    /// fail2ban, sshguard or a firewall rate limit refused the login.
    case serverRefused = "server_refused"
    /// The host could not be reached: timeout, no route, unreachable network, DNS failure,
    /// connection refused (no sshd listening) or a link that dropped mid-session.
    case network
    /// The server rejected every key (`Permission denied`).
    case auth
    /// The host key is unknown or changed.
    case hostKey = "host_key"
    /// `pu` is not installed on the machine (exit 127 or 9009).
    case puMissing = "pu_missing"
    /// The relay reached the machine but no daemon answers (exit 69).
    case daemonStopped = "daemon_stopped"
    /// Anything else.
    case other

    /// stderr fragments, matched case-insensitively, in priority order.
    static let rules: [(fragment: String, cause: SSHFailureCause)] = [
        ("host key verification failed", .hostKey),
        ("remote host identification has changed", .hostKey),
        ("no matching host key type", .hostKey),
        ("permission denied", .auth),
        ("too many authentication failures", .auth),
        ("no supported authentication methods", .auth),
        // An established session that dropped: the path, not the server's login limits.
        ("client_loop", .network),
        ("kex_exchange_identification", .serverRefused),
        ("ssh_exchange_identification", .serverRefused),
        ("connection closed by", .serverRefused),
        ("exceeded maxstartups", .serverRefused),
        ("could not resolve hostname", .network),
        ("name or service not known", .network),
        ("nodename nor servname", .network),
        ("no such host is known", .network),
        ("timed out", .network),
        ("no route to host", .network),
        ("network is unreachable", .network),
        ("host is unreachable", .network),
        ("connection refused", .network),
        ("broken pipe", .network),
        ("connection reset by peer", .network),
        ("timeout, server", .network),
        ("not responding", .network),
    ]

    /// Classify a finished ssh process. `exit` is its status (nil when it was killed or never
    /// started); `stderr` is what it wrote.
    static func classify(exit: Int?, stderr: String) -> SSHFailureCause {
        switch exit {
        case 69?: return .daemonStopped
        case 127?, 9009?: return .puMissing
        default: break
        }
        return fromStderr(stderr) ?? .other
    }

    /// The cause named by an ssh error message, if any rule matches.
    static func fromStderr(_ stderr: String) -> SSHFailureCause? {
        let lower = stderr.lowercased()
        return rules.first { lower.contains($0.fragment) }?.cause
    }

    /// A short, user-facing explanation that says where to look.
    var summary: String {
        switch self {
        case .serverRefused:
            "The server refused the login (rate limit or MaxStartups). Run `pu doctor --machine` to check its sshd and fail2ban settings."
        case .network:
            "The machine could not be reached over the network (or a firewall such as fail2ban dropped it)."
        case .auth: "The server rejected the SSH key."
        case .hostKey: "The machine's host key is unknown or changed."
        case .puMissing: "PurePoint is not installed on the machine."
        case .daemonStopped: "The machine is reachable but its daemon is stopped."
        case .other: "The SSH connection failed."
        }
    }

    /// A few words for the connection log.
    var label: String {
        switch self {
        case .serverRefused: "Server refused"
        case .network: "Network"
        case .auth: "Authentication"
        case .hostKey: "Host key"
        case .puMissing: "PurePoint missing"
        case .daemonStopped: "Daemon stopped"
        case .other: "Other"
        }
    }

    /// Whether retrying soon can help: false for causes that need the user to act.
    var isTransient: Bool {
        switch self {
        case .serverRefused, .network, .other: true
        case .auth, .hostKey, .puMissing, .daemonStopped: false
        }
    }
}
