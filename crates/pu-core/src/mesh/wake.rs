//! Wake-on-LAN for mesh computers (MESH-ADMIN, P6 C51).
//!
//! A computer publishes, while it is online, the MAC address and IPv4
//! network of each interface it can be woken on ([`WakeTarget`]). Every
//! computer keeps the last one each member published, so an admin can wake
//! a computer that is off: a computer online on the same network (the
//! relay) sends the magic packet to that network's broadcast address.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// The UDP port magic packets go to (the discard port, by convention).
pub const WAKE_PORT: u16 = 9;
/// At most this many interfaces are published per member.
pub const MAX_TARGETS: usize = 8;

/// One interface a computer can be woken on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WakeTarget {
    /// `aa:bb:cc:dd:ee:ff`, lowercase.
    pub mac: String,
    /// The interface's IPv4 network as `address/prefix`, e.g.
    /// `192.168.1.20/24`.
    pub network: String,
}

/// An IPv4 address with its prefix length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    pub address: Ipv4Addr,
    pub prefix: u8,
}

impl Network {
    pub fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = text.split_once('/')?;
        let prefix: u8 = prefix.parse().ok()?;
        (prefix <= 32).then_some(())?;
        Some(Self {
            address: address.parse().ok()?,
            prefix,
        })
    }

    fn mask(self) -> u32 {
        if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - u32::from(self.prefix))
        }
    }

    /// Whether `other` is on this network (same prefix bits under this
    /// network's mask).
    pub fn contains(self, other: Ipv4Addr) -> bool {
        u32::from(self.address) & self.mask() == u32::from(other) & self.mask()
    }

    /// The network's broadcast address.
    pub fn broadcast(self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.address) | !self.mask())
    }
}

/// Parse `aa:bb:cc:dd:ee:ff` (or with `-`), refusing the all-zero and
/// broadcast addresses.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = text.split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (byte, part) in mac.iter_mut().zip(parts) {
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    (mac != [0; 6] && mac != [0xff; 6]).then_some(mac)
}

/// `aa:bb:cc:dd:ee:ff`.
pub fn format_mac(mac: [u8; 6]) -> String {
    mac.iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The magic packet for `mac`: six `0xff` bytes, then the MAC sixteen
/// times.
pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0xffu8; 102];
    for chunk in packet[6..].chunks_exact_mut(6) {
        chunk.copy_from_slice(&mac);
    }
    packet
}

/// Whether a published target is well formed: a usable MAC and a private
/// (RFC 1918) IPv4 network, /8 to /30. Wake-on-LAN only reaches a LAN.
pub fn valid_target(target: &WakeTarget) -> bool {
    parse_mac(&target.mac).is_some()
        && Network::parse(&target.network).is_some_and(|network| {
            network.address.is_private() && network.prefix >= 8 && network.prefix <= 30
        })
}

/// What a computer keeps of a published list: the valid targets, each MAC
/// in its one form, sorted, without repeats, at most [`MAX_TARGETS`].
pub fn clean(targets: &[WakeTarget]) -> Vec<WakeTarget> {
    let mut kept: Vec<WakeTarget> = targets
        .iter()
        .filter(|target| valid_target(target))
        .filter_map(|target| {
            Some(WakeTarget {
                mac: format_mac(parse_mac(&target.mac)?),
                network: target.network.clone(),
            })
        })
        .collect();
    kept.sort();
    kept.dedup();
    kept.truncate(MAX_TARGETS);
    kept
}

/// What a relay sends: for each of `targets` on one of the relay's own
/// networks, the magic packet, from that interface's address to its
/// broadcast. Targets on no network of the relay's are left out (it is not
/// on that LAN).
pub fn plan(targets: &[WakeTarget], own: &[Network]) -> Vec<(Ipv4Addr, Ipv4Addr, [u8; 102])> {
    let mut sends = Vec::new();
    for target in targets.iter().filter(|target| valid_target(target)) {
        let (Some(mac), Some(network)) = (parse_mac(&target.mac), Network::parse(&target.network))
        else {
            continue;
        };
        for local in own {
            if local.prefix == network.prefix && local.contains(network.address) {
                let send = (local.address, local.broadcast(), magic_packet(mac));
                if !sends.contains(&send) {
                    sends.push(send);
                }
            }
        }
    }
    sends
}

/// Whether a computer on `own` networks can wake a member that published
/// `targets`.
pub fn reaches(targets: &[WakeTarget], own: &[Network]) -> bool {
    !plan(targets, own).is_empty()
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
