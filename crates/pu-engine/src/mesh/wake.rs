//! Wake-on-LAN on this computer (MESH-ADMIN, C51).
//!
//! - What this computer publishes: the MAC address and IPv4 network of each
//!   interface with both ([`own_targets`]), sent to the hub with its
//!   presence and passed on to every member.
//! - What it keeps: the last targets each member published
//!   ([`WakeBook`], `~/.pu/mesh/wake.json`), so a computer that is off can
//!   still be woken.
//! - What it sends as a relay: the magic packet for each target on one of
//!   its own networks, from that interface to the network's broadcast
//!   address ([`send`]).

use std::collections::{BTreeMap, HashSet};
use std::net::{Ipv4Addr, UdpSocket};
use std::path::PathBuf;

use pu_core::mesh::wake::{
    MAX_TARGETS, Network, WAKE_PORT, WakeTarget, format_mac, plan, valid_target,
};
use serde::{Deserialize, Serialize};

/// The IPv4 networks of this computer's interfaces that are up and not
/// loopback, with the interface's name and index.
fn interfaces() -> Vec<(String, Option<u32>, Network)> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    interfaces
        .into_iter()
        .filter(|interface| !interface.is_loopback())
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) => Some((
                interface.name,
                interface.index,
                Network {
                    address: v4.ip,
                    prefix: v4.prefixlen,
                },
            )),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect()
}

/// This computer's own IPv4 networks.
pub fn own_networks() -> Vec<Network> {
    interfaces()
        .into_iter()
        .map(|(_, _, network)| network)
        .collect()
}

/// What this computer publishes: each interface with a MAC address and a
/// usable IPv4 network, sorted, at most [`MAX_TARGETS`].
pub fn own_targets() -> Vec<WakeTarget> {
    let macs = macs();
    let mut targets: Vec<WakeTarget> = interfaces()
        .into_iter()
        .filter_map(|(name, index, network)| {
            let mac = macs.mac(&name, index)?;
            Some(WakeTarget {
                mac: format_mac(mac),
                network: format!("{}/{}", network.address, network.prefix),
            })
        })
        .filter(valid_target)
        .collect();
    targets.sort();
    targets.dedup();
    targets.truncate(MAX_TARGETS);
    targets
}

/// Interface MAC addresses, by name (unix) or index (Windows).
struct Macs {
    #[cfg(unix)]
    by_name: std::collections::HashMap<String, [u8; 6]>,
}

impl Macs {
    #[cfg(unix)]
    fn mac(&self, name: &str, _index: Option<u32>) -> Option<[u8; 6]> {
        self.by_name.get(name).copied()
    }

    #[cfg(windows)]
    fn mac(&self, _name: &str, index: Option<u32>) -> Option<[u8; 6]> {
        windows_mac(index?)
    }
}

#[cfg(unix)]
fn macs() -> Macs {
    let mut by_name = std::collections::HashMap::new();
    if let Ok(addresses) = nix::ifaddrs::getifaddrs() {
        for entry in addresses {
            let mac = entry
                .address
                .as_ref()
                .and_then(|address| address.as_link_addr())
                .and_then(|link| link.addr());
            if let Some(mac) = mac.filter(|mac| *mac != [0; 6]) {
                by_name.entry(entry.interface_name).or_insert(mac);
            }
        }
    }
    Macs { by_name }
}

#[cfg(windows)]
fn macs() -> Macs {
    Macs {}
}

/// The MAC address of the interface with `index`, through `GetIfEntry2`.
#[cfg(windows)]
fn windows_mac(index: u32) -> Option<[u8; 6]> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
    // SAFETY: MIB_IF_ROW2 is plain data; all-zero is a valid value to fill.
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceIndex = index;
    // SAFETY: `row` is a valid, writable MIB_IF_ROW2 naming the interface.
    if unsafe { GetIfEntry2(&mut row) } != 0 || row.PhysicalAddressLength != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&row.PhysicalAddress[..6]);
    (mac != [0; 6]).then_some(mac)
}

/// Send the magic packets for `targets` on this computer's own networks.
/// Returns how many were sent; an error when none of the targets is on a
/// network of this computer's.
pub fn send(targets: &[WakeTarget]) -> std::io::Result<usize> {
    let sends = plan(targets, &own_networks());
    if sends.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "this computer is on none of its networks",
        ));
    }
    let mut sent = 0;
    let mut last = None;
    for (from, to, packet) in sends {
        match send_one(from, to, &packet) {
            Ok(()) => sent += 1,
            Err(error) => last = Some(error),
        }
    }
    match (sent, last) {
        (0, Some(error)) => Err(error),
        _ => Ok(sent),
    }
}

fn send_one(from: Ipv4Addr, to: Ipv4Addr, packet: &[u8]) -> std::io::Result<()> {
    let socket = UdpSocket::bind((from, 0))?;
    socket.set_broadcast(true)?;
    socket.send_to(packet, (to, WAKE_PORT))?;
    Ok(())
}

/// One member's last published targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    pub targets: Vec<WakeTarget>,
    /// Unix seconds.
    pub at: i64,
}

/// The last targets each member published (C51): learned from the hub's
/// presence (or, on the hub, from each link), kept across restarts in
/// `wake.json` beside the mesh state.
#[derive(Debug, Default)]
pub struct WakeBook {
    members: std::sync::Mutex<BTreeMap<String, Published>>,
    path: std::sync::OnceLock<PathBuf>,
}

impl WakeBook {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Published>> {
        self.members.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep the book in `dir/wake.json`, reading what it holds.
    pub fn open(&self, dir: PathBuf) {
        let path = dir.join("wake.json");
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(members) = serde_json::from_str::<BTreeMap<String, Published>>(&text)
        {
            let mut book = self.lock();
            for (member, published) in members {
                book.entry(member).or_insert(published);
            }
        }
        let _ = self.path.set(path);
    }

    /// Record what `member` published at `at`. An empty or unusable list
    /// keeps the last one: a computer going to sleep may report its
    /// interfaces down. Returns whether the book changed.
    pub fn record(&self, member: &str, targets: &[WakeTarget], at: i64) -> bool {
        let targets = pu_core::mesh::wake::clean(targets);
        if targets.is_empty() {
            return false;
        }
        let changed = {
            let mut book = self.lock();
            let same = book.get(member).is_some_and(|old| old.targets == targets);
            if !same {
                book.insert(member.to_string(), Published { targets, at });
            }
            !same
        };
        if changed {
            self.save();
        }
        changed
    }

    pub fn get(&self, member: &str) -> Option<Published> {
        self.lock().get(member).cloned()
    }

    /// Forget every member not in `members` (left the roster).
    pub fn retain(&self, members: &HashSet<&str>) {
        let changed = {
            let mut book = self.lock();
            let before = book.len();
            book.retain(|member, _| members.contains(member.as_str()));
            book.len() != before
        };
        if changed {
            self.save();
        }
    }

    fn save(&self) {
        let Some(path) = self.path.get() else { return };
        let Ok(text) = serde_json::to_vec_pretty(&*self.lock()) else {
            return;
        };
        if let Err(error) = pu_core::private_fs::write_private_file(path, &text) {
            tracing::warn!(%error, "could not keep the members' wake addresses");
        }
    }
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
