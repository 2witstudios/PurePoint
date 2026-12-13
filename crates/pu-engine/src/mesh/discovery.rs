//! Discovery on the LAN (C23 Rev 2.5): DNS-SD `_pu-mesh._tcp`.
//!
//! - A listening computer advertises its member ID as the instance name,
//!   the listener's port, and TXT `v=1`, `m=<member-id>`,
//!   `x=<first 8 base32 chars of SHA-256(mesh_id)>`: nothing secret, no
//!   display name. The hash only filters strangers' meshes; the TLS
//!   identity check decides who answers.
//! - Browsing keeps `member_id → [address:port]` for this mesh's hash and
//!   the roster in force only (review #6): each resolution replaces the
//!   member's addresses (at most [`MAX_ADDRESSES`]), at most
//!   [`MAX_MEMBERS`] members in all, and addresses are forgotten when their
//!   instance goes away or [`LAST_SEEN_TTL`] after they were last seen. On
//!   macOS an instance outside the roster is not even resolved.
//! - The responder is the system's on macOS (`dns_sd`, mDNSResponder owns
//!   port 5353 there) and `mdns-sd` on Windows and Linux (ruling 3).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
#[path = "discovery_macos.rs"]
mod platform;
#[cfg(not(target_os = "macos"))]
#[path = "discovery_mdns.rs"]
mod platform;

/// The DNS-SD service type (without the domain).
pub const SERVICE: &str = "_pu-mesh._tcp";
/// The TXT format version.
pub const TXT_VERSION: &str = "1";
/// Addresses kept per member: the most recently seen.
pub const MAX_ADDRESSES: usize = 8;
/// Members kept in all (the roster bounds them first).
pub const MAX_MEMBERS: usize = 256;
/// An address not seen again for this long is forgotten (DNS-SD's PTR
/// TTL, 4500 s): a member that left without a goodbye.
pub const LAST_SEEN_TTL: Duration = Duration::from_secs(4500);

/// Whether a member ID is in the roster in force (read at each use).
pub type Admit = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// `x=`: the first 8 base32 characters of SHA-256 over the mesh ID.
pub fn mesh_hash(mesh_id: &str) -> String {
    pu_core::identity::base32_lower(&Sha256::digest(mesh_id.as_bytes()))[..8].to_string()
}

/// What this computer advertises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advert {
    pub member_id: String,
    pub mesh_hash: String,
    /// The listeners' bound addresses, each with its own port (with
    /// `meshPort: 0` every listener has its own); the advertisement covers
    /// only their interfaces.
    pub addresses: Vec<SocketAddr>,
}

impl Advert {
    /// The addresses grouped by port, one registration each, in order.
    pub fn by_port(&self) -> Vec<(u16, Vec<IpAddr>)> {
        let mut groups: Vec<(u16, Vec<IpAddr>)> = Vec::new();
        for address in &self.addresses {
            match groups.iter_mut().find(|(port, _)| *port == address.port()) {
                Some((_, ips)) => ips.push(address.ip()),
                None => groups.push((address.port(), vec![address.ip()])),
            }
        }
        groups
    }

    pub fn txt(&self) -> Vec<(String, String)> {
        vec![
            ("v".into(), TXT_VERSION.into()),
            ("m".into(), self.member_id.clone()),
            ("x".into(), self.mesh_hash.clone()),
        ]
    }
}

/// What a browse saw of one instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// An instance resolved (again) with these TXT entries and addresses.
    Resolved {
        instance: String,
        txt: HashMap<String, String>,
        addresses: Vec<SocketAddr>,
    },
    /// The instance went away.
    Removed { instance: String },
}

/// The members a browse has found, by member ID, with when each address
/// was last seen.
pub struct Found {
    members: Mutex<HashMap<String, Vec<(SocketAddr, Instant)>>>,
    admit: Admit,
}

impl Found {
    pub fn new(admit: Admit) -> Self {
        Self {
            members: Mutex::default(),
            admit,
        }
    }

    /// Take one browse event for the mesh `hash`. An instance of another
    /// mesh, another TXT version, whose `m=` is not its name, or not in
    /// the roster is ignored; so are addresses outside the LANP rule.
    pub fn take(&self, hash: &str, seen: Seen) {
        self.take_at(hash, seen, Instant::now());
    }

    pub(crate) fn take_at(&self, hash: &str, seen: Seen, now: Instant) {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        match seen {
            Seen::Resolved {
                instance,
                txt,
                addresses,
            } => {
                let ours = txt.get("v").map(String::as_str) == Some(TXT_VERSION)
                    && txt.get("x").map(String::as_str) == Some(hash)
                    && txt.get("m") == Some(&instance);
                if !ours || !(self.admit)(&instance) {
                    return;
                }
                let mut addresses: Vec<SocketAddr> = addresses
                    .into_iter()
                    .filter(|address| pu_core::mesh::address::ip_class(address.ip()).is_some())
                    .collect();
                addresses.sort();
                addresses.dedup();
                if addresses.is_empty() {
                    return;
                }
                if !members.contains_key(&instance) && members.len() >= MAX_MEMBERS {
                    members.retain(|_, known| {
                        known.retain(|(_, seen)| now.duration_since(*seen) < LAST_SEEN_TTL);
                        !known.is_empty()
                    });
                    if members.len() >= MAX_MEMBERS {
                        return;
                    }
                }
                // A resolution is the instance's whole address set now
                // (both responders report every interface's addresses):
                // it replaces what was known, so an address the instance
                // dropped (a DHCP change) is not dialled first (code
                // review #5). An address never seen again ages out.
                addresses.truncate(MAX_ADDRESSES);
                members.insert(
                    instance,
                    addresses
                        .into_iter()
                        .map(|address| (address, now))
                        .collect(),
                );
            }
            Seen::Removed { instance } => {
                members.remove(&instance);
            }
        }
    }

    /// The addresses found for `member_id`, while it is in the roster.
    pub fn candidates(&self, member_id: &str) -> Vec<SocketAddr> {
        self.candidates_at(member_id, Instant::now())
    }

    pub(crate) fn candidates_at(&self, member_id: &str, now: Instant) -> Vec<SocketAddr> {
        if !(self.admit)(member_id) {
            return Vec::new();
        }
        self.members
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(member_id)
            .map(|known| {
                known
                    .iter()
                    .filter(|(_, seen)| now.duration_since(*seen) < LAST_SEEN_TTL)
                    .map(|(address, _)| *address)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A running browse, and an advertisement while there is one. Dropping it
/// stops both.
pub struct Discovery {
    found: Arc<Found>,
    responder: platform::Responder,
}

impl Discovery {
    /// Browse for this mesh's members (`mesh_hash`) that `admit` holds in
    /// the roster.
    pub fn start(mesh_hash: String, admit: Admit) -> std::io::Result<Self> {
        let found = Arc::new(Found::new(admit.clone()));
        let sink = {
            let found = found.clone();
            Arc::new(move |seen: Seen| found.take(&mesh_hash, seen))
                as Arc<dyn Fn(Seen) + Send + Sync>
        };
        Ok(Self {
            found,
            responder: platform::Responder::start(sink, admit)?,
        })
    }

    /// Advertise `advert`, replacing any earlier advertisement; `None`
    /// withdraws it.
    pub fn advertise(&self, advert: Option<Advert>) {
        self.responder.advertise(advert);
    }

    /// The addresses found for `member_id`.
    pub fn candidates(&self, member_id: &str) -> Vec<SocketAddr> {
        self.found.candidates(member_id)
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
