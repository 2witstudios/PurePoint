//! The one address rule (LANP-1), shared with the bridge and the iPhone and
//! iPad apps through `apps/purepoint-mobile/address-rule/vectors.json`.
//! Private-network, tailnet, loopback and single-label `.local` hosts are
//! accepted; public, link-local, wildcard, multicast and malformed ones are
//! not. The mesh listener binds only accepted IP addresses (C21), and an
//! explicit host list can only narrow the choice, never widen it (Rev 2.5
//! A1). Identity never comes from an address: every session still needs the
//! mesh certificate.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Why a host is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostClass {
    Loopback,
    Private,
    Tailnet,
    Local,
}

impl HostClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::Tailnet => "tailnet",
            Self::Local => "local",
        }
    }
}

fn v4_class(ip: Ipv4Addr) -> Option<HostClass> {
    let [a, b, ..] = ip.octets();
    if ip == Ipv4Addr::LOCALHOST {
        Some(HostClass::Loopback)
    } else if a == 100 && (64..128).contains(&b) {
        Some(HostClass::Tailnet)
    } else if a == 10 || (a == 172 && (16..32).contains(&b)) || (a == 192 && b == 168) {
        Some(HostClass::Private)
    } else {
        None
    }
}

fn v6_class(ip: Ipv6Addr) -> Option<HostClass> {
    let segments = ip.segments();
    if ip == Ipv6Addr::LOCALHOST {
        Some(HostClass::Loopback)
    } else if segments[0] == 0xfd7a && segments[1] == 0x115c && segments[2] == 0xa1e0 {
        Some(HostClass::Tailnet)
    } else if segments[0] & 0xfe00 == 0xfc00 {
        Some(HostClass::Private)
    } else {
        None
    }
}

/// The class of an IP address, or `None` when the rule rejects it.
pub fn ip_class(ip: IpAddr) -> Option<HostClass> {
    match ip {
        IpAddr::V4(ip) => v4_class(ip),
        IpAddr::V6(ip) => v6_class(ip),
    }
}

fn label_ok(label: &str) -> bool {
    let bytes = label.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
}

/// The class of `host` as written (a URL host without brackets), or `None`
/// when the rule rejects it.
pub fn host_class(host: &str) -> Option<HostClass> {
    let host = host.to_ascii_lowercase();
    if host == "localhost" {
        return Some(HostClass::Loopback);
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return v4_class(ip);
    }
    if host.contains(':') {
        // Zone IDs, IPv4-mapped and embedded dotted forms are never endpoints.
        if host.contains('%') || host.contains('.') {
            return None;
        }
        return host.parse::<Ipv6Addr>().ok().and_then(v6_class);
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !labels.iter().all(|label| label_ok(label)) {
        return None;
    }
    // A dotted all-numeric name is a malformed IPv4 address, not a host.
    if labels.iter().all(|l| l.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if labels.len() == 2 && labels[1] == "local" {
        return Some(HostClass::Local);
    }
    if labels.len() >= 3 && host.ends_with(".ts.net") {
        return Some(HostClass::Tailnet);
    }
    None
}

/// Whether a listener may bind `ip`: an accepted IP address, never a name
/// or a wildcard.
pub fn bindable(ip: IpAddr) -> bool {
    ip_class(ip).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str =
        include_str!("../../../../apps/purepoint-mobile/address-rule/vectors.json");

    #[test]
    fn given_the_shared_vectors_should_accept_and_reject_exactly_them() {
        let vectors: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
        for case in vectors["accept"].as_array().unwrap() {
            let host = case["host"].as_str().unwrap();
            assert_eq!(
                host_class(host).map(HostClass::as_str),
                case["class"].as_str(),
                "accept {host}"
            );
        }
        for case in vectors["reject"].as_array().unwrap() {
            let host = case["host"].as_str().unwrap();
            assert_eq!(host_class(host), None, "reject {host}: {}", case["why"]);
        }
    }

    #[test]
    fn given_an_address_should_bind_only_accepted_ips() {
        for ok in [
            "127.0.0.1",
            "10.0.0.5",
            "192.168.1.2",
            "100.100.1.1",
            "fd00::1",
        ] {
            assert!(bindable(ok.parse().unwrap()), "{ok}");
        }
        for no in [
            "0.0.0.0",
            "::",
            "8.8.8.8",
            "169.254.1.1",
            "fe80::1",
            "127.0.0.2",
        ] {
            assert!(!bindable(no.parse().unwrap()), "{no}");
        }
    }
}
